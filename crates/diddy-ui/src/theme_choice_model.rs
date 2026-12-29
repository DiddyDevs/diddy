//! Which theme is used when, for Settings → Appearance → Theme.
//!
//! With "Match System Appearance" off one theme is used. With it on there are two choices, one
//! per appearance of the system: [`Slot::Light`] and [`Slot::Dark`]. Only the slot of the
//! system's current appearance is on screen; the other one is saved for when the system
//! switches. Everything here is pure; the page and [`crate::theme`] only call it.

use diddy_core::settings::{Settings, THEME_CUSTOM, ThemeMode};

use crate::custom_theme_model::theme_def;
use crate::theme_data::ThemeDef;

/// A choice of "Match System Appearance": the theme of one appearance of the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Light,
    Dark,
}

impl Slot {
    pub const ALL: [Self; 2] = [Self::Light, Self::Dark];

    /// The slot that is on screen while the system is in dark mode (or not).
    pub fn of_system(system_dark: bool) -> Self {
        if system_dark { Self::Dark } else { Self::Light }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Light => diddy_i18n::t!("Light Appearance"),
            Self::Dark => diddy_i18n::t!("Dark Appearance"),
        }
    }

    /// "light" or "dark", for sentences.
    fn word(self) -> &'static str {
        match self {
            Self::Light => diddy_i18n::t!("light"),
            Self::Dark => diddy_i18n::t!("dark"),
        }
    }

    /// The id of the theme chosen for this slot.
    pub fn theme_id(self, settings: &Settings) -> &str {
        match self {
            Self::Light => &settings.light_theme,
            Self::Dark => &settings.dark_theme,
        }
    }

    /// Whether `def` can be picked for this slot. Themes sort by their brightness; Custom fits
    /// both, because its colours are the user's and its brightness changes with them.
    pub fn offers(self, def: &ThemeDef) -> bool {
        def.id == THEME_CUSTOM || def.dark == (self == Self::Dark)
    }
}

/// A short first-run selection. The current theme always has a check mark, even for
/// returning accounts with a custom theme. Preserve automatic light/dark switching.
pub fn welcome_choices(settings: &Settings, system_dark: bool) -> (Option<Slot>, Vec<ThemeDef>) {
    let slot = (settings.theme_mode == ThemeMode::System).then(|| Slot::of_system(system_dark));
    let active = active_theme_id(settings, system_dark);
    let mut choices: Vec<_> = ["diddy", "light", "butter", "silver", "daaark", "easter"]
        .map(|id| theme_def(settings, id))
        .into_iter()
        .filter(|def| slot.is_none_or(|slot| slot.offers(def)))
        .collect();
    if !choices.iter().any(|def| def.id == active) {
        choices.pop();
        choices.push(theme_def(settings, active));
    }
    (slot, choices)
}

/// What a theme card of a slot shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileState {
    /// Not chosen.
    Plain,
    /// Chosen for a slot that is not on screen right now.
    Saved,
    /// Chosen for the slot that is on screen: the window uses this theme.
    InUse,
}

pub fn tile_state(settings: &Settings, slot: Slot, id: &str, system_dark: bool) -> TileState {
    if slot.theme_id(settings) != id {
        TileState::Plain
    } else if slot == Slot::of_system(system_dark) {
        TileState::InUse
    } else {
        TileState::Saved
    }
}

/// Whether the slot of the section is the one on screen.
pub fn in_use(slot: Slot, system_dark: bool) -> bool {
    slot == Slot::of_system(system_dark)
}

/// The line under a section's title. It names the chosen theme, so that a choice for the slot
/// that is not on screen (which changes nothing visible) is still confirmed.
pub fn slot_description(slot: Slot, system_dark: bool, chosen_name: &str) -> String {
    if in_use(slot, system_dark) {
        diddy_i18n::t!(
            "{{name}} is in use, because your system is in {{mode}} mode.",
            name = chosen_name,
            mode = slot.word()
        )
    } else {
        diddy_i18n::t!(
            "{{name}} is saved for when your system switches to {{mode}} mode.",
            name = chosen_name,
            mode = slot.word()
        )
    }
}

/// Chooses the theme of a slot. The window changes only if that slot is on screen.
pub fn choose_for_slot(settings: &mut Settings, slot: Slot, id: &str) {
    match slot {
        Slot::Light => settings.light_theme = id.into(),
        Slot::Dark => settings.dark_theme = id.into(),
    }
}

/// Uses the theme `id` from now on without following the system, also in the mode older
/// versions read.
pub fn choose_fixed(settings: &mut Settings, id: &str) {
    settings.theme = id.into();
    settings.theme_mode = if theme_def(settings, id).dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
}

/// Switches "Match System Appearance" on. The theme on screen becomes the choice of its
/// brightness, so a theme picked while the switch was off is not lost and nothing on screen
/// changes unless the system is in the other mode.
pub fn follow_system(settings: &mut Settings) {
    let slot = if theme_def(settings, &settings.theme).dark {
        Slot::Dark
    } else {
        Slot::Light
    };
    let id = settings.theme.clone();
    choose_for_slot(settings, slot, &id);
    settings.theme_mode = ThemeMode::System;
}

/// Switches "Match System Appearance" off and keeps the theme that is on screen.
pub fn stop_following_system(settings: &mut Settings, system_dark: bool) {
    let id = Slot::of_system(system_dark).theme_id(settings).to_owned();
    choose_fixed(settings, &id);
}

/// The id of the theme on screen.
pub fn active_theme_id(settings: &Settings, system_dark: bool) -> &str {
    match settings.theme_mode {
        ThemeMode::System => Slot::of_system(system_dark).theme_id(settings),
        ThemeMode::Light | ThemeMode::Dark => &settings.theme,
    }
}

/// Whether the Custom theme is used or saved, so that its colours are worth editing: the
/// fixed theme, or the choice of either slot while the system is followed.
pub fn uses_custom(settings: &Settings) -> bool {
    match settings.theme_mode {
        ThemeMode::System => Slot::ALL
            .iter()
            .any(|slot| slot.theme_id(settings) == THEME_CUSTOM),
        ThemeMode::Light | ThemeMode::Dark => settings.theme == THEME_CUSTOM,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_theme_model::all_themes;

    fn following(light: &str, dark: &str) -> Settings {
        Settings {
            theme_mode: ThemeMode::System,
            light_theme: light.into(),
            dark_theme: dark.into(),
            ..Settings::default()
        }
    }

    #[test]
    fn welcome_keeps_the_current_theme_and_only_edits_the_visible_slot() {
        let mut settings = following("valentine", "green");
        for dark in [false, true] {
            let (slot, offered) = welcome_choices(&settings, dark);
            assert_eq!(slot, Some(Slot::of_system(dark)));
            assert_eq!(offered.len(), 3);
            assert!(offered.iter().all(|def| def.dark == dark));
            assert!(
                offered
                    .iter()
                    .any(|def| def.id == active_theme_id(&settings, dark))
            );
        }
        choose_fixed(&mut settings, THEME_CUSTOM);
        let (slot, offered) = welcome_choices(&settings, false);
        assert_eq!(slot, None);
        assert_eq!(offered.len(), 6);
        assert!(offered.iter().any(|def| def.id == THEME_CUSTOM));
        assert!(offered.iter().any(|def| def.dark));
        assert!(offered.iter().any(|def| !def.dark));
    }

    #[test]
    fn the_slot_of_the_system_is_on_screen() {
        let settings = following("silver", "butter");
        assert_eq!(active_theme_id(&settings, true), "butter");
        assert_eq!(active_theme_id(&settings, false), "silver");
        assert!(in_use(Slot::Dark, true) && !in_use(Slot::Light, true));
        assert!(in_use(Slot::Light, false) && !in_use(Slot::Dark, false));
        // A fixed theme ignores the system.
        let fixed = Settings {
            theme_mode: ThemeMode::Dark,
            theme: "diddy".into(),
            ..following("silver", "butter")
        };
        assert_eq!(active_theme_id(&fixed, false), "diddy");
    }

    #[test]
    fn the_cards_show_what_is_in_use_and_what_is_saved() {
        let settings = following("easter", "diddy");
        for (slot, id, system_dark, state) in [
            (Slot::Light, "easter", false, TileState::InUse),
            (Slot::Light, "easter", true, TileState::Saved),
            (Slot::Dark, "diddy", true, TileState::InUse),
            (Slot::Dark, "diddy", false, TileState::Saved),
            (Slot::Light, "light", false, TileState::Plain),
            (Slot::Dark, "dark", true, TileState::Plain),
            // A card is chosen only in its own slot.
            (Slot::Dark, "easter", true, TileState::Plain),
        ] {
            assert_eq!(
                tile_state(&settings, slot, id, system_dark),
                state,
                "{slot:?} {id} dark={system_dark}"
            );
        }
    }

    #[test]
    fn exactly_one_card_is_in_use_at_a_time() {
        let settings = following("valentine", "halloween");
        let themes = all_themes(&settings);
        for system_dark in [false, true] {
            let in_use = Slot::ALL
                .iter()
                .flat_map(|slot| {
                    themes
                        .iter()
                        .filter(|def| slot.offers(def))
                        .map(move |def| (*slot, def.id))
                })
                .filter(|(slot, id)| {
                    tile_state(&settings, *slot, id, system_dark) == TileState::InUse
                })
                .count();
            assert_eq!(in_use, 1, "dark={system_dark}");
        }
    }

    #[test]
    fn the_slots_sort_the_themes_by_brightness_and_both_offer_custom() {
        let settings = Settings::default();
        let themes = all_themes(&settings);
        let names = |slot: Slot| -> Vec<&str> {
            themes
                .iter()
                .filter(|def| slot.offers(def))
                .map(|def| def.id)
                .collect()
        };
        assert_eq!(
            names(Slot::Light),
            ["light", "silver", "valentine", "easter", "custom"]
        );
        let dark = names(Slot::Dark);
        assert_eq!(dark.first(), Some(&"diddy"));
        assert_eq!(dark.last(), Some(&"custom"));
        assert!(dark.contains(&"dark") && !dark.contains(&"light"));
        // Every theme is in a slot, so the two grids together are the grid of the fixed mode.
        for def in &themes {
            assert!(Slot::ALL.iter().any(|slot| slot.offers(def)), "{}", def.id);
        }
    }

    #[test]
    fn a_custom_theme_keeps_its_slot_whatever_its_brightness() {
        let mut settings = following("custom", "custom");
        for background in ["#101820", "#f4f4f0"] {
            settings.custom_background = background.into();
            let custom = theme_def(&settings, "custom");
            for slot in Slot::ALL {
                assert!(slot.offers(&custom), "{background}");
                assert_eq!(
                    tile_state(&settings, slot, "custom", slot == Slot::Dark),
                    TileState::InUse
                );
            }
        }
    }

    #[test]
    fn the_custom_colours_are_editable_while_either_slot_uses_them() {
        assert!(!uses_custom(&following("light", "dark")));
        assert!(uses_custom(&following("custom", "dark")));
        assert!(uses_custom(&following("light", "custom")));
        let fixed = Settings {
            theme_mode: ThemeMode::Dark,
            theme: "custom".into(),
            ..following("light", "dark")
        };
        assert!(uses_custom(&fixed));
        // The slots are not asked while a fixed theme is on.
        let fixed = Settings {
            theme_mode: ThemeMode::Dark,
            theme: "dark".into(),
            ..following("custom", "custom")
        };
        assert!(!uses_custom(&fixed));
    }

    #[test]
    fn a_choice_for_the_slot_that_is_not_on_screen_is_confirmed_in_words() {
        let mut settings = following("light", "diddy");
        choose_for_slot(&mut settings, Slot::Dark, "butter");
        assert_eq!(settings.dark_theme, "butter");
        assert_eq!(settings.light_theme, "light");
        assert_eq!(
            slot_description(Slot::Dark, false, "Butter"),
            "Butter is saved for when your system switches to dark mode."
        );
        assert_eq!(
            slot_description(Slot::Light, false, "Light"),
            "Light is in use, because your system is in light mode."
        );
        assert_eq!(
            slot_description(Slot::Light, true, "Light"),
            "Light is saved for when your system switches to light mode."
        );
    }

    #[test]
    fn turning_the_switch_on_keeps_the_theme_on_screen_and_the_other_choice() {
        let mut settings = Settings {
            theme_mode: ThemeMode::Dark,
            theme: "butter".into(),
            light_theme: "silver".into(),
            dark_theme: "diddy".into(),
            ..Settings::default()
        };
        follow_system(&mut settings);
        assert_eq!(settings.theme_mode, ThemeMode::System);
        assert_eq!(settings.dark_theme, "butter");
        assert_eq!(settings.light_theme, "silver");
        // A light theme goes to the light slot.
        let mut settings = Settings {
            theme_mode: ThemeMode::Light,
            theme: "valentine".into(),
            ..Settings::default()
        };
        follow_system(&mut settings);
        assert_eq!(settings.light_theme, "valentine");
        assert_eq!(settings.dark_theme, Settings::default().dark_theme);
    }

    #[test]
    fn turning_the_switch_off_keeps_the_theme_on_screen() {
        for (system_dark, theme, mode) in [
            (true, "butter", ThemeMode::Dark),
            (false, "silver", ThemeMode::Light),
        ] {
            let mut settings = following("silver", "butter");
            stop_following_system(&mut settings, system_dark);
            assert_eq!(settings.theme, theme);
            assert_eq!(settings.theme_mode, mode);
            assert_eq!(active_theme_id(&settings, !system_dark), theme);
            // The choices of both slots survive, for the next time the switch is on.
            assert_eq!(settings.light_theme, "silver");
            assert_eq!(settings.dark_theme, "butter");
        }
    }

    #[test]
    fn the_switch_round_trips_without_losing_a_choice() {
        let mut settings = following("easter", "diddy");
        stop_following_system(&mut settings, false);
        choose_fixed(&mut settings, "red-black");
        follow_system(&mut settings);
        assert_eq!(settings.light_theme, "easter");
        assert_eq!(settings.dark_theme, "red-black");
        assert_eq!(settings.theme_mode, ThemeMode::System);
    }

    #[test]
    fn a_fixed_custom_theme_takes_its_brightness_from_its_colours() {
        let mut settings = Settings {
            custom_background: "#f4f4f0".into(),
            ..Settings::default()
        };
        choose_fixed(&mut settings, "custom");
        assert_eq!(settings.theme_mode, ThemeMode::Light);
        settings.custom_background = "#101820".into();
        choose_fixed(&mut settings, "custom");
        assert_eq!(settings.theme_mode, ThemeMode::Dark);
    }
}
