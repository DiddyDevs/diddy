//! The newer release Diddy knows of: what the card at the edge of the window and
//! the row in the settings show of it, and what changes it.

use std::path::PathBuf;

use diddy_core::{UpdateAsset, UpdateChannel, is_skipped_update};

#[cfg(test)]
mod spec;

/// A manual check belongs to one uninterrupted selection, even if the user
/// switches back before the network responds.
#[derive(Clone, Debug, Default)]
pub(crate) struct UpdateSource {
    pub(crate) repository: String,
    pub(crate) channel: UpdateChannel,
    pub(crate) generation: u64,
}

impl UpdateSource {
    pub(crate) fn select(&mut self, repository: &str, channel: UpdateChannel) {
        if self.channel != channel || self.repository != repository {
            self.generation += 1;
            repository.clone_into(&mut self.repository);
            self.channel = channel;
        }
    }

    pub(crate) fn accept<T>(&self, generation: u64, result: T) -> Option<T> {
        (generation == self.generation).then_some(result)
    }
}

/// Generic over the installer so that the tests need none.
#[derive(Clone, Debug)]
pub(crate) struct Updates<A = UpdateAsset>(Option<Notice<A>>);

#[derive(Clone, Debug)]
pub(crate) struct Notice<A = UpdateAsset> {
    pub(crate) version: String,
    pub(crate) notes_url: String,
    pub(crate) asset: Option<A>,
    pub(crate) phase: Phase,
    /// The card was closed. The settings still show the release.
    closed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Available,
    Downloading,
    Failed,
    RestartReady(PathBuf),
    DiskImageOpened,
}

/// How an installation ended.
#[derive(Clone, Debug)]
pub(crate) enum Installed {
    Restart(PathBuf),
    DiskImage,
    /// An installer runs and waits for Diddy to quit.
    Quit,
    Failed,
}

impl<A> Default for Updates<A> {
    fn default() -> Self {
        Self(None)
    }
}

impl<A: Clone> Updates<A> {
    /// Takes in a release a check found, unless the user skipped that version.
    /// While one is being installed or its restart is offered, a newer one
    /// waits for a later check.
    ///
    /// `requested` is a check the user asked for ("Check now"): it shows the
    /// release even if it was skipped or its card closed.
    pub(crate) fn announce(
        &mut self,
        version: String,
        notes_url: String,
        asset: Option<A>,
        skipped: &str,
        requested: bool,
    ) {
        if !requested && is_skipped_update(&version, skipped) {
            return;
        }
        if let Some(notice) = &mut self.0 {
            if notice.version == version {
                notice.asset = asset;
                notice.closed = notice.closed && !requested;
                return;
            }
            if notice.phase == Phase::Downloading
                || (matches!(notice.phase, Phase::RestartReady(_)) && !notice.closed)
            {
                return;
            }
        }
        self.0 = Some(Notice {
            version,
            notes_url,
            asset,
            phase: Phase::Available,
            closed: false,
        });
    }

    /// A check the user asked for found nothing newer: an offer from earlier is
    /// gone. What was already downloaded stays.
    pub(crate) fn up_to_date(&mut self) {
        if self
            .0
            .as_ref()
            .is_some_and(|notice| matches!(notice.phase, Phase::Available | Phase::Failed))
        {
            self.0 = None;
        }
    }

    /// The release to show on `channel`. A download stays in sight whatever the
    /// channel is by now.
    pub(crate) fn offered(&self, channel: UpdateChannel) -> Option<&Notice<A>> {
        self.0.as_ref().filter(|notice| {
            channel.offers(&notice.version)
                || matches!(notice.phase, Phase::Downloading | Phase::RestartReady(_))
        })
    }

    /// The release the card shows.
    pub(crate) fn card(&self, channel: UpdateChannel) -> Option<&Notice<A>> {
        self.offered(channel).filter(|notice| !notice.closed)
    }

    /// Closes the card, for this session or, with `skip`, for good: then the
    /// version to remember as skipped.
    pub(crate) fn close(&mut self, skip: bool) -> Option<String> {
        let notice = self.0.as_mut()?;
        if notice.phase == Phase::Downloading {
            return None;
        }
        notice.closed = true;
        (skip && notice.phase.skippable()).then(|| notice.version.clone())
    }

    /// Starts installing: what to download, or `None` when there is nothing to
    /// start. The card shows again, so that its end is seen.
    pub(crate) fn start_install(&mut self) -> Option<A> {
        let notice = self.0.as_mut()?;
        if !matches!(notice.phase, Phase::Available | Phase::Failed) {
            return None;
        }
        let asset = notice.asset.clone()?;
        notice.phase = Phase::Downloading;
        notice.closed = false;
        Some(asset)
    }

    /// The installation ended.
    pub(crate) fn installed(&mut self, result: Installed) {
        let Some(notice) = &mut self.0 else {
            return;
        };
        if notice.phase != Phase::Downloading {
            return;
        }
        notice.phase = match result {
            Installed::Restart(path) => Phase::RestartReady(path),
            Installed::DiskImage => Phase::DiskImageOpened,
            Installed::Quit => {
                notice.closed = true;
                Phase::Available
            }
            Installed::Failed => Phase::Failed,
        };
    }
}

impl Phase {
    /// "Skip this version" is offered while the version is only offered.
    pub(crate) fn skippable(&self) -> bool {
        matches!(self, Self::Available | Self::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STABLE: UpdateChannel = UpdateChannel::Stable;

    fn found(updates: &mut Updates<()>, version: &str, skipped: &str, requested: bool) {
        updates.announce(version.into(), "url".into(), Some(()), skipped, requested);
    }

    fn version(updates: &Updates<()>) -> Option<&str> {
        updates.card(STABLE).map(|notice| notice.version.as_str())
    }

    #[test]
    fn a_skipped_version_is_not_announced_again() {
        let mut updates = Updates::default();
        found(&mut updates, "1.5.1", "1.5.1", false);
        assert_eq!(version(&updates), None);
        found(&mut updates, "1.5.2", "1.5.1", false);
        assert_eq!(version(&updates), Some("1.5.2"));
    }

    #[test]
    fn delayed_manual_results_do_not_cross_update_sources() {
        use UpdateChannel::{Nightly, Stable};
        for (repository, channel) in [("other/fork", Stable), ("owner/app", Nightly)] {
            let mut source = UpdateSource::default();
            source.select("owner/app", Stable);
            let first = source.generation;
            source.select("owner/app", Stable);
            assert_eq!(source.generation, first);
            source.select(repository, channel);
            let second = source.generation;
            for result in [Ok(Some("old release")), Ok(None), Err("offline")] {
                assert_eq!(source.accept(first, result), None);
                assert_eq!(source.accept(second, result), Some(result));
            }
            source.select("owner/app", Stable);
            for result in [Ok(Some("old release")), Ok(None), Err("offline")] {
                assert_eq!(source.accept(first, result), None);
                assert_eq!(source.accept(second, result), None);
                assert_eq!(source.accept(source.generation, result), Some(result));
            }
        }
    }

    #[test]
    fn check_now_shows_a_skipped_or_closed_version() {
        let mut updates = Updates::default();
        found(&mut updates, "1.5.1", "1.5.1", true);
        assert_eq!(version(&updates), Some("1.5.1"));
        updates.close(false);
        // The hourly check leaves a closed card closed for the session.
        found(&mut updates, "1.5.1", "", false);
        assert_eq!(version(&updates), None);
        found(&mut updates, "1.5.1", "", true);
        assert_eq!(version(&updates), Some("1.5.1"));
    }

    #[test]
    fn a_running_install_is_not_replaced() {
        let mut updates = Updates::default();
        found(&mut updates, "1.5.1", "", false);
        assert_eq!(updates.start_install(), Some(()));
        found(&mut updates, "1.5.2", "", false);
        updates.up_to_date();
        assert_eq!(version(&updates), Some("1.5.1"));
        assert_eq!(updates.start_install(), None);
    }

    #[test]
    fn a_closed_card_keeps_the_download_for_the_settings() {
        let mut updates = Updates::default();
        found(&mut updates, "1.5.1", "", false);
        updates.start_install();
        updates.installed(Installed::Restart("new".into()));
        updates.close(false);
        assert_eq!(version(&updates), None);
        let notice = updates.offered(STABLE).unwrap();
        assert_eq!(notice.phase, Phase::RestartReady("new".into()));
    }

    #[test]
    fn only_an_offered_version_is_skipped() {
        assert!(Phase::Available.skippable());
        assert!(Phase::Failed.skippable());
        assert!(!Phase::Downloading.skippable());
        assert!(!Phase::RestartReady(PathBuf::new()).skippable());
        assert!(!Phase::DiskImageOpened.skippable());
    }
}
