//! The colours of a phone: those the system's own apps have, in place of the two standard
//! themes. A theme the user picked (Diddy, Butter, …) keeps its own.

use diddy_core::settings::{THEME_DARK, THEME_LIGHT};
use gpui::{Hsla, rgb};

use crate::theme::Theme;

fn hex(color: u32) -> Hsla {
    rgb(color).into()
}

/// `theme` as a phone shows it.
pub fn on_phone(theme: Theme) -> Theme {
    if theme.monochrome || ![THEME_DARK, THEME_LIGHT].contains(&theme.id) {
        return Theme {
            cell: Some(theme.surface_variant),
            ..theme
        };
    }
    let dark = theme.dark;
    let pick = |light: u32, on_dark: u32| hex(if dark { on_dark } else { light });
    // The names in the comments are those of `UIColor`.
    let background = pick(0xffffff, 0x000000); // systemBackground
    let grouped = pick(0xf2f2f7, 0x000000); // systemGroupedBackground
    let cell = pick(0xffffff, 0x1c1c1e); // secondarySystemGroupedBackground
    let raised = pick(0xffffff, 0x2c2c2e); // tertiarySystemBackground
    let label = pick(0x000000, 0xffffff);
    let secondary_label = pick(0x3c3c43, 0xebebf5).opacity(0.6);
    let separator = pick(0x3c3c43, 0x545458).opacity(if dark { 0.6 } else { 0.29 });
    let fill = pick(0x787880, 0x787880).opacity(if dark { 0.32 } else { 0.16 });
    let fill_pressed = fill.opacity(fill.a * 1.5);
    let tint = pick(0x007aff, 0x0a84ff); // systemBlue
    let red = pick(0xff3b30, 0xff453a);
    let green = pick(0x34c759, 0x30d158);
    let white = hex(0xffffff);
    Theme {
        cell: Some(cell),
        window: grouped,
        window_bg: grouped,
        background,
        foreground: label,
        muted_foreground: secondary_label,
        border: separator,
        popover: raised,
        sidebar: background,
        card: background,
        side_panel: background,
        sidebar_foreground: label,
        sidebar_border: separator,
        list_hover: fill.opacity(fill.a * 0.5),
        list_active: fill,
        surface_variant: pick(0xf2f2f7, 0x1c1c1e),
        surface_variant_line: separator,
        surface_variant_on: label,
        secondary: fill,
        secondary_hover: fill,
        secondary_active: fill_pressed,
        secondary_line: gpui::transparent_black(),
        card_line: separator,
        link: tint,
        primary: tint,
        primary_hover: tint,
        primary_active: tint.opacity(0.7),
        primary_foreground: white,
        primary_container: tint.opacity(0.15),
        primary_on_container: tint,
        ghost_hover: fill.opacity(fill.a * 0.5),
        ghost_active: fill,
        input_background: fill,
        input_border: gpui::transparent_black(),
        ring: tint,
        selection: tint.opacity(0.3),
        danger: red,
        danger_foreground: white,
        success: green,
        critical_container: red.opacity(0.15),
        critical_on_container: red,
        success_container: green.opacity(0.15),
        success_on_container: green,
        material: background,
        rim: separator,
        menu: raised,
        ..theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_themes_take_the_colours_of_the_system() {
        let dark = on_phone(Theme::dark(None));
        assert_eq!(dark.background, hex(0x000000));
        assert_eq!(dark.primary, hex(0x0a84ff));
        let light = on_phone(Theme::light(None));
        assert_eq!(light.window, hex(0xf2f2f7));
        // Cells stand out from what they lie on in both.
        assert_ne!(Some(dark.window), dark.cell);
        assert_ne!(Some(light.window), light.cell);
    }

    #[test]
    fn a_theme_the_user_picked_keeps_its_colours() {
        let picked = Theme::from_def(crate::theme::def("butter"), None);
        let shown = on_phone(picked.clone());
        assert_eq!(shown.primary, picked.primary);
        assert_eq!(shown.background, picked.background);
        assert!(shown.cell.is_some());
    }
}
