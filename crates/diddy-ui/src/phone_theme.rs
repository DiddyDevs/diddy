//! The colours of a phone. The two standard themes take those the first Diddy for iPhone had
//! (`DiddyTheme` in `ios/Diddy/UI/DiddyTheme.swift` of the previous client): the messages lie
//! deepest, the lists one step above them, cells and sheets one more. A theme the user picked
//! (Diddy, Butter, …) keeps its own colours in the same roles.

use diddy_core::settings::{THEME_DARK, THEME_LIGHT};
use gpui::{Hsla, rgb};

use crate::theme::Theme;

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
    let pick = |light: u32, on_dark: u32| hex(if dark { on_dark } else { light });
    // The names in the comments are those of `DiddyTheme`.
    let chat = pick(0xffffff, 0x000000);
    let sidebar = pick(0xf2f2f2, 0x111111);
    let elevated = pick(0xf2f2f2, 0x1a1a1a);
    let input = pick(0xe5e5e5, 0x1f1f1f);
    let text = pick(0x000000, 0xf5f5f5);
    let muted = pick(0x616161, 0xb0b0b0);
    let green = pick(0x00844c, 0x23a55a);
    let red = pick(0xc40e0e, 0xf23f43);
    // An accent the user chose stays.
    let standard = if dark {
        Theme::dark(None)
    } else {
        Theme::light(None)
    };
    let tint = if theme.primary == standard.primary {
        pick(0x1858d5, 0x346bf1)
    } else {
        theme.primary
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
        primary_foreground: hex(0xffffff),
        primary_container: tint.opacity(0.18),
        primary_on_container: tint,
        input_background: input,
        input_border: gpui::transparent_black(),
        ring: tint,
        selection: tint.opacity(0.34),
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
    fn the_standard_themes_take_the_colours_of_the_first_app() {
        let dark = on_phone(Theme::dark(None));
        assert_eq!(dark.background, hex(0x000000));
        assert_eq!(dark.window, hex(0x111111));
        assert_eq!(dark.primary, hex(0x346bf1));
        let light = on_phone(Theme::light(None));
        assert_eq!(light.window, hex(0xf2f2f2));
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
