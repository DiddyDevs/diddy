//! The words of the nameplate, profile effect and profile frame pickers
//! (Settings → Profile → Avatar), and what each one says about the current
//! choice. Plain functions so the wording is tested; the cards are drawn in
//! `views/settings/profile/decor.rs`.

use diddy_core::profile_decor::{Decorations, Slot};

/// What a picker says about itself.
pub struct PickerCopy {
    pub title: &'static str,
    pub description: &'static str,
    /// Under the "Import" button: what may be imported.
    pub import_hint: &'static str,
    /// What the own import is called ("your own nameplate").
    pub own: &'static str,
}

pub fn picker_title_key(slot: Slot) -> &'static str {
    match slot {
        Slot::Nameplate => diddy_i18n::t_mark!("Nameplate"),
        Slot::Effect => diddy_i18n::t_mark!("Profile effect"),
        Slot::Frame => diddy_i18n::t_mark!("Profile frame"),
    }
}

pub fn picker_copy(slot: Slot) -> PickerCopy {
    match slot {
        Slot::Nameplate => PickerCopy {
            title: diddy_i18n::text(picker_title_key(slot)),
            description: diddy_i18n::t!(
                "The background other people see behind your name in member lists and direct messages."
            ),
            import_hint: diddy_i18n::t!(
                "Import a PNG, JPG, WebP or GIF picture, a short WebM or MP4 loop (max 15 s, muted), or a ZIP pack with one of them. Up to 8 MB."
            ),
            own: diddy_i18n::t!("your own nameplate"),
        },
        Slot::Effect => PickerCopy {
            title: diddy_i18n::text(picker_title_key(slot)),
            description: diddy_i18n::t!("An animated overlay on your profile card."),
            import_hint: diddy_i18n::t!(
                "Import a ZIP with konfiguration.json and its layers (up to 4), or one PNG, WebP or GIF laid over the whole card."
            ),
            own: diddy_i18n::t!("your own effect"),
        },
        Slot::Frame => PickerCopy {
            title: diddy_i18n::text(picker_title_key(slot)),
            description: diddy_i18n::t!("A decorative frame around your profile card."),
            import_hint: diddy_i18n::t!(
                "Import a ZIP with konfiguration.json and its layers (Ebenen/), a ZIP with a top and a bottom picture, or one PNG or WebP laid over the whole card. Up to 4 layers."
            ),
            own: diddy_i18n::t!("your own frame"),
        },
    }
}

/// The value beside the name of a decoration in the phone settings.
pub fn choice_value(decor: &Decorations, slot: Slot) -> &'static str {
    let Some(id) = decor.selected(slot) else {
        return diddy_i18n::t!("None");
    };
    slot.presets()
        .into_iter()
        .find_map(|(key, label)| (key == id).then_some(label))
        .unwrap_or_else(|| diddy_i18n::t!("Custom"))
}

/// The line that says what is chosen: the preset's name, "None", or that it
/// is an import.
pub fn choice_line(decor: &Decorations, slot: Slot) -> String {
    let copy = picker_copy(slot);
    match decor.selected(slot) {
        None => diddy_i18n::t!("No {{title}} chosen.", title = copy.title.to_lowercase()),
        Some("custom") => diddy_i18n::t!("Using {{own}}.", own = copy.own),
        Some(id) => match slot.presets().into_iter().find(|(key, _)| *key == id) {
            Some((_, label)) => diddy_i18n::t!("Using {{label}}.", label = label),
            None => diddy_i18n::t!("Using {{own}}.", own = copy.own),
        },
    }
}

/// Whether the picker can take the choice away: any choice, preset or import.
pub fn can_clear(decor: &Decorations, slot: Slot) -> bool {
    decor.selected(slot).is_some()
}

/// What typing into the nameplate's colour field does: an empty field
/// clears the colour (`Some(None)`), a colour sets it, anything else (half
/// typed) leaves it as it is (`None`).
pub fn plate_color_change(typed: &str) -> Option<Option<String>> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Some(None);
    }
    diddy_core::profile::safe_color(typed).map(Some)
}

pub const PLATE_COLOR_FALLBACK: &str = "#7aa2f7";

/// What to know about an import that worked: Diddy cannot play WebM, so its
/// owner is told what other people see instead. `decor` is the choice with
/// the import in it.
pub fn import_notice(webm: bool, decor: &Decorations) -> Option<&'static str> {
    let has_still = decor
        .nameplate()
        .is_some_and(|plate| plate.image_mxc.is_some());
    match (webm, has_still) {
        (false, _) => None,
        (true, true) => Some(diddy_i18n::t!(
            "Diddy cannot play WebM videos and shows the still picture instead; only the previous client plays it. Use an MP4 (H.264) to have it move everywhere."
        )),
        (true, false) => Some(diddy_i18n::t!(
            "Diddy cannot play WebM videos, so only the previous client shows this one. Use an MP4 (H.264), or import a picture and then the WebM to show the picture in Diddy."
        )),
    }
}

/// The error line for an import that failed.
pub fn import_failure(slot: Slot, reason: &str) -> String {
    diddy_i18n::t!(
        "Could not import {{own}}: {{reason}}",
        own = picker_copy(slot).own,
        reason = reason.trim_end_matches('.')
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_slot_has_words_and_its_own_import_hint() {
        for slot in Slot::ALL {
            let copy = picker_copy(slot);
            assert!(!copy.title.is_empty() && !copy.description.is_empty());
            assert!(copy.import_hint.starts_with("Import"));
        }
        assert_ne!(
            picker_copy(Slot::Effect).import_hint,
            picker_copy(Slot::Frame).import_hint
        );
    }

    #[test]
    fn the_choice_line_names_presets_and_imports() {
        let mut decor = Decorations::default();
        assert_eq!(
            choice_line(&decor, Slot::Effect),
            "No profile effect chosen."
        );
        assert!(!can_clear(&decor, Slot::Effect));
        assert_eq!(choice_value(&decor, Slot::Effect), "None");

        decor.select(Slot::Effect, Some("snow"));
        assert_eq!(choice_line(&decor, Slot::Effect), "Using Snow.");
        assert_eq!(choice_value(&decor, Slot::Effect), "Snow");
        decor.select(Slot::Frame, Some("gold"));
        assert_eq!(choice_line(&decor, Slot::Frame), "Using Gold.");
        assert!(can_clear(&decor, Slot::Frame));

        decor.set_uploaded(
            Slot::Nameplate,
            json!({"imageMxc": "mxc://example.org/plate"}),
        );
        assert_eq!(
            choice_line(&decor, Slot::Nameplate),
            "Using your own nameplate."
        );
        assert_eq!(choice_value(&decor, Slot::Nameplate), "Custom");
        decor.select(Slot::Nameplate, Some("nonsense"));
        assert_eq!(choice_value(&decor, Slot::Nameplate), "Custom");
        assert_eq!(
            choice_line(&decor, Slot::Nameplate),
            "Using your own nameplate."
        );
        decor.clear(Slot::Nameplate);
        assert!(!can_clear(&decor, Slot::Nameplate));
    }

    #[test]
    fn the_colour_field_sets_clears_or_waits() {
        assert_eq!(plate_color_change("  "), Some(None));
        assert_eq!(plate_color_change("#ABC"), Some(Some("#aabbcc".into())));
        assert_eq!(
            plate_color_change(" #7aa2f7 "),
            Some(Some("#7aa2f7".into()))
        );
        assert_eq!(plate_color_change("#7aa"), Some(Some("#77aaaa".into())));
        assert_eq!(plate_color_change("#7a"), None);
        assert_eq!(plate_color_change("blue"), None);
    }

    #[test]
    fn a_webm_import_says_what_diddy_shows_instead() {
        let mut decor = Decorations::default();
        decor.set_uploaded(Slot::Nameplate, json!({"videoMxc": "mxc://example.org/v"}));
        assert_eq!(import_notice(false, &decor), None);
        assert!(
            import_notice(true, &decor)
                .unwrap()
                .contains("only the previous client shows")
        );
        decor.set_uploaded(
            Slot::Nameplate,
            json!({"videoMxc": "mxc://example.org/v", "imageMxc": "mxc://example.org/a"}),
        );
        assert!(
            import_notice(true, &decor)
                .unwrap()
                .contains("shows the still picture")
        );
    }

    #[test]
    fn import_failures_say_what_failed_once() {
        assert_eq!(
            import_failure(Slot::Frame, "Too many entries in the ZIP."),
            "Could not import your own frame: Too many entries in the ZIP"
        );
    }
}
