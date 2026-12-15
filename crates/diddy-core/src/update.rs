//! Discover stable and opt-in nightly releases independently of the Matrix session.

mod install;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use reqwest::Client;
use semver::Version;
use serde::Deserialize;
use tokio::sync::Notify;
use tokio::time::{self, Instant, MissedTickBehavior};

use crate::CoreEvent;

pub use install::UpdateOutcome;
pub(crate) use install::install;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The repository that publishes Diddy's releases, used while none is set.
pub const DEFAULT_REPOSITORY: &str = "DiddyDevs/diddy";
/// Where installable assets come from. Only releases of the default repository
/// are installed in place; any other repository only links to its release page.
const RELEASES: &str = "https://github.com/DiddyDevs/diddy/releases";
/// How often the releases are looked up. Hourly stays far below GitHub's limit
/// of 60 unauthenticated requests per hour.
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
const RELEASE_LIST_SIZE: u8 = 30;
const CHECKSUMS: &str = "SHA256SUMS";
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);

/// A platform-specific download selected by the release checker.
#[derive(Clone, Debug)]
pub struct UpdateAsset {
    strategy: InstallStrategy,
    tag: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum InstallStrategy {
    AppImage(PathBuf),
    ArmAppImage(PathBuf),
    WindowsInstaller,
    ArmWindowsInstaller,
    MacDiskImage,
    ReleasePage,
}

impl InstallStrategy {
    fn detect(os: &str, arch: &str, appimage: Option<PathBuf>) -> Self {
        match (os, arch, appimage) {
            ("linux", "x86_64", Some(path)) if !path.as_os_str().is_empty() => Self::AppImage(path),
            ("linux", "aarch64", Some(path)) if !path.as_os_str().is_empty() => {
                Self::ArmAppImage(path)
            }
            ("windows", "x86_64", _) => Self::WindowsInstaller,
            ("windows", "aarch64", _) => Self::ArmWindowsInstaller,
            // Releases build for Apple silicon only; Intel Macs get the release page.
            ("macos", "aarch64", _) => Self::MacDiskImage,
            _ => Self::ReleasePage,
        }
    }

    /// The file name the release pipeline gives the installer (packaging/linux/build-appimage.sh,
    /// packaging/windows/diddy.iss, packaging/macos/build-app.sh).
    fn asset_name(&self, version: &Version) -> Option<String> {
        let suffix = match self {
            Self::AppImage(_) => "-x86_64.AppImage",
            Self::ArmAppImage(_) => "-aarch64.AppImage",
            Self::ArmWindowsInstaller => "-windows-arm64-setup.exe",
            Self::WindowsInstaller => "-windows-x64-setup.exe",
            Self::MacDiskImage => "-macos-arm64.dmg",
            Self::ReleasePage => return None,
        };
        Some(format!("Diddy-{version}{suffix}"))
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
}

impl Release {
    /// The update this release offers over `current`, if any. Installable
    /// assets are only offered for the default repository.
    fn update_for(
        &self,
        current: &str,
        strategy: &InstallStrategy,
        repository: &str,
        nightly: bool,
    ) -> Option<CoreEvent> {
        let version = self.channel_version(nightly)?;
        if compare_versions(&version, &Version::parse(current).ok()?).is_le() {
            return None;
        }
        let asset = repository
            .eq_ignore_ascii_case(DEFAULT_REPOSITORY)
            .then(|| self.asset_for(&version, strategy))
            .flatten();
        Some(CoreEvent::UpdateAvailable {
            version: version.to_string(),
            notes_url: format!("{}/tag/{}", releases_page_url(repository), self.tag_name),
            asset,
        })
    }

    fn channel_version(&self, nightly: bool) -> Option<Version> {
        if self.draft {
            return None;
        }
        let version =
            Version::parse(self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name)).ok()?;
        let stable = !self.prerelease && version.pre.is_empty();
        (stable || (nightly && nightly_number(&version).is_some())).then_some(version)
    }

    fn asset_for(&self, version: &Version, strategy: &InstallStrategy) -> Option<UpdateAsset> {
        let name = strategy.asset_name(version)?;
        let has_asset = |name| self.assets.iter().any(|asset| asset.name == name);
        if !has_asset(name.as_str()) || !has_asset(CHECKSUMS) {
            return None;
        }
        Some(UpdateAsset {
            strategy: strategy.clone(),
            tag: self.tag_name.clone(),
            name,
        })
    }
}

/// The release pipeline uses nightly9 and nightly10, whose SemVer
/// prerelease strings would sort in the opposite order.
fn nightly_number(version: &Version) -> Option<u64> {
    let n = version.pre.as_str().strip_prefix("nightly")?;
    n.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| n.parse().ok())
        .flatten()
}

fn compare_versions(a: &Version, b: &Version) -> std::cmp::Ordering {
    match (nightly_number(a), nightly_number(b)) {
        (Some(x), Some(y)) if (a.major, a.minor, a.patch) == (b.major, b.minor, b.patch) => {
            x.cmp(&y)
        }
        _ => a.cmp_precedence(b),
    }
}

fn highest_release(releases: &[Release], nightly: bool) -> Option<&Release> {
    releases
        .iter()
        .filter_map(|release| Some((release.channel_version(nightly)?, release)))
        .max_by(|(a, _), (b, _)| compare_versions(a, b))
        .map(|(_, release)| release)
}

/// "owner/name" as GitHub allows it.
pub fn is_valid_repository(repository: &str) -> bool {
    let Some((owner, name)) = repository.trim().split_once('/') else {
        return false;
    };
    let owner_ok = (1..=39).contains(&owner.len())
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !owner.starts_with('-');
    let name_ok = (1..=100).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        && !matches!(name, "." | "..");
    owner_ok && name_ok
}

/// The trimmed repository when it is valid, otherwise the default.
pub fn effective_repository(repository: &str) -> String {
    if is_valid_repository(repository) {
        repository.trim().to_owned()
    } else {
        DEFAULT_REPOSITORY.to_owned()
    }
}

fn releases_page_url(repository: &str) -> String {
    format!("https://github.com/{repository}/releases")
}

fn releases_api_url(repository: &str) -> String {
    format!("https://api.github.com/repos/{repository}/releases?per_page={RELEASE_LIST_SIZE}")
}

/// Whether the user chose to skip `version`; a leading `v` does not matter.
pub fn is_skipped(version: &str, skipped: &str) -> bool {
    let bare = |version: &str| version.trim().trim_start_matches('v').to_owned();
    !skipped.trim().is_empty() && bare(version) == bare(skipped)
}

/// What the update checker reads: switched by the settings while it runs.
pub(crate) struct Config {
    enabled: AtomicBool,
    nightly: AtomicBool,
    repository: Mutex<String>,
    /// Wakes the checker when a look is due before the next hourly one.
    recheck: Notify,
}

impl Config {
    pub(crate) fn new() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            nightly: AtomicBool::new(false),
            repository: Mutex::new(DEFAULT_REPOSITORY.to_owned()),
            recheck: Notify::new(),
        }
    }

    /// The first look is delayed, so switching it off right after the start
    /// already prevents it.
    pub(crate) fn set_enabled(&self, enabled: bool) {
        if !self.enabled.swap(enabled, Ordering::Relaxed) && enabled {
            self.recheck.notify_one();
        }
    }

    pub(crate) fn set_nightly(&self, enabled: bool) {
        if self.nightly.swap(enabled, Ordering::Relaxed) != enabled {
            self.recheck.notify_one();
        }
    }

    /// An invalid repository falls back to the default.
    pub(crate) fn set_repository(&self, repository: &str) {
        let repository = effective_repository(repository);
        let mut current = self.repository.lock().unwrap_or_else(|e| e.into_inner());
        if *current != repository {
            *current = repository;
            self.recheck.notify_one();
        }
    }

    fn repository(&self) -> String {
        self.repository
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

fn http_client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("Diddy/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()?)
}

pub(crate) async fn watch(events: async_channel::Sender<CoreEvent>, config: Arc<Config>) {
    if std::env::var_os("DIDDY_NO_UPDATE_CHECK").is_some_and(|value| value == "1") {
        return;
    }
    let mut client: Option<Client> = None;
    let strategy = InstallStrategy::detect(
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::var_os("APPIMAGE").map(PathBuf::from),
    );
    let mut checks = time::interval_at(Instant::now() + FIRST_CHECK_DELAY, CHECK_INTERVAL);
    checks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = checks.tick() => {}
            () = config.recheck.notified() => {}
        }
        if events.is_closed() {
            break;
        }
        if !config.enabled.load(Ordering::Relaxed) {
            continue;
        }
        let client = match client.as_ref() {
            Some(existing) => existing,
            None => match http_client() {
                Ok(built) => client.insert(built),
                Err(error) => {
                    tracing::debug!(%error, "could not initialize the update checker");
                    return;
                }
            },
        };
        let repository = config.repository();
        let nightly = config.nightly.load(Ordering::Relaxed);
        match releases(client, &repository).await {
            Ok(releases) => {
                if config.repository() != repository
                    || config.nightly.load(Ordering::Relaxed) != nightly
                    || !config.enabled.load(Ordering::Relaxed)
                {
                    continue;
                }
                let update = highest_release(&releases, nightly).and_then(|release| {
                    release.update_for(VERSION, &strategy, &repository, nightly)
                });
                if let Some(event) = update {
                    let _ = events.try_send(event);
                }
            }
            Err(error) => {
                tracing::debug!(error = %error.without_url(), "could not check for a Diddy update")
            }
        }
    }
}

async fn releases(client: &Client, repository: &str) -> reqwest::Result<Vec<Release>> {
    client
        .get(releases_api_url(repository))
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .timeout(METADATA_TIMEOUT)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(current: &str, tag: &str) -> bool {
        let mut release = release(&[]);
        release.tag_name = tag.into();
        release
            .update_for(
                current,
                &InstallStrategy::ReleasePage,
                DEFAULT_REPOSITORY,
                false,
            )
            .is_some()
    }

    #[test]
    fn compares_stable_versions_by_semver_precedence() {
        for (current, tag, newer) in [
            ("1.2.3", "v1.10.0", true),
            ("1.2.3", "1.2.4", true),
            ("1.2.3", "v1.2.3", false),
            ("1.2.3", "v1.2.3+repack", false),
            ("1.2.3", "v1.2.2", false),
            ("1.2.3", "v2.0.0-rc.1", false),
            ("2.0.0-rc.1", "v2.0.0", true),
            ("1.2.3", "latest", false),
        ] {
            assert_eq!(offered(current, tag), newer, "{tag}");
        }
    }

    #[test]
    fn nightlies_are_opt_in_numeric_and_exclude_previews() {
        let releases = [
            "v1.0.0",
            "v1.1.0-nightly9",
            "v1.1.0-nightly10",
            "v2.0.0-preview1",
            "v2.0.0-nightly",
        ]
        .map(|tag| Release {
            tag_name: tag.into(),
            prerelease: tag.contains('-'),
            draft: false,
            assets: vec![],
        });
        assert_eq!(
            highest_release(&releases, false).unwrap().tag_name,
            "v1.0.0"
        );
        let latest = highest_release(&releases, true).unwrap();
        assert_eq!(latest.tag_name, "v1.1.0-nightly10");
        let update = |current| {
            latest.update_for(
                current,
                &InstallStrategy::ReleasePage,
                DEFAULT_REPOSITORY,
                true,
            )
        };
        assert!(update("1.1.0-nightly9").is_some());
        assert!(update("1.1.0-nightly10").is_none());
        assert!(update("1.1.0").is_none());
    }

    #[test]
    fn picks_the_highest_stable_release_of_the_list() {
        let tagged = |tag: &str, draft: bool, prerelease: bool| Release {
            tag_name: tag.into(),
            draft,
            prerelease,
            assets: Vec::new(),
        };
        let list = [
            tagged("v1.9.0", false, false),
            tagged("v1.10.0", false, false),
            tagged("v1.11.0", true, false),
            tagged("v2.0.0-rc.1", false, false),
            tagged("v2.0.0", false, true),
            tagged("nightly", false, false),
            tagged("v1.2.0", false, false),
        ];
        assert_eq!(highest_release(&list, false).unwrap().tag_name, "v1.10.0");
        assert!(highest_release(&list[2..6], false).is_none());
        assert!(highest_release(&[], false).is_none());
    }

    #[test]
    fn validates_and_defaults_the_repository() {
        for valid in ["DiddyDevs/diddy", " owner/name.v2_x ", "a/b", "a-b/.github"] {
            assert!(is_valid_repository(valid), "{valid}");
        }
        for invalid in [
            "",
            "diddy",
            "/diddy",
            "owner/",
            "owner/..",
            "owner/.",
            "-owner/name",
            "owner/na me",
            "owner/name/extra",
            "owner/na?me",
            "https://github.com/owner/name",
        ] {
            assert!(!is_valid_repository(invalid), "{invalid}");
        }
        assert!(!is_valid_repository(&format!("{}/x", "a".repeat(40))));
        assert_eq!(effective_repository(" owner/name "), "owner/name");
        assert_eq!(effective_repository("nonsense"), DEFAULT_REPOSITORY);
        assert_eq!(effective_repository(""), DEFAULT_REPOSITORY);
    }

    #[test]
    fn builds_the_urls_of_a_repository() {
        assert_eq!(
            releases_api_url("owner/name"),
            "https://api.github.com/repos/owner/name/releases?per_page=30"
        );
        assert_eq!(
            releases_page_url("owner/name"),
            "https://github.com/owner/name/releases"
        );
    }

    #[test]
    fn skips_only_the_chosen_version() {
        assert!(is_skipped("1.5.1", "1.5.1"));
        assert!(is_skipped("1.5.1", " v1.5.1 "));
        assert!(!is_skipped("1.5.2", "1.5.1"));
        assert!(!is_skipped("1.5.1", ""));
        assert!(!is_skipped("", ""));
    }

    #[test]
    fn config_wakes_the_checker_only_when_a_look_is_due() {
        let config = Config::new();
        let woken = |config: &Config| {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(async {
                    time::timeout(Duration::from_millis(20), config.recheck.notified())
                        .await
                        .is_ok()
                })
        };
        config.set_repository("DiddyDevs/diddy");
        config.set_repository("not a repository");
        config.set_enabled(true);
        assert!(!woken(&config));
        config.set_repository("owner/name");
        assert_eq!(config.repository(), "owner/name");
        assert!(woken(&config));
        config.set_enabled(false);
        assert!(!woken(&config));
        config.set_enabled(true);
        assert!(woken(&config));
        config.set_repository("");
        assert_eq!(config.repository(), DEFAULT_REPOSITORY);
    }

    #[test]
    fn detects_platform_and_appimage_packaging() {
        let path = PathBuf::from("/apps/Diddy.AppImage");
        for (os, arch, appimage, strategy) in [
            (
                "linux",
                "x86_64",
                Some(path.clone()),
                InstallStrategy::AppImage(path.clone()),
            ),
            (
                "linux",
                "aarch64",
                Some(path.clone()),
                InstallStrategy::ArmAppImage(path.clone()),
            ),
            (
                "linux",
                "x86_64",
                Some(PathBuf::new()),
                InstallStrategy::ReleasePage,
            ),
            ("linux", "x86_64", None, InstallStrategy::ReleasePage),
            ("windows", "x86_64", None, InstallStrategy::WindowsInstaller),
            (
                "windows",
                "aarch64",
                None,
                InstallStrategy::ArmWindowsInstaller,
            ),
            ("macos", "aarch64", None, InstallStrategy::MacDiskImage),
            ("macos", "x86_64", None, InstallStrategy::ReleasePage),
            (
                "freebsd",
                "x86_64",
                Some(path),
                InstallStrategy::ReleasePage,
            ),
        ] {
            assert_eq!(InstallStrategy::detect(os, arch, appimage), strategy);
        }
    }

    #[test]
    fn arm64_artifacts_follow_release_filenames() {
        let v = Version::new(1, 2, 3);
        for (os, expected) in [
            ("linux", "Diddy-1.2.3-aarch64.AppImage"),
            ("windows", "Diddy-1.2.3-windows-arm64-setup.exe"),
        ] {
            let strategy = InstallStrategy::detect(os, "aarch64", Some("/test".into()));
            assert_eq!(strategy.asset_name(&v).as_deref(), Some(expected));
        }
    }

    #[test]
    fn selects_only_the_matching_asset_and_requires_checksums() {
        let mut release = release(&[
            "Diddy-1.10.0-x86_64.AppImage",
            "Diddy-1.10.0-x86_64.deb",
            "Diddy-1.10.0-x86_64.rpm",
            "Diddy-1.10.0-macos-arm64.dmg",
            "Diddy-1.10.0-windows-x64-setup.exe",
            CHECKSUMS,
        ]);
        let version = Version::new(1, 10, 0);
        for (strategy, expected) in [
            (
                InstallStrategy::AppImage("Diddy.AppImage".into()),
                Some("Diddy-1.10.0-x86_64.AppImage"),
            ),
            (
                InstallStrategy::WindowsInstaller,
                Some("Diddy-1.10.0-windows-x64-setup.exe"),
            ),
            (
                InstallStrategy::MacDiskImage,
                Some("Diddy-1.10.0-macos-arm64.dmg"),
            ),
            (InstallStrategy::ReleasePage, None),
        ] {
            let asset = release.asset_for(&version, &strategy);
            assert_eq!(asset.as_ref().map(|asset| asset.name.as_str()), expected);
        }
        assert!(
            release
                .asset_for(&Version::new(2, 0, 0), &InstallStrategy::MacDiskImage)
                .is_none()
        );
        release.assets.pop();
        assert!(matches!(
            release.update_for(
                "1.0.0",
                &InstallStrategy::MacDiskImage,
                DEFAULT_REPOSITORY,
                false
            ),
            Some(CoreEvent::UpdateAvailable { asset: None, .. }),
        ));
    }

    #[test]
    fn other_repositories_only_link_to_their_release_page() {
        let release = release(&["Diddy-1.10.0-macos-arm64.dmg", CHECKSUMS]);
        let strategy = InstallStrategy::MacDiskImage;
        let Some(CoreEvent::UpdateAvailable { asset, .. }) =
            release.update_for("1.0.0", &strategy, "diddydevs/DIDDY", false)
        else {
            panic!("an update is offered");
        };
        assert!(asset.is_some());
        let Some(CoreEvent::UpdateAvailable {
            asset, notes_url, ..
        }) = release.update_for("1.0.0", &strategy, "owner/fork", false)
        else {
            panic!("an update is offered");
        };
        assert!(asset.is_none());
        assert_eq!(
            notes_url,
            "https://github.com/owner/fork/releases/tag/v1.10.0"
        );
    }

    #[test]
    fn ignores_drafts_and_releases_marked_as_prereleases() {
        let mut release = release(&[]);
        release.draft = true;
        assert!(
            release
                .update_for(
                    "1.0.0",
                    &InstallStrategy::ReleasePage,
                    DEFAULT_REPOSITORY,
                    false
                )
                .is_none()
        );
        release.draft = false;
        release.prerelease = true;
        assert!(
            release
                .update_for(
                    "1.0.0",
                    &InstallStrategy::ReleasePage,
                    DEFAULT_REPOSITORY,
                    false
                )
                .is_none()
        );
    }

    fn release(assets: &[&str]) -> Release {
        Release {
            tag_name: "v1.10.0".into(),
            draft: false,
            prerelease: false,
            assets: assets
                .iter()
                .map(|name| ReleaseAsset {
                    name: (*name).into(),
                })
                .collect(),
        }
    }
}
