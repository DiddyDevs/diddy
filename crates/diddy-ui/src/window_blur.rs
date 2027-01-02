//! "Blur Behind Window": the desktop behind Diddy, blurred by the system, in place of the plain
//! colour or the backdrop of the theme. Where the system does not blur, the window stays opaque.

use diddy_core::settings::Settings;
use gpui::{Hsla, black, white};

use crate::background_model::AppBackground;
use crate::profile_model::{MIN_CONTRAST, contrast_ratio};
use crate::theme::Theme;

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
    #[cfg(target_os = "windows")]
    {
        // Read from the registry, and asked in every frame of the settings.
        static BLURS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            windows_blurs(sysinfo::System::kernel_version().ok().as_deref())
        });
        *BLURS
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        cfg!(target_os = "macos")
    }
}

/// Whether GPUI blurs on the Windows with this build number: from Windows 10 1809 on. Before, it
/// leaves the window see-through without a blur.
#[cfg(any(target_os = "windows", test))]
fn windows_blurs(build: Option<&str>) -> bool {
    build
        .and_then(|build| build.trim().parse::<u32>().ok())
        .is_none_or(|build| build >= 17763)
}

/// Whether the settings ask for it. A gradient, picture or video lies in front of the desktop.
pub fn wanted(settings: &Settings) -> bool {
    settings.blur_behind_window && !AppBackground::from_settings(settings).is_shown()
}

/// The least opacity of the panels, in percent, with which the texts of `theme` can be read
/// whatever is behind the window, a white page or a black one. 100 for a theme whose texts only
/// just stand out by themselves, or not even that: some names in Monochrome Mode.
pub fn least_opacity(theme: &Theme) -> u8 {
    let panels = [theme.window_bg, theme.background, theme.sidebar].map(|panel| panel.alpha(1.));
    let mut beside = theme.user_colors().to_vec();
    beside.extend([theme.muted_foreground, theme.link]);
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
    fn grey_names_need_more_than_coloured_ones() {
        let least = |id: &str| {
            let theme = Theme::from_def(crate::theme::def(id), None);
            (
                least_opacity(&theme),
                least_opacity(&theme.into_monochrome()),
            )
        };
        let (coloured, grey) = least("dark");
        assert!(coloured < grey && grey < 100, "{coloured} {grey}");
        // Some of its names are below the contrast on an opaque window already.
        assert_eq!(least("silver").1, 100);
    }

    #[test]
    fn windows_blurs_from_1809_on() {
        assert!(!windows_blurs(Some("17134")));
        assert!(windows_blurs(Some("17763")));
        assert!(windows_blurs(Some("26100")));
        // It did not say: hardly anybody has such an old one.
        assert!(windows_blurs(None));
    }

    #[test]
    fn text_is_readable_over_any_desktop() {
        let themes = THEMES.iter().flat_map(|def| {
            let theme = Theme::from_def(def, None);
            [theme.clone(), theme.into_monochrome()]
        });
        for theme in themes {
            // As see-through as the slider goes.
            let theme = theme.over_desktop(0);
            let name = format!("{}, monochrome: {}", theme.id, theme.monochrome);
            if !theme.sees_through() {
                assert!(theme.monochrome, "{name}");
                continue;
            }
            for desktop in [black(), white()] {
                let rail = desktop.blend(theme.window_bg);
                let card = rail.blend(theme.card);
                let list = card.blend(theme.side_panel);
                let contrast =
                    |text: Hsla, ground: Hsla| contrast_ratio(ground.blend(text), ground);
                // Signs, no text.
                assert!(contrast(theme.foreground, rail) >= 3., "{name}: rail");
                for ground in [card, list] {
                    let text = contrast(theme.foreground, ground);
                    let muted = contrast(theme.muted_foreground, ground);
                    assert!(text >= MIN_CONTRAST, "{name}: {text}");
                    assert!(muted >= MIN_CONTRAST_BESIDE, "{name}: {muted}");
                    for user in theme.user_colors() {
                        let user = contrast(user, ground);
                        assert!(user >= MIN_CONTRAST_BESIDE, "{name}: {user}");
                    }
                }
            }
            // Initials and notices lie on the rail, with nothing of the desktop under them.
            for user in theme.user_colors() {
                assert_eq!(theme.tint(user).a, 1.);
            }
            let notice = theme.solid(theme.window_bg);
            let muted = contrast_ratio(notice.blend(theme.muted_foreground), notice);
            assert!(muted >= MIN_CONTRAST, "{name}: {muted}");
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
