#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! Discover releases of the chosen channel independently of the Matrix session.

mod install;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use reqwest::Client;
use semver::Version;
use serde::{Deserialize, Serialize};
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
/// How many pages of the release list a channel looks through.
const MAX_RELEASE_PAGES: u8 = 3;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
const CHECKSUMS: &str = "SHA256SUMS";
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);

/// A platform-specific download selected by the release checker.
#[derive(Clone, Debug)]
pub struct UpdateAsset {
    strategy: InstallStrategy,
    tag: String,
    name: String,
    size: u64,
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

/// Which releases the update check offers.
///
/// - **Stable**: only final releases (`v0.1.0`). A build that is newer than the latest stable
///   release, such as a nightly of the next version, stays installed until a stable release
///   passes it: nothing is ever downgraded, because a newer build may already have migrated
///   the data and settings in a way an older one cannot read.
/// - **Nightly**: the newest of the nightly builds (`v0.1.0-nightly9`) and the stable releases.
///   A nightly previews the stable version it is named after and sorts below it, so a stable
///   `v0.1.0` still replaces `v0.1.0-nightly10`, and nightly numbers compare as numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Nightly,
    /// Last, because `serde(other)` must be; unknown values map here, the careful choice.
    #[default]
    #[serde(other)]
    Stable,
}

impl UpdateChannel {
    /// The channel a build starts on when none was chosen: a nightly build follows the
    /// nightlies, a stable build the stable releases.
    pub fn of_build(version: &str) -> Self {
        if is_nightly_version(version) {
            Self::Nightly
        } else {
            Self::Stable
        }
    }

    /// The channel of the former "Include nightly builds" switch.
    pub fn from_include_nightly(include: bool) -> Self {
        if include { Self::Nightly } else { Self::Stable }
    }

    /// Whether a release of this version is offered on this channel at all.
    pub fn offers(self, version: &str) -> bool {
        self == Self::Nightly || !is_nightly_version(version)
    }
}

/// Whether `version` (a tag or a version, with or without the `v`) is a `-nightlyN` build.
pub fn is_nightly_version(version: &str) -> bool {
    Version::parse(version.trim().trim_start_matches('v'))
        .is_ok_and(|version| nightly_number(&version).is_some())
}

#[derive(Clone, Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ReleaseAsset>,
}

#[derive(Clone, Deserialize)]
struct ReleaseAsset {
    name: String,
    #[serde(default)]
    size: u64,
}

impl Release {
    /// The update this release offers over `current`, if any. Installable
    /// assets are only offered for the default repository.
    fn update_for(
        &self,
        current: &str,
        strategy: &InstallStrategy,
        repository: &str,
        channel: UpdateChannel,
    ) -> Option<CoreEvent> {
        let version = self.channel_version(channel)?;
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

    fn channel_version(&self, channel: UpdateChannel) -> Option<Version> {
        if self.draft {
            return None;
        }
        let version =
            Version::parse(self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name)).ok()?;
        let stable = !self.prerelease && version.pre.is_empty();
        let nightly = channel == UpdateChannel::Nightly && nightly_number(&version).is_some();
        (stable || nightly).then_some(version)
    }

    fn asset_for(&self, version: &Version, strategy: &InstallStrategy) -> Option<UpdateAsset> {
        let name = strategy.asset_name(version)?;
        let size = self.assets.iter().find(|asset| asset.name == name)?.size;
        if !(1..=MAX_INSTALLER_BYTES).contains(&size)
            || !self.assets.iter().any(|asset| asset.name == CHECKSUMS)
        {
            return None;
        }
        Some(UpdateAsset {
            strategy: strategy.clone(),
            tag: self.tag_name.clone(),
            name,
            size,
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

fn highest_release(releases: &[Release], channel: UpdateChannel) -> Option<&Release> {
    releases
        .iter()
        .filter_map(|release| Some((release.channel_version(channel)?, release)))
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

fn releases_api_url(repository: &str, page: u8) -> String {
    let page = if page == 1 {
        String::new()
    } else {
        format!("&page={}", page)
    };
    format!("https://api.github.com/repos/{repository}/releases?per_page={RELEASE_LIST_SIZE}{page}")
}

/// Whether the user chose to skip `version`; a leading `v` does not matter.
pub fn is_skipped(version: &str, skipped: &str) -> bool {
    let bare = |version: &str| version.trim().trim_start_matches('v').to_owned();
    !skipped.trim().is_empty() && bare(version) == bare(skipped)
}

/// What the update checker reads: switched by the settings while it runs.
pub(crate) struct Config {
    enabled: AtomicBool,
    nightly_channel: AtomicBool,
    repository: Mutex<String>,
    /// Wakes the checker when a look is due before the next hourly one.
    recheck: Notify,
}

impl Config {
    pub(crate) fn new() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            nightly_channel: AtomicBool::new(false),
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

    /// A change is looked up right away: the newest release of the other channel may differ.
    pub(crate) fn set_channel(&self, channel: UpdateChannel) {
        let nightly = channel == UpdateChannel::Nightly;
        if self.nightly_channel.swap(nightly, Ordering::Relaxed) != nightly {
            self.recheck.notify_one();
        }
    }

    fn channel(&self) -> UpdateChannel {
        UpdateChannel::from_include_nightly(self.nightly_channel.load(Ordering::Relaxed))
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

#[cfg(not(target_family = "wasm"))]
fn http_client() -> Result<Client> {
    Ok(diddy_proxy::client()
        .user_agent(concat!("Diddy/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()?)
}

#[cfg(not(target_family = "wasm"))]
pub(crate) async fn watch(events: async_channel::Sender<CoreEvent>, config: Arc<Config>) {
    if std::env::var_os("DIDDY_NO_UPDATE_CHECK").is_some_and(|value| value == "1") {
        return;
    }
    watch_with_client(events, config, http_client).await;
}

#[cfg(not(target_family = "wasm"))]
async fn watch_with_client<S: ReleaseSource>(
    events: async_channel::Sender<CoreEvent>,
    config: Arc<Config>,
    mut make_client: impl FnMut() -> Result<S>,
) {
    let mut client = None;
    let strategy = this_install();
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
            None => match make_client() {
                Ok(built) => client.insert(built),
                Err(error) => {
                    tracing::debug!(%error, "could not initialize the update checker");
                    continue;
                }
            },
        };
        let repository = config.repository();
        let channel = config.channel();
        match fetch_releases(client, &repository, channel).await {
            Ok(releases) => {
                if config.repository() != repository
                    || config.channel() != channel
                    || !config.enabled.load(Ordering::Relaxed)
                {
                    continue;
                }
                let update = highest_release(&releases, channel).and_then(|release| {
                    release.update_for(VERSION, &strategy, &repository, channel)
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

/// How this copy of Diddy installs an update.
fn this_install() -> InstallStrategy {
    InstallStrategy::detect(
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::var_os("APPIMAGE").map(PathBuf::from),
    )
}

/// Looks for a newer release once, right away, whether or not the hourly
/// checks are on: "Check now" in the settings. The update, if there is one.
pub(crate) async fn check_now(
    repository: &str,
    channel: UpdateChannel,
) -> Result<Option<CoreEvent>> {
    let client = http_client()?;
    let repository = effective_repository(repository);
    let releases = fetch_releases(&client, &repository, channel)
        .await
        .map_err(|error| anyhow::anyhow!("Could not reach GitHub: {}", error.without_url()))?;
    Ok(highest_release(&releases, channel)
        .and_then(|release| release.update_for(VERSION, &this_install(), &repository, channel)))
}

trait ReleaseSource {
    fn fetch_page(
        &self,
        repository: &str,
        page: u8,
    ) -> impl Future<Output = reqwest::Result<Vec<Release>>> + crate::tasks::SendOutsideWasm;
}

impl ReleaseSource for Client {
    async fn fetch_page(&self, repository: &str, page: u8) -> reqwest::Result<Vec<Release>> {
        self.get(releases_api_url(repository, page))
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .timeout(METADATA_TIMEOUT)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }
}

/// Reads the release list of `repository` on `channel`, a page at a time
/// while the channel has no candidate yet, up to [`MAX_RELEASE_PAGES`].
async fn fetch_releases<S: ReleaseSource>(
    source: &S,
    repository: &str,
    channel: UpdateChannel,
) -> reqwest::Result<Vec<Release>> {
    let mut all = Vec::new();
    for page in 1..=MAX_RELEASE_PAGES {
        let releases = source.fetch_page(repository, page).await?;
        let more = releases.len() == usize::from(RELEASE_LIST_SIZE);
        all.extend(releases);
        // A page holds one channel's candidate: older pages cannot offer
        // anything newer, so stop; a short page is the last one.
        if highest_release(&all, channel).is_some() || !more {
            break;
        }
    }
    Ok(all)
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
                UpdateChannel::Stable,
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
        let releases = published(&[
            "v1.0.0",
            "v1.1.0-nightly9",
            "v1.1.0-nightly10",
            "v2.0.0-preview1",
            "v2.0.0-nightly",
        ]);
        assert_eq!(
            highest_release(&releases, UpdateChannel::Stable)
                .unwrap()
                .tag_name,
            "v1.0.0"
        );
        let latest = highest_release(&releases, UpdateChannel::Nightly).unwrap();
        assert_eq!(latest.tag_name, "v1.1.0-nightly10");
        let update = |current| {
            latest.update_for(
                current,
                &InstallStrategy::ReleasePage,
                DEFAULT_REPOSITORY,
                UpdateChannel::Nightly,
            )
        };
        assert!(update("1.1.0-nightly9").is_some());
        assert!(update("1.1.0-nightly10").is_none());
        assert!(update("1.1.0").is_none());
    }

    fn published(tags: &[&str]) -> Vec<Release> {
        tags.iter()
            .map(|tag| Release {
                tag_name: (*tag).into(),
                prerelease: tag.contains('-'),
                draft: false,
                assets: vec![],
            })
            .collect()
    }

    /// The version each channel offers to an installed version, given the published tags.
    fn offer(channel: UpdateChannel, installed: &str, tags: &[&str]) -> Option<String> {
        let releases = published(tags);
        match highest_release(&releases, channel)?.update_for(
            installed,
            &InstallStrategy::ReleasePage,
            DEFAULT_REPOSITORY,
            channel,
        )? {
            CoreEvent::UpdateAvailable { version, .. } => Some(version),
            _ => None,
        }
    }

    #[test]
    fn the_channels_offer_their_releases_over_the_installed_build() {
        use UpdateChannel::{Nightly, Stable};
        let tags = [
            "v0.1.0-nightly9",
            "v0.1.0-nightly10",
            "v0.1.0",
            "v0.1.1-nightly1",
        ];
        for (channel, installed, expected) in [
            // The numbers of nightlies compare as numbers: 10 is newer than 9.
            (Nightly, "0.1.0-nightly9", Some("0.1.1-nightly1")),
            (Nightly, "0.1.0-nightly10", Some("0.1.1-nightly1")),
            (Nightly, "0.1.1-nightly1", None),
            // A nightly previews the stable version it is named after and sorts below it.
            (Nightly, "0.1.0", Some("0.1.1-nightly1")),
            (Nightly, "0.1.1", None),
            // Stable only ever offers a final release, newer than what is installed.
            (Stable, "0.1.0-nightly9", Some("0.1.0")),
            (Stable, "0.1.0-nightly10", Some("0.1.0")),
            (Stable, "0.1.0", None),
            (Stable, "0.0.9", Some("0.1.0")),
        ] {
            assert_eq!(
                offer(channel, installed, &tags).as_deref(),
                expected,
                "{channel:?} on {installed}"
            );
        }
        // A newer stable release is offered over the nightlies of the version before it.
        let tags = ["v0.1.0-nightly10", "v0.1.0", "v0.2.0"];
        assert_eq!(
            offer(Nightly, "0.1.0-nightly10", &tags).as_deref(),
            Some("0.2.0")
        );
        // The nightlies of the stable version itself are older than it.
        let tags = ["v0.1.0-nightly10", "v0.1.0"];
        assert_eq!(offer(Nightly, "0.1.0", &tags), None);
    }

    /// Switching from Nightly to Stable while on a nightly never offers a downgrade: the newest
    /// stable release that sorts below the installed build is not an update.
    #[test]
    fn stable_does_not_downgrade_a_newer_nightly() {
        use UpdateChannel::{Nightly, Stable};
        let tags = ["v0.1.0", "v0.2.0-nightly3", "v0.2.0-nightly4"];
        assert_eq!(offer(Stable, "0.2.0-nightly3", &tags), None);
        assert_eq!(offer(Stable, "0.2.0-nightly4", &tags), None);
        // ...until the stable release catches up with it.
        let tags = ["v0.1.0", "v0.2.0", "v0.2.0-nightly4"];
        assert_eq!(
            offer(Stable, "0.2.0-nightly4", &tags).as_deref(),
            Some("0.2.0")
        );
        // Nothing published at all, or only nightlies on the stable channel.
        assert_eq!(offer(Stable, "0.1.0", &[]), None);
        assert_eq!(offer(Stable, "0.1.0", &["v0.1.1-nightly1"]), None);
        assert_eq!(offer(Nightly, "0.1.0", &[]), None);
    }

    #[test]
    fn channel_membership_of_a_version() {
        for (version, nightly) in [
            ("0.1.0-nightly9", true),
            ("v0.1.0-nightly10", true),
            (" 0.1.1-nightly1 ", true),
            ("0.1.0", false),
            ("v0.1.0", false),
            ("0.1.0-rc.1", false),
            ("0.1.0-preview1", false),
            ("0.1.0-nightly", false),
            ("0.1.1-nightly.20261212.231", false),
            ("latest", false),
            ("", false),
        ] {
            assert_eq!(is_nightly_version(version), nightly, "{version}");
            assert!(UpdateChannel::Nightly.offers(version), "{version}");
            assert_eq!(UpdateChannel::Stable.offers(version), !nightly, "{version}");
        }
    }

    #[test]
    fn a_build_starts_on_its_own_channel() {
        for (version, channel) in [
            ("0.1.0-nightly9", UpdateChannel::Nightly),
            ("0.1.0", UpdateChannel::Stable),
            ("0.1.0-rc.1", UpdateChannel::Stable),
            ("unknown", UpdateChannel::Stable),
        ] {
            assert_eq!(UpdateChannel::of_build(version), channel, "{version}");
        }
        assert_eq!(
            UpdateChannel::from_include_nightly(true),
            UpdateChannel::Nightly
        );
        assert_eq!(
            UpdateChannel::from_include_nightly(false),
            UpdateChannel::Stable
        );
    }

    #[test]
    fn switching_the_channel_wakes_the_checker_only_on_a_change() {
        let config = Config::new();
        assert_eq!(config.channel(), UpdateChannel::Stable);
        config.set_channel(UpdateChannel::Stable);
        config.set_channel(UpdateChannel::Nightly);
        assert_eq!(config.channel(), UpdateChannel::Nightly);
        config.set_channel(UpdateChannel::Stable);
        assert_eq!(config.channel(), UpdateChannel::Stable);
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
        assert_eq!(
            highest_release(&list, UpdateChannel::Stable)
                .unwrap()
                .tag_name,
            "v1.10.0"
        );
        assert!(highest_release(&list[2..6], UpdateChannel::Stable).is_none());
        assert!(highest_release(&[], UpdateChannel::Stable).is_none());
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

    struct MockReleaseSource {
        pages: Vec<Vec<Release>>,
        calls: Arc<Mutex<Vec<(String, u8)>>>,
    }

    impl MockReleaseSource {
        fn new(pages: Vec<Vec<Release>>) -> Self {
            Self {
                pages,
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> Vec<(String, u8)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ReleaseSource for MockReleaseSource {
        async fn fetch_page(&self, repository: &str, page: u8) -> reqwest::Result<Vec<Release>> {
            self.calls
                .lock()
                .unwrap()
                .push((repository.to_owned(), page));
            Ok(self
                .pages
                .get(page as usize - 1)
                .cloned()
                .unwrap_or_default())
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn watcher_retries_failed_initialization_on_recheck_and_reuses_client() {
        let config = Arc::new(Config::new());
        let (events, _receiver) = async_channel::unbounded();
        let source = MockReleaseSource::new(vec![]);
        let calls = source.calls.clone();
        let mut source = Some(source);
        let mut attempts = 0;
        config.set_repository("owner/repo");
        {
            let watcher = watch_with_client(events, config.clone(), || {
                attempts += 1;
                if attempts == 1 {
                    anyhow::bail!("temporary initialization failure");
                }
                Ok(source.take().expect("reuse the initialized client"))
            });
            tokio::pin!(watcher);
            assert!(futures_util::poll!(&mut watcher).is_pending());
            assert!(calls.lock().unwrap().is_empty());

            config.set_channel(UpdateChannel::Nightly);
            assert!(futures_util::poll!(&mut watcher).is_pending());
            config.set_repository("owner/other");
            assert!(futures_util::poll!(&mut watcher).is_pending());
        }
        assert_eq!(attempts, 2);
        assert_eq!(
            *calls.lock().unwrap(),
            vec![("owner/repo".to_owned(), 1), ("owner/other".to_owned(), 1)]
        );
    }

    fn nightlies(count: usize) -> Vec<Release> {
        (0..count)
            .map(|index| Release {
                tag_name: format!("v0.2.0-nightly{index}"),
                draft: false,
                prerelease: true,
                assets: vec![],
            })
            .collect()
    }

    #[tokio::test]
    async fn stable_update_found_on_page_two_after_a_full_page_of_nightlies() {
        let mut second = nightlies(29);
        second.extend(published(&["v0.1.5"]));
        let source = MockReleaseSource::new(vec![nightlies(30), second]);
        let releases = fetch_releases(&source, "owner/repo", UpdateChannel::Stable)
            .await
            .unwrap();
        assert_eq!(releases.len(), 60);
        let update = highest_release(&releases, UpdateChannel::Stable)
            .and_then(|release| {
                release.update_for(
                    "0.1.4",
                    &InstallStrategy::ReleasePage,
                    "owner/repo",
                    UpdateChannel::Stable,
                )
            })
            .expect("a stable update on page two");
        let CoreEvent::UpdateAvailable {
            version, notes_url, ..
        } = update
        else {
            panic!("expected a stable update");
        };
        assert_eq!(version, "0.1.5");
        assert_eq!(
            notes_url,
            "https://github.com/owner/repo/releases/tag/v0.1.5"
        );
        assert_eq!(
            source.calls(),
            vec![("owner/repo".to_owned(), 1), ("owner/repo".to_owned(), 2)]
        );
    }

    #[tokio::test]
    async fn no_stable_release_after_nightlies_stops_at_the_page_limit() {
        let source = MockReleaseSource::new(vec![
            nightlies(30),
            nightlies(30),
            nightlies(30),
            nightlies(30),
        ]);
        let releases = fetch_releases(&source, "owner/repo", UpdateChannel::Stable)
            .await
            .unwrap();
        assert_eq!(releases.len(), 90);
        assert!(highest_release(&releases, UpdateChannel::Stable).is_none());
        let calls = source.calls();
        assert_eq!(
            calls,
            vec![
                ("owner/repo".to_owned(), 1),
                ("owner/repo".to_owned(), 2),
                ("owner/repo".to_owned(), 3),
            ]
        );
    }

    #[tokio::test]
    async fn both_channels_select_from_their_first_eligible_page() {
        // Nightly has a candidate on page one and does not ask for page two.
        let mut first = nightlies(29);
        first.extend(published(&["v0.2.0-nightly100"]));
        let mut second = nightlies(29);
        second.extend(published(&["v0.1.0"]));
        let nightly_source = MockReleaseSource::new(vec![first.clone(), second.clone()]);
        let nightly = fetch_releases(&nightly_source, "owner/repo", UpdateChannel::Nightly)
            .await
            .unwrap();
        let latest = highest_release(&nightly, UpdateChannel::Nightly).unwrap();
        assert_eq!(latest.tag_name, "v0.2.0-nightly100");
        assert_eq!(nightly_source.calls(), vec![("owner/repo".to_owned(), 1)]);

        let stable_source = MockReleaseSource::new(vec![first, second]);
        let stable = fetch_releases(&stable_source, "owner/repo", UpdateChannel::Stable)
            .await
            .unwrap();
        let latest = highest_release(&stable, UpdateChannel::Stable).unwrap();
        assert_eq!(latest.tag_name, "v0.1.0");
        assert_eq!(
            stable_source.calls(),
            vec![("owner/repo".to_owned(), 1), ("owner/repo".to_owned(), 2)]
        );
        // The fetched list is selected on that channel like the single page.
        for (channel, releases) in [
            (UpdateChannel::Nightly, nightly),
            (UpdateChannel::Stable, stable),
        ] {
            let release = highest_release(&releases, channel).unwrap();
            assert!(
                release
                    .update_for(
                        "0.0.1",
                        &InstallStrategy::ReleasePage,
                        "owner/repo",
                        channel
                    )
                    .is_some()
            );
        }
    }

    #[test]
    fn builds_the_urls_of_a_repository() {
        assert_eq!(
            releases_api_url("owner/name", 1),
            "https://api.github.com/repos/owner/name/releases?per_page=30"
        );
        assert_eq!(
            releases_api_url("owner/name", 2),
            "https://api.github.com/repos/owner/name/releases?per_page=30&page=2"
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
                UpdateChannel::Stable
            ),
            Some(CoreEvent::UpdateAvailable { asset: None, .. }),
        ));
    }

    #[test]
    fn other_repositories_only_link_to_their_release_page() {
        let release = release(&["Diddy-1.10.0-macos-arm64.dmg", CHECKSUMS]);
        let strategy = InstallStrategy::MacDiskImage;
        let Some(CoreEvent::UpdateAvailable { asset, .. }) =
            release.update_for("1.0.0", &strategy, "diddydevs/DIDDY", UpdateChannel::Stable)
        else {
            panic!("an update is offered");
        };
        assert!(asset.is_some());
        let Some(CoreEvent::UpdateAvailable {
            asset, notes_url, ..
        }) = release.update_for("1.0.0", &strategy, "owner/fork", UpdateChannel::Stable)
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
                    UpdateChannel::Stable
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
                    UpdateChannel::Stable
                )
                .is_none()
        );
    }

    #[test]
    fn only_offers_installers_with_a_bounded_size() {
        let version = Version::new(1, 10, 0);
        let strategy = InstallStrategy::MacDiskImage;
        let mut release = release(&["Diddy-1.10.0-macos-arm64.dmg", CHECKSUMS]);
        for size in [0, MAX_INSTALLER_BYTES + 1] {
            release.assets[0].size = size;
            assert!(release.asset_for(&version, &strategy).is_none());
        }
        release.assets[0].size = MAX_INSTALLER_BYTES;
        assert_eq!(
            release.asset_for(&version, &strategy).unwrap().size,
            MAX_INSTALLER_BYTES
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
                    size: 3,
                })
                .collect(),
        }
    }
}

#[cfg(target_family = "wasm")]
fn http_client() -> Result<Client> {
    anyhow::bail!("The web client updates on reload")
}
#[cfg(target_family = "wasm")]
pub(crate) async fn watch(_: async_channel::Sender<CoreEvent>, _: Arc<Config>) {}
