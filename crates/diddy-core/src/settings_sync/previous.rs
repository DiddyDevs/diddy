//! The settings the previous client shared. It keeps them in the same account data event, under
//! its own names and with its own values. They are only read: what changes here is written under
//! our names, with a newer stamp.

use serde_json::{Map, Value, json};

use super::{Shared, stamp};

/// The switches and texts that only have another name.
const RENAMED: [(&str, &str); 12] = [
    ("monochromeMode", "monochrome_mode"),
    ("showDirectsInSpaces", "direct_messages_in_spaces"),
    ("legacyUsernameColor", "legacy_username_color"),
    ("enterForNewline", "enter_for_newline"),
    ("isMarkdown", "markdown_formatting"),
    ("hideMembershipEvents", "hide_membership_events"),
    ("hideNickAvatarEvents", "hide_profile_events"),
    ("showHiddenEvents", "show_hidden_events"),
    ("mediaAutoLoad", "media_auto_load"),
    ("urlPreview", "url_preview"),
    ("encUrlPreview", "url_preview_encrypted"),
    ("hour24Clock", "hour24_clock"),
];

const THEMES: [(&str, &str); 3] = [
    ("themeId", "theme"),
    ("lightThemeId", "light_theme"),
    ("darkThemeId", "dark_theme"),
];

/// Takes over into `shared` what the previous client changed later.
pub(super) fn read(values: &Map<String, Value>, at: &Map<String, Value>, shared: &mut Shared) {
    let changed = |key: &str| Some((values.get(key)?, at.get(key).and_then(stamp)?));
    let mut take = |key: &str, value: Value, ts: u64| {
        if shared.at.get(key).is_none_or(|ours| ts > *ours) {
            shared.values.insert(key.to_owned(), value);
            shared.at.insert(key.to_owned(), ts);
        }
    };
    for (theirs, ours) in RENAMED {
        if let Some((value @ Value::Bool(_), ts)) = changed(theirs) {
            take(ours, value.clone(), ts);
        }
    }
    for (theirs, ours) in THEMES {
        if let Some((value, ts)) = changed(theirs)
            && let Some(theme) = theme(value)
        {
            take(ours, json!(theme), ts);
        }
    }
    if let Some((value, ts)) = changed("messageLayout")
        && let Some(layout) = choice(value, &["modern", "compact", "bubble"])
    {
        take("message_layout", json!(layout), ts);
    }
    if let Some((value, ts)) = changed("messageSpacing")
        && let Some(spacing) = value.as_str().and_then(spacing)
    {
        take("message_spacing", json!(spacing), ts);
    }
    if let Some((value, ts)) = changed("memberSortFilterIndex")
        && let Some(sort) = choice(value, &["a_to_z", "z_to_a", "newest", "oldest"])
    {
        take("member_sort", json!(sort), ts);
    }
    if let Some((Value::String(pattern), ts)) = changed("dateFormatString")
        && !pattern.is_empty()
    {
        take("date_format", json!(pattern), ts);
    }
    if let Some((Value::Bool(follows_system), ts)) = changed("useSystemTheme") {
        if *follows_system {
            take("theme_mode", json!("system"), ts);
        } else {
            // Without a stamp it is the default, a dark one.
            let (value, chosen) = changed("themeId").unwrap_or((&Value::Null, 0));
            let mode = if theme(value).is_some_and(is_light) {
                "light"
            } else {
                "dark"
            };
            take("theme_mode", json!(mode), ts.max(chosen));
        }
    }
}

/// Our id of a theme: the same without the ending.
fn theme(id: &Value) -> Option<&str> {
    id.as_str()?
        .strip_suffix("-theme")
        .filter(|id| !id.is_empty())
}

fn is_light(theme: &str) -> bool {
    ["light", "silver", "valentine", "easter"].contains(&theme)
}

/// A choice that is stored as its place in the menu.
fn choice(value: &Value, menu: &[&'static str]) -> Option<&'static str> {
    menu.get(usize::try_from(value.as_u64()?).ok()?).copied()
}

fn spacing(size: &str) -> Option<&'static str> {
    Some(match size {
        "0" => "none",
        "100" => "ultra_small",
        "200" => "extra_small",
        "300" => "small",
        "400" => "normal",
        "500" => "large",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{SYNCED_KEYS, Stamps, Values, apply_values, merge, synced_values};
    use super::*;
    use crate::settings::Settings;

    /// What the previous client writes, every setting changed at `ts`.
    fn content(values: Value, ts: u64) -> Value {
        let at: Map<String, Value> = values
            .as_object()
            .unwrap()
            .keys()
            .map(|key| (key.clone(), json!(ts)))
            .collect();
        json!({ "v": 1, "values": values, "at": at })
    }

    #[test]
    fn every_setting_of_the_previous_client_arrives() {
        let content = content(
            json!({
                "themeId": "butter-theme",
                "useSystemTheme": false,
                "lightThemeId": "silver-theme",
                "darkThemeId": "daaark-theme",
                "monochromeMode": true,
                "isMarkdown": false,
                "showDirectsInSpaces": true,
                "memberSortFilterIndex": 2,
                "enterForNewline": true,
                "messageLayout": 2,
                "messageSpacing": "500",
                "hideMembershipEvents": true,
                "hideNickAvatarEvents": false,
                "mediaAutoLoad": false,
                "urlPreview": false,
                "encUrlPreview": false,
                "showHiddenEvents": true,
                "legacyUsernameColor": true,
                "hour24Clock": true,
                "dateFormatString": "YYYY-MM-DD",
                // Settings we do not have.
                "editorToolbar": true,
                "twitterEmoji": true,
                "hideActivity": true,
            }),
            50,
        );
        let shared = Shared::from_content(&content);
        // The accent, the way to swipe and the skin tone are ours alone.
        let missing: Vec<_> = SYNCED_KEYS
            .into_iter()
            .filter(|key| !shared.values.contains_key(*key))
            .collect();
        assert_eq!(
            missing,
            ["accent", "own_accent", "reply_swipe", "emoji_skin_tone"]
        );
        assert!(shared.at.values().all(|ts| *ts == 50));

        // Each is stored as it is, and none was the default already.
        let defaults = synced_values(&Settings::default());
        let taken = synced_values(&apply_values(&Settings::default(), &shared.values));
        for (key, value) in &shared.values {
            assert_eq!(taken.get(key), Some(value), "{key}");
            assert_ne!(defaults.get(key), Some(value), "{key}");
        }
        assert_eq!(taken["theme"], json!("butter"));
        assert_eq!(taken["theme_mode"], json!("dark"));
        assert_eq!(taken["message_layout"], json!("bubble"));
        assert_eq!(taken["member_sort"], json!("newest"));
    }

    #[test]
    fn every_place_in_a_menu_is_a_choice_of_ours() {
        let key_of = |theirs: &str, value: Value| {
            let shared = Shared::from_content(&content(json!({ theirs: value }), 1));
            let (key, value) = shared.values.into_iter().next()?;
            let applied = apply_values(
                &Settings::default(),
                &Values::from_iter([(key.clone(), value.clone())]),
            );
            assert_eq!(synced_values(&applied).get(&key), Some(&value));
            Some(value)
        };
        for (theirs, places) in [("messageLayout", 3), ("memberSortFilterIndex", 4)] {
            for place in 0..places {
                assert!(key_of(theirs, json!(place)).is_some(), "{theirs} {place}");
            }
            for wrong in [json!(places), json!(-1), json!(0.5), json!("1")] {
                assert_eq!(key_of(theirs, wrong), None);
            }
        }
        for size in ["0", "100", "200", "300", "400", "500"] {
            assert!(key_of("messageSpacing", json!(size)).is_some(), "{size}");
        }
        for (theirs, wrong) in [
            ("messageSpacing", json!("250")),
            ("messageSpacing", json!(300)),
            ("dateFormatString", json!("")),
            ("themeId", json!("-theme")),
            ("themeId", json!("butter")),
            ("hour24Clock", json!("yes")),
        ] {
            assert_eq!(key_of(theirs, wrong), None, "{theirs}");
        }
    }

    #[test]
    fn a_fixed_theme_has_the_mode_of_its_brightness() {
        let mode = |values: Value, at: Value| {
            let shared = Shared::from_content(&json!({ "values": values, "at": at }));
            Some((
                shared.values.get("theme_mode")?.clone(),
                shared.at["theme_mode"],
            ))
        };
        let light = json!({ "useSystemTheme": false, "themeId": "silver-theme" });
        assert_eq!(
            mode(light.clone(), json!({ "useSystemTheme": 5, "themeId": 9 })),
            Some((json!("light"), 9))
        );
        assert_eq!(
            mode(light, json!({ "useSystemTheme": 5 })),
            Some((json!("dark"), 5))
        );
        assert_eq!(
            mode(
                json!({ "useSystemTheme": true, "themeId": "silver-theme" }),
                json!({ "useSystemTheme": 5, "themeId": 9 })
            ),
            Some((json!("system"), 5))
        );
        assert_eq!(
            mode(
                json!({ "themeId": "silver-theme" }),
                json!({ "themeId": 9 })
            ),
            None
        );
    }

    #[test]
    fn the_newer_change_wins_whichever_client_made_it() {
        let both = |old: u64, new: u64| {
            json!({
                "values": { "hour24Clock": true, "hour24_clock": false },
                "at": { "hour24Clock": old, "hour24_clock": new },
            })
        };
        let hour24 = |content: &Value| Shared::from_content(content).values["hour24_clock"].clone();
        assert_eq!(hour24(&both(7, 6)), json!(true));
        assert_eq!(hour24(&both(6, 7)), json!(false));
        // Ours, so that a device that reads it again changes nothing.
        assert_eq!(hour24(&both(7, 7)), json!(false));
    }

    #[test]
    fn a_change_here_leaves_what_the_previous_client_stored() {
        let stored = content(json!({ "hour24Clock": true, "twitterEmoji": true }), 7);
        let local = Values::from_iter([("hour24_clock".to_owned(), json!(false))]);
        // Taken over first; nothing is written for that.
        let first = merge(&local, &Stamps::new(), &stored);
        assert_eq!(first.apply["hour24_clock"], json!(true));
        assert_eq!((first.at["hour24_clock"], first.write), (7, None));
        // Then switched off here.
        let write = merge(
            &local,
            &Stamps::from([("hour24_clock".to_owned(), 8)]),
            &stored,
        )
        .write
        .unwrap();
        assert_eq!(write["values"]["hour24Clock"], json!(true));
        assert_eq!(write["values"]["twitterEmoji"], json!(true));
        assert_eq!(write["values"]["hour24_clock"], json!(false));
        assert_eq!(
            Shared::from_content(&write).values["hour24_clock"],
            json!(false)
        );
    }
}
