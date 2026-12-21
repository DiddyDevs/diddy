//! This device's own choices for the player (never shared): volume, mute, quality and whether
//! SponsorBlock segments are skipped. They are the plugin's settings (`plugin.json`), which the
//! plugin reads from Diddy with the call and whenever they change.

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

/// The value of a setting, as the host hands it over (WIT `setting-value`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingValue {
    Toggle(bool),
    Choice(String),
    Number(i64),
}

/// The choice of `quality` that lets YouTube decide.
pub const AUTO_QUALITY: &str = "auto";

impl WatchPrefs {
    /// The choices from the plugin's settings (ids of `plugin.json`); what is missing or of
    /// another kind keeps its default.
    pub fn from_settings(settings: &[(String, SettingValue)]) -> Self {
        let mut prefs = Self::default();
        for (id, value) in settings {
            match (id.as_str(), value) {
                ("volume", SettingValue::Number(volume)) => {
                    prefs.volume = u8::try_from((*volume).clamp(0, 100)).unwrap_or(100);
                }
                ("muted", SettingValue::Toggle(muted)) => prefs.muted = *muted,
                ("quality", SettingValue::Choice(quality)) => {
                    prefs.quality = (quality != AUTO_QUALITY).then(|| quality.clone());
                }
                ("sponsorblock", SettingValue::Toggle(on)) => prefs.sponsorblock = *on,
                _ => {}
            }
        }
        prefs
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
    fn the_settings_become_the_choices() {
        let settings = [
            ("volume".to_owned(), SettingValue::Number(250)),
            ("muted".to_owned(), SettingValue::Toggle(true)),
            ("quality".to_owned(), SettingValue::Choice("hd720".into())),
            ("sponsorblock".to_owned(), SettingValue::Toggle(true)),
            ("other".to_owned(), SettingValue::Toggle(true)),
        ];
        assert_eq!(
            WatchPrefs::from_settings(&settings),
            WatchPrefs {
                volume: 100,
                muted: true,
                quality: Some("hd720".into()),
                sponsorblock: true,
            }
        );
        let auto = [
            (
                "quality".to_owned(),
                SettingValue::Choice(AUTO_QUALITY.into()),
            ),
            ("volume".to_owned(), SettingValue::Toggle(true)),
        ];
        assert_eq!(WatchPrefs::from_settings(&auto), WatchPrefs::default());
    }

    #[test]
    fn the_manifest_declares_what_is_read() {
        let manifest: serde_json::Value = serde_json::from_str(include_str!(
            "../../diddy-watch-together-plugin/plugin.json"
        ))
        .unwrap();
        let ids: Vec<&str> = manifest["settings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["sponsorblock", "volume", "muted", "quality"]);
        let defaults = &manifest["settings"];
        assert_eq!(defaults[1]["default"], 80);
        assert_eq!(defaults[3]["default"], AUTO_QUALITY);
    }

    #[test]
    fn sponsorblock_skips_the_default_categories() {
        let mut prefs = WatchPrefs::default();
        assert!(prefs.categories().is_empty());
        prefs.sponsorblock = true;
        assert_eq!(prefs.categories(), SponsorCategory::DEFAULT);
    }
}
