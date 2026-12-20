//! The video quality the user asks of watch together's player (Settings → Calls) and the labels
//! of the qualities YouTube reports. It moves into the plugin's own settings with #758.

use serde::{Deserialize, Serialize};

/// Quality levels the user can ask for; YouTube treats the choice as a hint at most.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityChoice {
    Small,
    Medium,
    Large,
    #[serde(rename = "hd720")]
    Hd720,
    #[serde(rename = "hd1080")]
    Hd1080,
    Highres,
    /// Last, because `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    Auto,
}

impl QualityChoice {
    pub const ALL: [Self; 7] = [
        Self::Auto,
        Self::Small,
        Self::Medium,
        Self::Large,
        Self::Hd720,
        Self::Hd1080,
        Self::Highres,
    ];

    /// The name the IFrame API knows (`None` for Auto: nothing is asked for).
    pub fn api_name(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Small => Some("small"),
            Self::Medium => Some("medium"),
            Self::Large => Some("large"),
            Self::Hd720 => Some("hd720"),
            Self::Hd1080 => Some("hd1080"),
            Self::Highres => Some("highres"),
        }
    }

    pub fn label(self) -> &'static str {
        quality_label(self.api_name().unwrap_or("auto")).unwrap_or("Auto")
    }
}

/// The label of any quality name YouTube reports.
pub fn quality_label(name: &str) -> Option<&'static str> {
    Some(match name {
        "auto" => "Auto",
        "tiny" => "144p",
        "small" => "240p",
        "medium" => "360p",
        "large" => "480p",
        "hd720" => "720p",
        "hd1080" => "1080p",
        "hd1440" => "1440p",
        "hd2160" => "2160p",
        "highres" => "Highest",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualities_have_labels_and_api_names() {
        assert_eq!(QualityChoice::default(), QualityChoice::Auto);
        assert_eq!(QualityChoice::Auto.api_name(), None);
        assert_eq!(QualityChoice::Hd1080.label(), "1080p");
        assert_eq!(QualityChoice::Highres.label(), "Highest");
        assert_eq!(QualityChoice::Auto.label(), "Auto");
        for choice in QualityChoice::ALL {
            let json = serde_json::to_string(&choice).unwrap();
            assert_eq!(
                serde_json::from_str::<QualityChoice>(&json).unwrap(),
                choice
            );
            if let Some(name) = choice.api_name() {
                assert_eq!(json, format!("\"{name}\""));
            }
        }
        assert_eq!(
            serde_json::from_str::<QualityChoice>("\"8k\"").unwrap(),
            QualityChoice::Auto
        );
        assert_eq!(quality_label("tiny"), Some("144p"));
        assert_eq!(quality_label("nope"), None);
    }
}
