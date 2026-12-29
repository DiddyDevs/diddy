//! The colours of a phone. The two standard themes have their own set
//! (`theme_colors::PHONE_DARK` and `PHONE_LIGHT`): the messages lie deepest, the lists one step
//! above them, cells and sheets one more. A theme the user picked
//! (Diddy, Butter, …) keeps its own colours in the same roles.

use diddy_core::settings::{THEME_DARK, THEME_LIGHT};
use gpui::{Hsla, rgb};

use crate::theme::Theme;
use crate::theme_colors;

fn hex(color: u32) -> Hsla {
    rgb(color).into()
}

/// How far cells stand out from the list they lie on, of the text's colour.
const CELL: f32 = 0.07;

/// `theme` as a phone shows it.
pub fn on_phone(theme: Theme) -> Theme {
    if theme.monochrome || ![THEME_DARK, THEME_LIGHT].contains(&theme.id) {
        return in_roles(theme);
    }
    let dark = theme.dark;
    let [
        chat,
        sidebar,
        elevated,
        input,
        text,
        muted,
        accent,
        green,
        red,
    ] = if dark {
        theme_colors::PHONE_DARK
    } else {
        theme_colors::PHONE_LIGHT
    }
    .map(hex);
    // An accent the user chose stays.
    let tint = if theme.has_accent {
        theme.primary
    } else {
        accent
    };
    let line = text.opacity(0.07);
    let fill = text.opacity(0.1);
    in_roles(Theme {
        window: sidebar,
        background: chat,
        foreground: text,
        muted_foreground: muted,
        border: line,
        card: chat,
        sidebar_foreground: text,
        sidebar_border: line,
        surface_variant: elevated,
        surface_variant_line: line,
        surface_variant_on: text,
        secondary: fill,
        secondary_hover: fill,
        secondary_active: text.opacity(0.16),
        secondary_line: gpui::transparent_black(),
        card_line: line,
        link: tint,
        primary: tint,
        primary_hover: tint,
        primary_active: tint.opacity(0.7),
        primary_foreground: if theme.has_accent {
            theme.primary_foreground
        } else {
            hex(0xffffff)
        },
        primary_container: if theme.has_accent {
            chat.blend(tint.opacity(if dark { 0.30 } else { 0.18 }))
        } else {
            tint.opacity(0.18)
        },
        primary_on_container: if theme.has_accent {
            theme.primary_on_container
        } else {
            tint
        },
        input_background: input,
        input_border: gpui::transparent_black(),
        ring: if theme.has_accent { theme.ring } else { tint },
        selection: if theme.has_accent {
            theme.selection
        } else {
            tint.opacity(0.34)
        },
        danger: red,
        danger_foreground: hex(0xffffff),
        success: green,
        critical_container: red.opacity(0.15),
        critical_on_container: red,
        success_container: green.opacity(0.15),
        success_on_container: green,
        ..theme
    })
}

/// Lists, cells, sheets and pressed rows of a theme, whatever its colours are.
fn in_roles(theme: Theme) -> Theme {
    let text = theme.foreground;
    let sidebar = theme.window;
    let cell = if theme.dark {
        sidebar.blend(text.opacity(CELL))
    } else {
        theme.background
    };
    Theme {
        cell: Some(cell),
        window_bg: sidebar,
        sidebar,
        side_panel: sidebar,
        popover: cell,
        menu: cell,
        material: theme.background,
        rim: text.opacity(0.08),
        list_hover: text.opacity(0.06),
        list_active: text.opacity(0.1),
        ghost_hover: text.opacity(0.06),
        ghost_active: text.opacity(0.1),
        ..theme
    }
}

/// Initials keep the owner's hue without competing with unread marks and real photos.
pub fn initials_disc(theme: &Theme, seed: &str) -> Hsla {
    let color = theme.user_color(seed);
    Hsla {
        s: color.s * 0.48,
        l: if theme.dark { 0.30 } else { 0.86 },
        ..color
    }
}

/// Times, hints and whatever else is only read when looked for.
pub fn faint(theme: &Theme) -> Hsla {
    theme.foreground.opacity(0.45)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_themes_have_the_colours_of_a_phone() {
        let dark = on_phone(Theme::dark(None));
        assert_eq!(dark.background, hex(0x000000));
        assert_eq!(dark.window, hex(theme_colors::PHONE_DARK[1]));
        assert_eq!(dark.primary, hex(theme_colors::PHONE_DARK[6]));
        let light = on_phone(Theme::light(None));
        assert_eq!(light.window, hex(theme_colors::PHONE_LIGHT[1]));
        // Cells stand out from what they lie on in both.
        assert_ne!(Some(dark.window), dark.cell);
        assert_ne!(Some(light.window), light.cell);
    }

    #[test]
    fn initials_keep_their_hue_and_stand_out_on_either_surface() {
        for theme in [on_phone(Theme::dark(None)), on_phone(Theme::light(None))] {
            let disc = initials_disc(&theme, "Ava");
            assert_eq!(disc.h, theme.user_color("Ava").h);
            assert!(disc.s < theme.user_color("Ava").s);
            assert!((disc.l - theme.foreground.l).abs() > 0.5);
        }
    }

    #[test]
    fn an_accent_the_user_chose_stays() {
        let pink = hex(0xff4fa3);
        assert_eq!(on_phone(Theme::dark(Some(pink))).primary, pink);
    }

    #[test]
    fn a_theme_the_user_picked_keeps_its_colours() {
        let picked = Theme::from_def(crate::theme::def("butter"), None);
        let shown = on_phone(picked.clone());
        assert_eq!(shown.primary, picked.primary);
        assert_eq!(shown.background, picked.background);
        assert_eq!(shown.window, picked.window);
        assert_ne!(shown.cell, Some(picked.window));
    }
}
