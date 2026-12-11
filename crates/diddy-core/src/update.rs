//! Discover stable GitHub releases independently of the Matrix session.

mod install;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use reqwest::Client;
use semver::Version;
use serde::Deserialize;
use tokio::time::{self, Instant, MissedTickBehavior};

use crate::CoreEvent;

pub use install::UpdateOutcome;
pub(crate) use install::install;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/DiddyDevs/diddy/releases";
const LATEST: &str = "https://api.github.com/repos/DiddyDevs/diddy/releases/latest";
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
    WindowsInstaller,
    MacDiskImage,
    ReleasePage,
}

impl InstallStrategy {
    fn detect(os: &str, arch: &str, appimage: Option<PathBuf>) -> Self {
        match (os, arch, appimage) {
            ("linux", "x86_64", Some(path)) if !path.as_os_str().is_empty() => Self::AppImage(path),
            ("windows", _, _) => Self::WindowsInstaller,
            // Releases build for Apple silicon only; Intel Macs get the release page.
            ("macos", "aarch64", _) => Self::MacDiskImage,
            _ => Self::ReleasePage,
        }
    }

    /// The file name the release pipeline gives the installer (packaging/linux/build-appimage.sh,
    /// packaging/windows/diddy.iss, packaging/macos/build-app.sh). Windows on ARM runs the x64
    /// installer under emulation.
    fn asset_name(&self, version: &Version) -> Option<String> {
        let suffix = match self {
            Self::AppImage(_) => "-x86_64.AppImage",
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
    fn update_for(&self, current: &str, strategy: &InstallStrategy) -> Option<CoreEvent> {
        if self.draft || self.prerelease {
            return None;
        }
        let version = newer_stable_version(current, &self.tag_name)?;
        let asset = self.asset_for(&version, strategy);
        Some(CoreEvent::UpdateAvailable {
            version: version.to_string(),
            notes_url: format!("{RELEASES}/tag/{}", self.tag_name),
            asset,
        })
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

fn newer_stable_version(current: &str, tag: &str) -> Option<Version> {
    let current = Version::parse(current).ok()?;
    let latest = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    (latest.pre.is_empty() && latest.cmp_precedence(&current).is_gt()).then_some(latest)
}

fn http_client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("Diddy/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()?)
}

pub(crate) async fn watch(events: async_channel::Sender<CoreEvent>, enabled: Arc<AtomicBool>) {
    if std::env::var_os("DIDDY_NO_UPDATE_CHECK").is_some_and(|value| value == "1") {
        return;
    }
    let client = match http_client() {
        Ok(client) => client,
        Err(error) => {
            tracing::debug!(%error, "could not initialize the update checker");
            return;
        }
    };
    let strategy = InstallStrategy::detect(
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::var_os("APPIMAGE").map(PathBuf::from),
    );
    let mut checks = time::interval_at(
        Instant::now() + Duration::from_secs(30),
        Duration::from_secs(6 * 60 * 60),
    );
    checks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        checks.tick().await;
        if events.is_closed() {
            break;
        }
        if !enabled.load(Ordering::Relaxed) {
            continue;
        }
        match latest_release(&client).await {
            Ok(release) => {
                if let Some(event) = release.update_for(VERSION, &strategy) {
                    let _ = events.try_send(event);
                }
            }
            Err(error) => {
                tracing::debug!(error = %error.without_url(), "could not check for a Diddy update")
            }
        }
    }
}

async fn latest_release(client: &Client) -> reqwest::Result<Release> {
    client
        .get(LATEST)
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
            assert_eq!(newer_stable_version(current, tag).is_some(), newer, "{tag}");
        }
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
                InstallStrategy::ReleasePage,
            ),
            (
                "linux",
                "x86_64",
                Some(PathBuf::new()),
                InstallStrategy::ReleasePage,
            ),
            ("linux", "x86_64", None, InstallStrategy::ReleasePage),
            ("windows", "x86_64", None, InstallStrategy::WindowsInstaller),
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
            release.update_for("1.0.0", &InstallStrategy::MacDiskImage),
            Some(CoreEvent::UpdateAvailable { asset: None, .. }),
        ));
    }

    #[test]
    fn ignores_drafts_and_releases_marked_as_prereleases() {
        let mut release = release(&[]);
        release.draft = true;
        assert!(
            release
                .update_for("1.0.0", &InstallStrategy::ReleasePage)
                .is_none()
        );
        release.draft = false;
        release.prerelease = true;
        assert!(
            release
                .update_for("1.0.0", &InstallStrategy::ReleasePage)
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
