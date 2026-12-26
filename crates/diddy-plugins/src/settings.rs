//! Settings a plugin declares in its manifest (`settings`): Diddy shows them, stores the user's
//! values per plugin in `state.json` and hands them to the plugin (`settings` host function,
//! `settings-changed` event). Everything here is pure: what a declaration may look like, and
//! what a stored value amounts to.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_SETTINGS: usize = 32;
const MAX_SETTING_ID_LEN: usize = 32;
const MAX_LABEL_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 280;
const MAX_OPTIONS: usize = 32;
const MAX_OPTION_VALUE_LEN: usize = 32;
/// Ranges stay within ± this, so no arithmetic on them can overflow.
const MAX_RANGE_MAGNITUDE: i64 = 1_000_000_000;

/// One setting of the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingSpec {
    /// Lower-case letters, digits, `-` and `_`, at most 32 characters.
    pub id: String,
    /// What Settings → Plugins calls it.
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Not listed in Settings → Plugins: the plugin's part of the call view changes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(flatten)]
    pub kind: SettingKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum SettingKind {
    /// On or off.
    Toggle { default: bool },
    /// One of a few named values.
    Choice {
        options: Vec<ChoiceOption>,
        default: String,
    },
    /// A whole number from `min` to `max`.
    Range {
        min: i64,
        max: i64,
        #[serde(default = "one")]
        step: i64,
        default: i64,
    },
}

fn one() -> i64 {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoiceOption {
    /// What the plugin gets: lower-case letters, digits, `-` and `_`.
    pub value: String,
    /// What the user reads.
    pub label: String,
}

/// The value of a setting, as the plugin gets it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "tag", content = "val", rename_all = "kebab-case")
)]
pub enum SettingValue {
    Toggle(bool),
    Choice(String),
    Number(i64),
}

impl SettingValue {
    /// How `state.json` stores it.
    pub fn to_json(&self) -> Value {
        match self {
            SettingValue::Toggle(on) => Value::Bool(*on),
            SettingValue::Choice(value) => Value::String(value.clone()),
            SettingValue::Number(number) => Value::from(*number),
        }
    }
}

impl SettingSpec {
    pub fn default_value(&self) -> SettingValue {
        match &self.kind {
            SettingKind::Toggle { default } => SettingValue::Toggle(*default),
            SettingKind::Choice { default, .. } => SettingValue::Choice(default.clone()),
            SettingKind::Range { default, .. } => SettingValue::Number(*default),
        }
    }

    /// What `stored` amounts to: the value if it fits the declaration (a number is clamped
    /// into range and onto a step), the default otherwise, also for a declaration that changed
    /// with an update of the plugin.
    pub fn value_of(&self, stored: Option<&Value>) -> SettingValue {
        let value = match (&self.kind, stored) {
            (SettingKind::Toggle { .. }, Some(Value::Bool(on))) => Some(SettingValue::Toggle(*on)),
            (SettingKind::Choice { options, .. }, Some(Value::String(value)))
                if options.iter().any(|option| &option.value == value) =>
            {
                Some(SettingValue::Choice(value.clone()))
            }
            (SettingKind::Range { min, max, step, .. }, Some(Value::Number(number))) => number
                .as_i64()
                .map(|number| SettingValue::Number(snap(number, *min, *max, *step))),
            _ => None,
        };
        value.unwrap_or_else(|| self.default_value())
    }

    /// Whether the user (or the call view) may set `value`; it is stored as [`Self::value_of`]
    /// reads it.
    pub fn accepts(&self, value: &SettingValue) -> bool {
        match (&self.kind, value) {
            (SettingKind::Toggle { .. }, SettingValue::Toggle(_)) => true,
            (SettingKind::Choice { options, .. }, SettingValue::Choice(value)) => {
                options.iter().any(|option| &option.value == value)
            }
            (SettingKind::Range { .. }, SettingValue::Number(_)) => true,
            _ => false,
        }
    }

    fn validate(&self) -> Result<(), String> {
        if !is_identifier(&self.id, MAX_SETTING_ID_LEN) {
            return Err(format!("{:?} is not a valid setting id", self.id));
        }
        let fail = |reason: &str| Err(format!("setting {}: {reason}", self.id));
        if !plain_text(&self.label, MAX_LABEL_CHARS, true) {
            return fail("the label must be 1 to 64 characters of plain text");
        }
        if !plain_text(&self.description, MAX_DESCRIPTION_CHARS, false) {
            return fail("the description must be at most 280 characters of plain text");
        }
        match &self.kind {
            SettingKind::Toggle { .. } => Ok(()),
            SettingKind::Choice { options, default } => {
                if options.is_empty() || options.len() > MAX_OPTIONS {
                    return fail("a choice needs 1 to 32 options");
                }
                for (index, option) in options.iter().enumerate() {
                    if !is_identifier(&option.value, MAX_OPTION_VALUE_LEN)
                        || !plain_text(&option.label, MAX_LABEL_CHARS, true)
                    {
                        return fail(&format!("option {:?} is not valid", option.value));
                    }
                    if options[..index].iter().any(|o| o.value == option.value) {
                        return fail(&format!("option {:?} is listed twice", option.value));
                    }
                }
                if options.iter().any(|option| &option.value == default) {
                    Ok(())
                } else {
                    fail("the default is none of the options")
                }
            }
            SettingKind::Range {
                min,
                max,
                step,
                default,
            } => {
                let bounded = |n: &i64| (-MAX_RANGE_MAGNITUDE..=MAX_RANGE_MAGNITUDE).contains(n);
                if !bounded(min) || !bounded(max) {
                    fail("min and max must be within ±1000000000")
                } else if min >= max || *step <= 0 || *step > max - min {
                    fail("a range needs min < max and a step from 1 to max - min")
                } else if snap(*default, *min, *max, *step) != *default {
                    fail("the default is not in the range or not on a step")
                } else {
                    Ok(())
                }
            }
        }
    }
}

/// `value` clamped into `min..=max` and onto the nearest step from `min`.
fn snap(value: i64, min: i64, max: i64, step: i64) -> i64 {
    let clamped = value.clamp(min, max);
    if step <= 1 {
        return clamped;
    }
    let steps = (clamped - min + step / 2) / step;
    (min + steps * step).min(max)
}

fn is_identifier(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn plain_text(value: &str, max_chars: usize, required: bool) -> bool {
    (!required || !value.trim().is_empty())
        && value.chars().count() <= max_chars
        && !value.chars().any(char::is_control)
}

/// Checks the manifest's `settings`.
pub fn validate_settings(settings: &[SettingSpec]) -> Result<(), String> {
    if settings.len() > MAX_SETTINGS {
        return Err(format!("at most {MAX_SETTINGS} settings"));
    }
    for (index, setting) in settings.iter().enumerate() {
        setting.validate()?;
        if settings[..index].iter().any(|other| other.id == setting.id) {
            return Err(format!("setting {} is listed twice", setting.id));
        }
    }
    Ok(())
}

/// Every declared setting with its value, in the manifest's order.
pub fn values(
    settings: &[SettingSpec],
    stored: &BTreeMap<String, Value>,
) -> Vec<(String, SettingValue)> {
    settings
        .iter()
        .map(|spec| (spec.id.clone(), spec.value_of(stored.get(&spec.id))))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse(value: Value) -> SettingSpec {
        serde_json::from_value(value).expect("a setting")
    }

    fn volume() -> SettingSpec {
        parse(
            json!({"id":"volume","label":"Volume","type":"range","min":0,"max":100,"default":80,"hidden":true}),
        )
    }

    fn quality() -> SettingSpec {
        parse(
            json!({"id":"quality","label":"Quality","type":"choice","default":"auto",
            "options":[{"value":"auto","label":"Auto"},{"value":"hd720","label":"720p"}]}),
        )
    }

    #[test]
    fn the_three_kinds_parse_and_validate() {
        let toggle = parse(
            json!({"id":"sponsorblock","label":"Skip sponsors","type":"toggle","default":false}),
        );
        assert_eq!(toggle.kind, SettingKind::Toggle { default: false });
        assert!(!toggle.hidden);
        assert!(volume().hidden);
        assert_eq!(
            volume().kind,
            SettingKind::Range {
                min: 0,
                max: 100,
                step: 1,
                default: 80
            }
        );
        assert!(validate_settings(&[toggle, volume(), quality()]).is_ok());
        assert!(
            serde_json::from_value::<SettingSpec>(json!({"id":"x","label":"X","type":"color"}))
                .is_err()
        );
    }

    #[test]
    fn declarations_are_checked_strictly() {
        let bad = [
            json!({"id":"Volume","label":"V","type":"toggle","default":true}),
            json!({"id":"v","label":"","type":"toggle","default":true}),
            json!({"id":"v","label":"a\nb","type":"toggle","default":true}),
            json!({"id":"v","label":"V","type":"choice","default":"x","options":[]}),
            json!({"id":"v","label":"V","type":"choice","default":"x","options":[{"value":"y","label":"Y"}]}),
            json!({"id":"v","label":"V","type":"choice","default":"y","options":[{"value":"y","label":"Y"},{"value":"y","label":"Z"}]}),
            json!({"id":"v","label":"V","type":"choice","default":"Y","options":[{"value":"Y","label":"Y"}]}),
            json!({"id":"v","label":"V","type":"range","min":5,"max":5,"default":5}),
            json!({"id":"v","label":"V","type":"range","min":0,"max":10,"step":0,"default":0}),
            json!({"id":"v","label":"V","type":"range","min":0,"max":10,"default":11}),
            json!({"id":"v","label":"V","type":"range","min":0,"max":10,"step":5,"default":3}),
            json!({"id":"v","label":"V","type":"range","min":i64::MIN,"max":0,"default":0}),
        ];
        for setting in bad {
            assert!(
                validate_settings(&[parse(setting.clone())]).is_err(),
                "{setting}"
            );
        }
        assert!(validate_settings(&[volume(), volume()]).is_err(), "twice");
    }

    #[test]
    fn stored_values_are_used_when_they_fit_and_replaced_otherwise() {
        assert_eq!(volume().value_of(None), SettingValue::Number(80));
        assert_eq!(
            volume().value_of(Some(&json!(40))),
            SettingValue::Number(40)
        );
        assert_eq!(
            volume().value_of(Some(&json!(400))),
            SettingValue::Number(100)
        );
        assert_eq!(volume().value_of(Some(&json!(-3))), SettingValue::Number(0));
        assert_eq!(
            volume().value_of(Some(&json!(4.5))),
            SettingValue::Number(80)
        );
        assert_eq!(
            volume().value_of(Some(&json!("40"))),
            SettingValue::Number(80)
        );
        assert_eq!(
            quality().value_of(Some(&json!("hd720"))),
            SettingValue::Choice("hd720".into())
        );
        assert_eq!(
            quality().value_of(Some(&json!("hd4320"))),
            SettingValue::Choice("auto".into())
        );
        let stepped = parse(
            json!({"id":"s","label":"S","type":"range","min":0,"max":100,"step":25,"default":50}),
        );
        assert_eq!(stepped.value_of(Some(&json!(60))), SettingValue::Number(50));
        assert_eq!(stepped.value_of(Some(&json!(65))), SettingValue::Number(75));
        assert_eq!(
            stepped.value_of(Some(&json!(99))),
            SettingValue::Number(100)
        );
    }

    #[test]
    fn only_values_of_the_right_kind_are_accepted() {
        assert!(volume().accepts(&SettingValue::Number(1000)));
        assert!(!volume().accepts(&SettingValue::Toggle(true)));
        assert!(quality().accepts(&SettingValue::Choice("hd720".into())));
        assert!(!quality().accepts(&SettingValue::Choice("hd4320".into())));
    }

    #[test]
    fn values_follow_the_manifest() {
        let stored = BTreeMap::from([
            ("volume".to_owned(), json!(30)),
            ("gone".to_owned(), json!(true)),
        ]);
        assert_eq!(
            values(&[volume(), quality()], &stored),
            [
                ("volume".to_owned(), SettingValue::Number(30)),
                ("quality".to_owned(), SettingValue::Choice("auto".into())),
            ]
        );
        assert_eq!(SettingValue::Number(30).to_json(), json!(30));
        assert_eq!(SettingValue::Choice("a".into()).to_json(), json!("a"));
        assert_eq!(SettingValue::Toggle(true).to_json(), json!(true));
    }
}
