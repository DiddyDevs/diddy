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
    Mac,
    AppImage,
    Deb,
    Rpm,
    Flatpak,
    Checksums,
}

impl Format {
    pub const ALL: [Self; 7] = [
        Self::Windows,
        Self::Mac,
        Self::AppImage,
        Self::Deb,
        Self::Rpm,
        Self::Flatpak,
        Self::Checksums,
    ];

    /// The key in the `/api/release` JSON.
    pub fn key(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Mac => "mac",
            Self::AppImage => "appImage",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Flatpak => "flatpak",
            Self::Checksums => "checksums",
        }
    }

    fn matches(self, name: &str) -> bool {
        match self {
            Self::Windows => name.ends_with("-windows-x64-setup.exe"),
            Self::Mac => name.ends_with("-macos-arm64.dmg"),
            Self::AppImage => name.ends_with("-x86_64.AppImage"),
            Self::Deb => name.ends_with("_amd64.deb"),
            Self::Rpm => name.ends_with(".x86_64.rpm"),
            Self::Flatpak => name.ends_with("-x86_64.flatpak"),
            Self::Checksums => name == "SHA256SUMS",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub url: String,
    pub bytes: u64,
}

/// A complete build: every package of [`Format::ALL`] plus the checksums.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub nightly: bool,
    packages: [Package; Format::ALL.len()],
}

impl Release {
    pub fn package(&self, format: Format) -> &Package {
        &self.packages[format as usize]
    }

    pub fn page_url(&self) -> String {
        format!("https://github.com/{REPOSITORY}/releases/tag/{}", self.tag)
    }

    /// The `/api/release` JSON, unchanged from the Bun server's.
    pub fn to_json(&self) -> Value {
        let packages: serde_json::Map<String, Value> = Format::ALL
            .iter()
            .map(|format| {
                let package = self.package(*format);
                (
                    format.key().to_owned(),
                    json!({ "url": package.url, "bytes": package.bytes }),
                )
            })
            .collect();
        json!({ "tag": self.tag, "nightly": self.nightly, "packages": packages })
    }
}

/// `v1.2.3` or `v1.2.3-nightly.YYYYMMDD.N`: other channels (previews, test tags) are skipped.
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
        Some(suffix) => match suffix.split('.').collect::<Vec<_>>().as_slice() {
            ["nightly", date, build] => date.len() == 8 && digits(date) && digits(build),
            _ => false,
        },
    }
}

/// Asset names go into URLs and onto the page: letters, digits, `_`, `.` and `-` only.
fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// The first complete build in GitHub's release list (newest first), so every OS gets the same
/// version, with checksums. Skips drafts, unknown channels and builds that are still uploading.
pub fn select_release(data: &Value) -> Option<Release> {
    data.as_array()?.iter().find_map(|entry| {
        let tag = entry["tag_name"].as_str()?;
        if entry["draft"] != Value::Bool(false) || !is_release_tag(tag) {
            return None;
        }
        let nightly = tag.contains("-nightly.");
        if entry["prerelease"] != Value::Bool(nightly) {
            return None;
        }
        let assets = entry["assets"].as_array()?;
        let package = |format: Format| {
            assets.iter().find_map(|asset| {
                let name = asset["name"].as_str()?;
                let bytes = asset["size"].as_u64().filter(|size| *size > 0)?;
                (asset["state"] == "uploaded" && is_safe_name(name) && format.matches(name)).then(
                    || Package {
                        url: format!(
                            "https://github.com/{REPOSITORY}/releases/download/{tag}/{name}"
                        ),
                        bytes,
                    },
                )
            })
        };
        let packages: Vec<Package> = Format::ALL
            .into_iter()
            .map(package)
            .collect::<Option<_>>()?;
        Some(Release {
            tag: tag.to_owned(),
            nightly,
            packages: packages.try_into().ok()?,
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
        let data: Value = self
            .client
            .get(format!(
                "https://api.github.com/repos/{REPOSITORY}/releases?per_page=10"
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
        ]
        .into_iter()
        .enumerate()
        .map(|(i, name)| json!({ "name": name, "state": "uploaded", "size": 1_000_000 * (i + 1) }))
        .collect()
    }

    pub(crate) fn release(tag: &str, prerelease: bool) -> Value {
        json!({ "tag_name": tag, "draft": false, "prerelease": prerelease, "assets": assets("diddy-0.1.0") })
    }

    #[test]
    fn picks_the_first_complete_build() {
        let mut incomplete = release("v0.1.1-nightly.20261212.190", true);
        incomplete["assets"].as_array_mut().map(Vec::pop);
        let data = json!([
            incomplete,
            { "tag_name": "v0.1.1-nightly.20261212.189", "draft": true, "prerelease": true, "assets": assets("d") },
            release("v0.1.1-preview.1", true),
            release("v0.1.1-nightly.20261211.188", true),
            release("v0.1.0", false),
        ]);
        let picked = select_release(&data).expect("a complete nightly");
        assert_eq!(picked.tag, "v0.1.1-nightly.20261211.188");
        assert!(picked.nightly);
        assert_eq!(
            picked.package(Format::Mac).url,
            "https://github.com/DiddyDevs/diddy/releases/download/v0.1.1-nightly.20261211.188/diddy-0.1.0-macos-arm64.dmg"
        );
        assert_eq!(picked.package(Format::Checksums).bytes, 7_000_000);
    }

    #[test]
    fn stable_builds_must_not_be_prereleases_and_nightlies_must() {
        assert_eq!(select_release(&json!([release("v0.1.0", true)])), None);
        assert_eq!(
            select_release(&json!([release("v0.1.0-nightly.20261211.1", false)])),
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
        for tag in ["v0.1.0", "v10.20.30", "v0.1.1-nightly.20261211.184"] {
            assert!(is_release_tag(tag), "{tag}");
        }
        for tag in [
            "0.1.0",
            "v0.1",
            "v0.1.0.1",
            "v0.1.x",
            "v0.1.0-rc.1",
            "v0.1.0-nightly.2026121.1",
            "v0.1.0-nightly.20261211",
            "v0.1.0-nightly.20261211.1a",
            "v0.1.0-nightly.20261211.",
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
        assert_eq!(value["packages"].as_object().map(|o| o.len()), Some(7));
    }
}
