//! This device's own choices for the player (never shared): volume, mute, quality and whether
//! SponsorBlock segments are skipped. Diddy sends them with the call and whenever they change.

use crate::player::PlayerCommand;
use crate::sponsorblock::SponsorCategory;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchPrefs {
    /// 0..=100
    pub volume: u8,
    pub muted: bool,
    /// A quality name of the IFrame API, asked of YouTube (it may pick another one); `None`
    /// lets YouTube decide.
    pub quality: Option<String>,
    /// Skip the categories of [`SponsorCategory::DEFAULT`].
    pub sponsorblock: bool,
}

impl Default for WatchPrefs {
    fn default() -> Self {
        Self {
            volume: 80,
            muted: false,
            quality: None,
            sponsorblock: false,
        }
    }
}

impl WatchPrefs {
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

    /// Nothing without a choice: YouTube decides.
    pub fn quality_command(&self) -> Option<PlayerCommand> {
        self.quality.clone().map(PlayerCommand::SetQuality)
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
        prefs.quality = Some("hd720".into());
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
}
