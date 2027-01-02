//! "Blur Behind Window": the desktop behind Diddy, blurred by the system, in place of the plain
//! colour or the backdrop of the theme. Where the system does not blur, the window stays opaque.

use diddy_core::settings::Settings;
use gpui::{Hsla, black, rgb, white};

use crate::background_model::AppBackground;
use crate::profile_model::{MIN_CONTRAST, contrast_ratio};
use crate::theme::Theme;
use crate::theme_colors::{USERS_DARK, USERS_LIGHT};

/// What secondary text, links and names keep at least: WCAG's contrast for large text and signs.
const MIN_CONTRAST_BESIDE: f32 = 3.;
/// The steps of the "Panel Opacity" slider, in percent.
pub const STEP: u8 = 5;

/// Whether the system blurs what is behind a window. On Linux the compositor says so, and may
/// change its mind: the window then reports a changed appearance. A phone and a browser have
/// nothing behind the window.
pub fn offered() -> bool {
    #[cfg(target_os = "linux")]
    {
        gpui_platform_linux::blurs_behind_windows()
    }
    #[cfg(not(target_os = "linux"))]
    {
        cfg!(any(target_os = "macos", target_os = "windows"))
    }
}

/// Whether the settings ask for it. A gradient, picture or video lies in front of the desktop.
pub fn wanted(settings: &Settings) -> bool {
    settings.blur_behind_window && !AppBackground::from_settings(settings).is_shown()
}

/// The least opacity of the panels, in percent, with which the texts of `theme` can be read
/// whatever is behind the window, a white page or a black one. 100 for a theme whose texts only
/// just stand out by themselves.
pub fn least_opacity(theme: &Theme) -> u8 {
    let panels = [theme.window_bg, theme.background, theme.sidebar].map(|panel| panel.alpha(1.));
    let names = if theme.dark { USERS_DARK } else { USERS_LIGHT };
    let beside: Vec<Hsla> = names
        .into_iter()
        .map(|name| Hsla::from(rgb(name)))
        .chain([theme.muted_foreground, theme.link])
        .collect();
    let readable = |percent: u8| {
        panels.iter().all(|panel| {
            [black(), white()].into_iter().all(|desktop| {
                let ground = desktop.blend(panel.opacity(f32::from(percent) / 100.));
                let contrast = |text: Hsla| contrast_ratio(ground.blend(text), ground);
                contrast(theme.foreground) >= MIN_CONTRAST
                    && beside
                        .iter()
                        .all(|text| contrast(*text) >= MIN_CONTRAST_BESIDE)
            })
        })
    };
    // From the top: a grey text stands out from both ends, but not from what is between them.
    (1..=100 / STEP)
        .rev()
        .map(|step| step * STEP)
        .take_while(|percent| readable(*percent))
        .last()
        .unwrap_or(100)
}

/// The alphas of the window's colour and of a panel on it that together are `percent` opaque. The
/// space rail has nothing but the window's colour behind it, so that gets the larger share.
pub fn alphas(percent: u8) -> (f32, f32) {
    let third = (1. - f32::from(percent.min(100)) / 100.).cbrt();
    (1. - third * third, 1. - third)
}

/// The line under the switch. `least` is the [`least_opacity`] of the theme.
pub fn note(settings: &Settings, least: u8) -> &'static str {
    if AppBackground::from_settings(settings).is_shown() {
        diddy_i18n::t!("Your gradient, picture or video covers the desktop.")
    } else if least >= 100 {
        diddy_i18n::t!("The text of this theme is only readable on an opaque window.")
    } else {
        diddy_i18n::t!("Shows the desktop behind the window, blurred.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_data::THEMES;
    use gpui::WindowAppearance;

    #[test]
    fn a_background_of_the_user_covers_the_desktop() {
        let mut settings = Settings::default();
        assert!(!wanted(&settings));
        settings.blur_behind_window = true;
        assert!(wanted(&settings));
        settings.gradient_background = true;
        assert!(!wanted(&settings));
        settings.gradient_background = false;
        settings.background_file = Some("/a/wall.png".into());
        assert!(!wanted(&settings));
        // A file that cannot be shown covers nothing.
        settings.background_file = Some("/a/notes.txt".into());
        assert!(wanted(&settings));
    }

    #[test]
    fn the_two_layers_have_the_opacity_together() {
        for percent in (0..=100).step_by(5) {
            let (window, panel) = alphas(percent);
            let both = 1. - (1. - window) * (1. - panel);
            assert!((both - f32::from(percent) / 100.).abs() < 1e-4, "{percent}");
            assert!(window >= panel);
        }
        assert_eq!(alphas(100), (1., 1.));
        assert_eq!(alphas(255), (1., 1.));
    }

    #[test]
    fn every_built_in_theme_can_be_seen_through() {
        for def in &THEMES {
            let least = least_opacity(&Theme::from_def(def, None));
            assert!((60..=90).contains(&least), "{}: {least}", def.id);
        }
    }

    #[test]
    fn text_is_readable_over_any_desktop() {
        for def in &THEMES {
            // As see-through as the slider goes.
            let theme = Theme::from_def(def, None).over_desktop(0);
            for desktop in [black(), white()] {
                let rail = desktop.blend(theme.window_bg);
                let card = rail.blend(theme.card);
                let list = card.blend(theme.side_panel);
                let contrast =
                    |text: Hsla, ground: Hsla| contrast_ratio(ground.blend(text), ground);
                // Signs, no text.
                assert!(contrast(theme.foreground, rail) >= 3., "{} rail", def.id);
                for ground in [card, list] {
                    let text = contrast(theme.foreground, ground);
                    let muted = contrast(theme.muted_foreground, ground);
                    assert!(text >= MIN_CONTRAST, "{}: {text}", def.id);
                    assert!(muted >= MIN_CONTRAST_BESIDE, "{}: {muted}", def.id);
                }
            }
        }
    }

    #[test]
    fn a_theme_with_faint_text_stays_opaque() {
        // Grey on black and on white can be read, on the greys between them it cannot.
        let settings = Settings {
            theme_mode: diddy_core::settings::ThemeMode::Dark,
            theme: "custom".into(),
            custom_background: "#777777".into(),
            ..Settings::default()
        };
        let theme = Theme::resolve(&settings, WindowAppearance::Dark);
        assert_eq!(least_opacity(&theme), 100);
        assert!(!theme.over_desktop(30).sees_through());
    }

    #[test]
    fn the_note_says_why_nothing_shows() {
        let mut settings = Settings::default();
        assert!(note(&settings, 75).contains("blurred"));
        assert!(note(&settings, 100).contains("opaque"));
        settings.gradient_background = true;
        assert!(note(&settings, 75).contains("covers"));
    }
}
