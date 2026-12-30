//! The release the download page offers: the newest complete build on GitHub.
//!
//! [`select_release`] is the pure rule; [`Releases`] asks GitHub at most once every five minutes
//! and keeps the last complete build during outages.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const REPOSITORY: &str = "DiddyDevs/diddy";
const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60);
const TIMEOUT: Duration = Duration::from_millis(4500);

/// A file of a release, in the order of [`Format::ALL`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Windows,
    WindowsArm,
    Mac,
    AppImage,
    AppImageArm,
    Deb,
    DebArm,
    Rpm,
    RpmArm,
    Flatpak,
    FlatpakArm,
    Arch,
    Checksums,
}

impl Format {
    pub const ALL: [Self; 13] = [
        Self::Windows,
        Self::WindowsArm,
        Self::Mac,
        Self::AppImage,
        Self::AppImageArm,
        Self::Deb,
        Self::DebArm,
        Self::Rpm,
        Self::RpmArm,
        Self::Flatpak,
        Self::FlatpakArm,
        Self::Arch,
        Self::Checksums,
    ];

    /// The key in the `/api/release` JSON.
    pub fn key(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::WindowsArm => "windowsArm64",
            Self::Mac => "mac",
            Self::AppImage => "appImage",
            Self::AppImageArm => "appImageArm64",
            Self::Deb => "deb",
            Self::DebArm => "debArm64",
            Self::Rpm => "rpm",
            Self::RpmArm => "rpmArm64",
            Self::Flatpak => "flatpak",
            Self::FlatpakArm => "flatpakArm64",
            Self::Arch => "arch",
            Self::Checksums => "checksums",
        }
    }

    /// Whether a release must ship this file to be complete. The Arch package arrived after
    /// older releases: it is offered when present and never makes them unusable.
    pub fn is_required(self) -> bool {
        self != Self::Arch
    }

    fn matches(self, name: &str) -> bool {
        match self {
            Self::Windows => name.ends_with("-windows-x64-setup.exe"),
            Self::WindowsArm => name.ends_with("-windows-arm64-setup.exe"),
            Self::Mac => name.ends_with("-macos-arm64.dmg"),
            Self::AppImage => name.ends_with("-x86_64.AppImage"),
            Self::AppImageArm => name.ends_with("-aarch64.AppImage"),
            Self::Deb => name.ends_with("_amd64.deb"),
            Self::DebArm => name.ends_with("_arm64.deb"),
            Self::Rpm => name.ends_with(".x86_64.rpm"),
            Self::RpmArm => name.ends_with(".aarch64.rpm"),
            Self::Flatpak => name.ends_with("-x86_64.flatpak"),
            Self::FlatpakArm => name.ends_with("-aarch64.flatpak"),
            Self::Arch => is_arch_package(name),
            Self::Checksums => name == "SHA256SUMS",
        }
    }
}

/// The main Arch package, never a `diddy-debug` package or another package name.
fn is_arch_package(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("diddy-") else {
        return false;
    };
    let Some(stem) = rest.strip_suffix("-x86_64.pkg.tar.zst") else {
        return false;
    };
    let Some((version, release)) = stem.rsplit_once('-') else {
        return false;
    };
    let version_ok = !version.is_empty()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+'));
    let release_ok = !release.is_empty()
        && release
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    version_ok && release_ok
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub url: String,
    pub bytes: u64,
}

/// The iPhone and iPad app. It is not a [`Format`]: a nightly has it only when the app changed,
/// and a release without it is still complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IosApp {
    /// The release it is from: the page's, or an older one.
    pub tag: String,
    pub package: Package,
}

impl IosApp {
    pub fn page_url(&self) -> String {
        page_url(&self.tag)
    }
}

fn page_url(tag: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/tag/{tag}")
}

/// A complete build: every required package plus the checksums. The Arch package is optional.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub nightly: bool,
    packages: [Option<Package>; Format::ALL.len()],
    /// The newest `.ipa` that is not newer than this build.
    pub ios: Option<IosApp>,
}

impl Release {
    pub fn package(&self, format: Format) -> Option<&Package> {
        self.packages[format as usize].as_ref()
    }

    pub fn page_url(&self) -> String {
        page_url(&self.tag)
    }

    /// The `/api/release` JSON: the Bun server's, plus `ios`.
    pub fn to_json(&self) -> Value {
        let mut packages = serde_json::Map::new();
        for format in Format::ALL {
            if let Some(package) = self.package(format) {
                packages.insert(
                    format.key().to_owned(),
                    json!({ "url": package.url, "bytes": package.bytes }),
                );
            }
        }
        let ios = self.ios.as_ref().map(
            |ios| json!({ "tag": ios.tag, "url": ios.package.url, "bytes": ios.package.bytes }),
        );
        json!({ "tag": self.tag, "nightly": self.nightly, "packages": packages, "ios": ios })
    }
}

/// `v1.2.3` or `v1.2.3-nightlyN` (release.yml): other channels (previews, test tags) are skipped.
fn is_release_tag(tag: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    let (version, nightly) = match rest.split_once('-') {
        Some((version, suffix)) => (version, Some(suffix)),
        None => (rest, None),
    };
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 || !parts.iter().all(|part| digits(part)) {
        return false;
    }
    match nightly {
        None => true,
        Some(suffix) => suffix.strip_prefix("nightly").is_some_and(digits),
    }
}

/// Asset names go into URLs and onto the page: letters, digits, `_`, `.` and `-` only.
fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// A release list entry the page may offer files of.
struct Entry<'a> {
    tag: &'a str,
    nightly: bool,
    assets: &'a [Value],
}

impl<'a> Entry<'a> {
    /// `None` for drafts, unknown channels and a prerelease flag that does not fit the tag.
    fn read(entry: &'a Value) -> Option<Self> {
        let tag = entry["tag_name"].as_str()?;
        if entry["draft"] != Value::Bool(false) || !is_release_tag(tag) {
            return None;
        }
        let nightly = tag.contains("-nightly");
        if entry["prerelease"] != Value::Bool(nightly) {
            return None;
        }
        let assets = entry["assets"].as_array()?;
        Some(Self {
            tag,
            nightly,
            assets,
        })
    }

    /// The first finished asset with a safe name that `matches`.
    fn package(&self, matches: impl Fn(&str) -> bool) -> Option<Package> {
        self.assets.iter().find_map(|asset| {
            let name = asset["name"].as_str()?;
            let bytes = asset["size"].as_u64().filter(|size| *size > 0)?;
            (asset["state"] == "uploaded" && is_safe_name(name) && matches(name)).then(|| Package {
                url: format!(
                    "https://github.com/{REPOSITORY}/releases/download/{}/{name}",
                    self.tag
                ),
                bytes,
            })
        })
    }

    fn ios(&self) -> Option<IosApp> {
        Some(IosApp {
            tag: self.tag.to_owned(),
            package: self.package(|name| name.ends_with("-ios.ipa"))?,
        })
    }
}

/// The first complete build in GitHub's release list (newest first), so every OS gets the same
/// version, with checksums. Skips drafts, unknown channels and builds that are still uploading.
/// The `.ipa` is that build's or an older one's, so the phone is never ahead of the page.
pub fn select_release(data: &Value) -> Option<Release> {
    let entries = data.as_array()?;
    entries.iter().enumerate().find_map(|(index, value)| {
        let entry = Entry::read(value)?;
        let mut packages = Vec::with_capacity(Format::ALL.len());
        for format in Format::ALL {
            let package = entry.package(|name| format.matches(name));
            if package.is_none() && format.is_required() {
                return None;
            }
            packages.push(package);
        }
        Some(Release {
            tag: entry.tag.to_owned(),
            nightly: entry.nightly,
            packages: packages.try_into().ok()?,
            ios: entries[index..]
                .iter()
                .filter_map(Entry::read)
                .find_map(|older| older.ios()),
        })
    })
}

/// The cached release, refreshed on demand.
pub struct Releases {
    client: reqwest::Client,
    state: Mutex<State>,
    /// Held while GitHub is asked, so only one request is in flight.
    refreshing: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
struct State {
    last_good: Option<Arc<Release>>,
    refresh_after: Option<Instant>,
}

impl Releases {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .user_agent("diddy-web")
                .timeout(TIMEOUT)
                .build()?,
            state: Mutex::default(),
            refreshing: Arc::default(),
        })
    }

    fn snapshot(&self) -> (Option<Arc<Release>>, bool) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let stale = state
            .refresh_after
            .is_none_or(|after| Instant::now() >= after);
        (state.last_good.clone(), stale)
    }

    /// The release to show. Once there is one, a stale cache is refreshed in the background and
    /// the last good build is answered right away; only a cold cache waits for GitHub.
    pub async fn get(self: &Arc<Self>) -> Option<Arc<Release>> {
        let (good, stale) = self.snapshot();
        if !stale {
            return good;
        }
        if good.is_some() {
            if let Ok(guard) = self.refreshing.clone().try_lock_owned() {
                let this = Arc::clone(self);
                tokio::spawn(async move {
                    this.refresh_locked().await;
                    drop(guard);
                });
            }
            return good;
        }
        let _guard = self.refreshing.lock().await;
        self.refresh_locked().await
    }

    /// Asks GitHub unless someone did while we waited for the lock.
    async fn refresh_locked(&self) -> Option<Arc<Release>> {
        let (good, stale) = self.snapshot();
        if !stale {
            return good;
        }
        let fetched = match self.fetch().await {
            Ok(Some(release)) => Some(Arc::new(release)),
            Ok(None) => {
                tracing::warn!("no complete build among the newest releases");
                None
            }
            Err(error) => {
                tracing::warn!("cannot read the releases from GitHub: {error:#}");
                None
            }
        };
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(release) = fetched {
            state.last_good = Some(release);
        }
        state.refresh_after = Some(Instant::now() + REFRESH_EVERY);
        state.last_good.clone()
    }

    async fn fetch(&self) -> anyhow::Result<Option<Release>> {
        // Thirty, as the last `.ipa` can be more than ten nightlies back.
        let data: Value = self
            .client
            .get(format!(
                "https://api.github.com/repos/{REPOSITORY}/releases?per_page=30"
            ))
            .header("accept", "application/vnd.github+json")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(select_release(&data))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn assets(prefix: &str) -> Vec<Value> {
        [
            format!("{prefix}-windows-x64-setup.exe"),
            format!("{prefix}-macos-arm64.dmg"),
            format!("{prefix}-x86_64.AppImage"),
            format!("{prefix}_amd64.deb"),
            format!("{prefix}.x86_64.rpm"),
            format!("{prefix}-x86_64.flatpak"),
            "SHA256SUMS".to_owned(),
            // After the others, so their places and sizes stay what the tests expect.
            format!("{prefix}-windows-arm64-setup.exe"),
            format!("{prefix}-aarch64.AppImage"),
            format!("{prefix}_arm64.deb"),
            format!("{prefix}.aarch64.rpm"),
            format!("{prefix}-aarch64.flatpak"),
            format!("{prefix}-1-x86_64.pkg.tar.zst"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, name)| json!({ "name": name, "state": "uploaded", "size": 1_000_000 * (i + 1) }))
        .collect()
    }

    pub(crate) fn release(tag: &str, prerelease: bool) -> Value {
        json!({ "tag_name": tag, "draft": false, "prerelease": prerelease, "assets": assets("diddy-0.1.0") })
    }

    fn ipa() -> Value {
        json!({ "name": "diddy-0.1.0-ios.ipa", "state": "uploaded", "size": 8_000_000 })
    }

    pub(crate) fn release_with_ipa(tag: &str, prerelease: bool) -> Value {
        let mut entry = release(tag, prerelease);
        entry["assets"].as_array_mut().expect("assets").push(ipa());
        entry
    }

    fn ios_tag(data: Value) -> Option<String> {
        let picked = select_release(&data).expect("a complete build");
        picked.ios.map(|ios| ios.tag)
    }

    #[test]
    fn takes_the_ipa_of_the_picked_release() {
        let data = json!([
            release_with_ipa("v0.1.0-nightly2", true),
            release_with_ipa("v0.1.0-nightly1", true),
        ]);
        let picked = select_release(&data).expect("complete");
        let ios = picked.ios.expect("an ipa");
        assert_eq!(ios.tag, "v0.1.0-nightly2");
        assert_eq!(
            ios.package.url,
            "https://github.com/DiddyDevs/diddy/releases/download/v0.1.0-nightly2/diddy-0.1.0-ios.ipa"
        );
        assert_eq!(ios.package.bytes, 8_000_000);
    }

    #[test]
    fn takes_the_ipa_of_an_older_release() {
        // The older one only has to have the app, not every package.
        let mut older = release_with_ipa("v0.1.0-nightly1", true);
        older["assets"].as_array_mut().expect("assets").remove(0);
        let data = json!([release("v0.1.0-nightly2", true), older]);
        assert_eq!(ios_tag(data).as_deref(), Some("v0.1.0-nightly1"));
    }

    #[test]
    fn ignores_an_ipa_newer_than_the_picked_release() {
        let newer = json!({ "tag_name": "v0.1.0-nightly2", "draft": false, "prerelease": true, "assets": [ipa()] });
        assert_eq!(
            ios_tag(json!([newer, release("v0.1.0-nightly1", true)])),
            None
        );
    }

    #[test]
    fn skips_an_unusable_ipa() {
        for (field, value) in [
            ("state", json!("starter")),
            ("size", json!(0)),
            ("name", json!("<b>-ios.ipa")),
        ] {
            let mut middle = release_with_ipa("v0.1.0-nightly2", true);
            let assets = middle["assets"].as_array_mut().expect("assets");
            assets.last_mut().expect("the ipa")[field] = value;
            let mut draft = release_with_ipa("v0.1.0-nightly3", true);
            draft["draft"] = json!(true);
            let data = json!([
                release("v0.1.0-nightly4", true),
                draft,
                middle,
                release_with_ipa("v0.1.0-nightly1", true),
            ]);
            assert_eq!(ios_tag(data).as_deref(), Some("v0.1.0-nightly1"), "{field}");
        }
    }

    #[test]
    fn json_has_the_ipa() {
        let picked = select_release(&json!([release_with_ipa("v0.1.0", false)])).expect("stable");
        assert_eq!(
            picked.to_json()["ios"],
            json!({
                "tag": "v0.1.0",
                "url": "https://github.com/DiddyDevs/diddy/releases/download/v0.1.0/diddy-0.1.0-ios.ipa",
                "bytes": 8_000_000,
            })
        );
        let picked = select_release(&json!([release("v0.1.0", false)])).expect("stable");
        assert_eq!(picked.ios, None);
        assert_eq!(picked.to_json().get("ios"), Some(&Value::Null));
    }

    #[test]
    fn picks_the_first_complete_build() {
        let mut incomplete = release("v0.1.0-nightly4", true);
        incomplete["assets"]
            .as_array_mut()
            .expect("assets")
            .remove(6);
        let data = json!([
            incomplete,
            { "tag_name": "v0.1.0-nightly3", "draft": true, "prerelease": true, "assets": assets("d") },
            release("v0.1.0-preview.1", true),
            release("v0.1.0-nightly2", true),
            release("v0.1.0", false),
        ]);
        let picked = select_release(&data).expect("a complete nightly");
        assert_eq!(picked.tag, "v0.1.0-nightly2");
        assert!(picked.nightly);
        assert_eq!(
            picked.package(Format::Mac).expect("mac").url,
            "https://github.com/DiddyDevs/diddy/releases/download/v0.1.0-nightly2/diddy-0.1.0-macos-arm64.dmg"
        );
        assert_eq!(
            picked.package(Format::Checksums).expect("checksums").bytes,
            7_000_000
        );
    }

    #[test]
    fn a_build_without_one_installer_is_not_complete() {
        for end in [
            "-windows-arm64-setup.exe",
            "-aarch64.AppImage",
            "_arm64.deb",
            ".aarch64.rpm",
            "-aarch64.flatpak",
        ] {
            let mut entry = release("v0.1.0", false);
            let assets = entry["assets"].as_array_mut().expect("assets");
            assets.retain(|asset| !asset["name"].as_str().expect("name").ends_with(end));
            assert_eq!(assets.len(), Format::ALL.len() - 1, "{end}");
            assert_eq!(select_release(&json!([entry])), None, "{end}");
        }
    }

    #[test]
    fn every_format_picks_its_own_file() {
        let names = [
            (
                Format::Windows,
                "Diddy-0.1.0-nightly29-windows-x64-setup.exe",
            ),
            (
                Format::WindowsArm,
                "Diddy-0.1.0-nightly29-windows-arm64-setup.exe",
            ),
            (Format::Mac, "Diddy-0.1.0-nightly29-macos-arm64.dmg"),
            (Format::AppImage, "Diddy-0.1.0-nightly29-x86_64.AppImage"),
            (
                Format::AppImageArm,
                "Diddy-0.1.0-nightly29-aarch64.AppImage",
            ),
            (Format::Deb, "diddy_0.1.0.nightly29-1_amd64.deb"),
            (Format::DebArm, "diddy_0.1.0.nightly29-1_arm64.deb"),
            (Format::Rpm, "diddy-0.1.0.nightly29-1.x86_64.rpm"),
            (Format::RpmArm, "diddy-0.1.0.nightly29-1.aarch64.rpm"),
            (Format::Flatpak, "Diddy-0.1.0-nightly29-x86_64.flatpak"),
            (Format::FlatpakArm, "Diddy-0.1.0-nightly29-aarch64.flatpak"),
            (Format::Arch, "diddy-0.1.0nightly29-1-x86_64.pkg.tar.zst"),
            (Format::Checksums, "SHA256SUMS"),
        ];
        // Both ways round, so the order of the assets cannot hide a mix-up.
        for reversed in [false, true] {
            let mut assets: Vec<Value> = names
                .iter()
                .map(|(_, name)| json!({ "name": name, "state": "uploaded", "size": 1 }))
                .collect();
            if reversed {
                assets.reverse();
            }
            let data = json!([{ "tag_name": "v0.1.0-nightly29", "draft": false, "prerelease": true, "assets": assets }]);
            let picked = select_release(&data).expect("complete");
            for (format, name) in names {
                let url = &picked.package(format).expect("package").url;
                assert!(url.ends_with(&format!("/{name}")), "{format:?}: {url}");
            }
        }
    }

    #[test]
    fn arch_installer_is_only_the_main_package() {
        assert!(is_arch_package("diddy-0.1.0nightly42-1-x86_64.pkg.tar.zst"));
        assert!(is_arch_package(
            "diddy-0.1.0preview.20261119.43-1-x86_64.pkg.tar.zst"
        ));
        assert!(!is_arch_package(
            "diddy-debug-0.1.0nightly42-1-x86_64.pkg.tar.zst"
        ));
        assert!(!is_arch_package(
            "other-0.1.0nightly42-1-x86_64.pkg.tar.zst"
        ));
        assert!(!is_arch_package(
            "diddy-0.1.0nightly42-1-aarch64.pkg.tar.zst"
        ));
        assert!(!is_arch_package(
            "diddy-0.1.0nightly42-1-x86_64.pkg.tar.zst.part"
        ));
    }

    #[test]
    fn a_release_without_the_arch_package_is_still_complete() {
        let mut entry = release("v0.1.0", false);
        let assets = entry["assets"].as_array_mut().expect("assets");
        assets.retain(|asset| {
            !asset["name"]
                .as_str()
                .expect("name")
                .ends_with("-x86_64.pkg.tar.zst")
        });
        let picked = select_release(&json!([entry])).expect("complete without Arch");
        assert_eq!(picked.package(Format::Arch), None);
        assert_eq!(picked.to_json()["packages"].get("arch"), None);
    }

    #[test]
    fn a_debug_package_never_stands_in_for_the_arch_package() {
        let mut entry = release("v0.1.0", false);
        let assets = entry["assets"].as_array_mut().expect("assets");
        assets.retain(|asset| {
            !asset["name"]
                .as_str()
                .expect("name")
                .ends_with("-x86_64.pkg.tar.zst")
        });
        assets.push(json!({
            "name": "diddy-debug-0.1.0-1-x86_64.pkg.tar.zst",
            "state": "uploaded",
            "size": 1_000_000,
        }));
        let picked = select_release(&json!([entry])).expect("complete without the main package");
        assert_eq!(picked.package(Format::Arch), None);
    }

    #[test]
    fn stable_builds_must_not_be_prereleases_and_nightlies_must() {
        assert_eq!(select_release(&json!([release("v0.1.0", true)])), None);
        assert_eq!(
            select_release(&json!([release("v0.1.0-nightly1", false)])),
            None
        );
        let stable = select_release(&json!([release("v0.1.0", false)])).expect("stable");
        assert!(!stable.nightly);
    }

    #[test]
    fn skips_unfinished_empty_or_odd_assets() {
        for (field, value) in [
            ("state", json!("starter")),
            ("size", json!(0)),
            ("size", json!("12")),
            ("name", json!("diddy 0.1.0-windows-x64-setup.exe")),
            ("name", json!("<b>-windows-x64-setup.exe")),
        ] {
            let mut entry = release("v0.1.0", false);
            entry["assets"][0][field] = value;
            assert_eq!(select_release(&json!([entry])), None, "{field}");
        }
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(select_release(&json!({ "message": "rate limited" })), None);
        assert_eq!(select_release(&json!([null, 1, "x", {}])), None);
        let mut entry = release("v0.1.0", false);
        entry.as_object_mut().map(|o| o.remove("draft"));
        assert_eq!(select_release(&json!([entry])), None);
    }

    #[test]
    fn release_tags() {
        for tag in ["v0.1.0", "v10.20.30", "v0.1.0-nightly1", "v0.2.0-nightly27"] {
            assert!(is_release_tag(tag), "{tag}");
        }
        for tag in [
            "0.1.0",
            "v0.1",
            "v0.1.0.1",
            "v0.1.x",
            "v0.1.0-rc.1",
            "v0.1.0-nightly",
            "v0.1.0-nightly1a",
            "v0.1.0-nightly.1",
            "v0.1.0-nightly-1",
            "v0.1.0-preview3",
            // The date-based scheme before #575.
            "v0.1.1-nightly.20261211.184",
        ] {
            assert!(!is_release_tag(tag), "{tag}");
        }
    }

    #[test]
    fn json_keeps_the_old_shape() {
        let picked = select_release(&json!([release("v0.1.0", false)])).expect("stable");
        let value = picked.to_json();
        assert_eq!(value["tag"], "v0.1.0");
        assert_eq!(value["nightly"], false);
        assert_eq!(value["packages"]["appImage"]["bytes"], 3_000_000);
        assert_eq!(value["packages"]["arch"]["bytes"], 13_000_000);
        assert_eq!(
            value["packages"].as_object().map(|o| o.len()),
            Some(Format::ALL.len())
        );
    }
}
