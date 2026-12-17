//! This device's own choices for the player (never shared): volume, mute, quality and whether
//! SponsorBlock segments are skipped.

use super::server::PlayerCommand;
use super::sponsorblock::SponsorCategory;
use super::youtube::QualityChoice;
use crate::settings::Settings;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchPrefs {
    /// 0..=100
    pub volume: u8,
    pub muted: bool,
    /// Asked of YouTube; it may pick another quality.
    pub quality: QualityChoice,
    /// Skip the categories of [`SponsorCategory::DEFAULT`].
    pub sponsorblock: bool,
}

impl Default for WatchPrefs {
    fn default() -> Self {
        Self {
            volume: 80,
            muted: false,
            quality: QualityChoice::Auto,
            sponsorblock: false,
        }
    }
}

impl WatchPrefs {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            volume: settings.watch_together_volume.min(100),
            muted: settings.watch_together_muted,
            quality: settings.watch_together_quality,
            sponsorblock: settings.watch_together_sponsorblock,
        }
    }

    pub fn categories(&self) -> &'static [SponsorCategory] {
        if self.sponsorblock {
            &SponsorCategory::DEFAULT
        } else {
            &[]
        }
    }

    /// What the player needs to hear to follow these choices.
    pub fn commands(&self) -> Vec<PlayerCommand> {
        let mut commands = vec![
            PlayerCommand::SetVolume(self.volume.min(100)),
            if self.muted {
                PlayerCommand::Mute
            } else {
                PlayerCommand::Unmute
            },
        ];
        commands.extend(self.quality_command());
        commands
    }

    /// Nothing for Auto: YouTube decides.
    pub fn quality_command(&self) -> Option<PlayerCommand> {
        self.quality
            .api_name()
            .map(|name| PlayerCommand::SetQuality(name.to_owned()))
    }
}

/// Whether YouTube plays another quality than the chosen one (only worth telling the user when
/// the choice is not Auto).
pub fn quality_ignored(choice: QualityChoice, reported: Option<&str>) -> bool {
    match (choice.api_name(), reported) {
        (Some(wanted), Some(reported)) => wanted != reported,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_player_hears_volume_mute_and_a_chosen_quality() {
        let mut prefs = WatchPrefs::default();
        assert_eq!(
            prefs.commands(),
            [PlayerCommand::SetVolume(80), PlayerCommand::Unmute]
        );
        prefs.muted = true;
        prefs.volume = 250;
        prefs.quality = QualityChoice::Hd720;
        assert_eq!(
            prefs.commands(),
            [
                PlayerCommand::SetVolume(100),
                PlayerCommand::Mute,
                PlayerCommand::SetQuality("hd720".into())
            ]
        );
    }

    #[test]
    fn sponsorblock_skips_the_default_categories() {
        let mut prefs = WatchPrefs::default();
        assert!(prefs.categories().is_empty());
        prefs.sponsorblock = true;
        assert_eq!(prefs.categories(), SponsorCategory::DEFAULT);
    }

    #[test]
    fn the_settings_become_prefs() {
        let settings = Settings {
            watch_together_volume: 35,
            watch_together_muted: true,
            watch_together_quality: QualityChoice::Large,
            watch_together_sponsorblock: true,
            ..Settings::default()
        };
        assert_eq!(
            WatchPrefs::from_settings(&settings),
            WatchPrefs {
                volume: 35,
                muted: true,
                quality: QualityChoice::Large,
                sponsorblock: true
            }
        );
        assert_eq!(WatchPrefs::from_settings(&Settings::default()).volume, 80);
    }

    #[test]
    fn a_different_quality_is_only_noticed_for_a_chosen_one() {
        assert!(quality_ignored(QualityChoice::Hd1080, Some("large")));
        assert!(!quality_ignored(QualityChoice::Hd1080, Some("hd1080")));
        assert!(!quality_ignored(QualityChoice::Auto, Some("large")));
        assert!(!quality_ignored(QualityChoice::Hd1080, None));
    }
}
