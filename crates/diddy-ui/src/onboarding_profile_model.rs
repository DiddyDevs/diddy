//! The small profile editor of the guide's "Make it yours" step, like the
//! previous client's `MiniEditor` (`features/onboarding/DiddyOnboarding.tsx`):
//! a name font, a name colour and the status. Which choices there are, which
//! one is picked and what saving changes are plain functions; the view in
//! `views/onboarding.rs` only draws them.

use diddy_core::profile::{NameStyle, safe_color};
use diddy_core::{DiddyProfile, DiddyRoom};

/// The name fonts in the previous client's order and words (`NAME_FONTS`).
pub const NAME_FONTS: [(&str, &str); 8] = [
    ("default", "Default"),
    ("serif", "Serif"),
    ("mono", "Monospace"),
    ("rounded", "Rounded"),
    ("impact", "Impact"),
    ("script", "Script"),
    ("fantasy", "Fantasy"),
    ("marker", "Marker"),
];

/// The colours offered for the name. The previous client has a colour
/// picker that starts at `#7aa2ff`; any other colour can be typed in
/// Settings > Profile.
pub const NAME_COLORS: [&str; 8] = [
    "#7aa2ff", "#e5517c", "#f59e0b", "#22c55e", "#14b8a6", "#a855f7", "#ec4899", "#ef4444",
];

/// The editor needs a Diddy room to share the style through; without one the
/// step explains how to get one, as in the previous client.
pub fn shows_editor(found: &[DiddyRoom]) -> bool {
    found.iter().any(|room| room.joined)
}

/// The font that is picked: the stored one, `default` without one.
pub fn picked_font(profile: Option<&DiddyProfile>) -> &str {
    profile
        .and_then(|profile| profile.name_style.as_ref())
        .and_then(|style| style.font.as_deref())
        .filter(|font| NAME_FONTS.iter().any(|(id, _)| id == font))
        .unwrap_or("default")
}

/// The solid colour that is picked, in lower case; none for a gradient or no
/// colour at all.
pub fn picked_color(profile: Option<&DiddyProfile>) -> Option<String> {
    let style = profile?.name_style.as_ref()?;
    if style.gradient.is_some() {
        return None;
    }
    style.color.as_deref().map(str::to_ascii_lowercase)
}

/// What the editor changes about the name style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StyleEdit<'a> {
    Font(&'a str),
    Color(&'a str),
}

/// The stored profile with `edit` applied; `None` when it changes nothing or
/// the value is not one of the choices. The rest of the profile stays as it
/// is, and a colour replaces a gradient.
pub fn edited(stored: Option<&DiddyProfile>, edit: StyleEdit) -> Option<DiddyProfile> {
    let before = stored.cloned().unwrap_or_default();
    let mut profile = before.clone();
    match edit {
        StyleEdit::Font(font) => {
            if !NAME_FONTS.iter().any(|(id, _)| *id == font) {
                return None;
            }
            let style = profile.name_style.get_or_insert_with(NameStyle::default);
            style.font = (font != "default").then(|| font.to_owned());
            if *style == NameStyle::default() {
                profile.name_style = None;
            }
        }
        StyleEdit::Color(color) => {
            safe_color(color)?;
            profile.set_name_color(Some(color));
        }
    }
    (profile != before).then_some(profile)
}

/// The line under the editor after saving, in the previous client's words.
pub fn save_message(result: Result<(), &str>) -> String {
    match result {
        Ok(()) => "Saved.".to_owned(),
        Err(reason) => format!("Could not save: {}", reason.trim()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(joined: bool) -> DiddyRoom {
        DiddyRoom {
            room_id: "!r:x".into(),
            name: "Diddy Options".into(),
            space_id: "!s:x".into(),
            space_name: "Friends".into(),
            joined,
            via: Vec::new(),
        }
    }

    fn styled(font: Option<&str>, color: Option<&str>) -> DiddyProfile {
        DiddyProfile {
            name_style: Some(NameStyle {
                font: font.map(str::to_owned),
                color: color.map(str::to_owned),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn the_editor_needs_a_joined_diddy_room() {
        assert!(!shows_editor(&[]));
        assert!(!shows_editor(&[room(false)]));
        assert!(shows_editor(&[room(false), room(true)]));
    }

    #[test]
    fn the_picked_font_and_colour_come_from_the_profile() {
        assert_eq!(picked_font(None), "default");
        assert_eq!(picked_font(Some(&styled(Some("serif"), None))), "serif");
        assert_eq!(picked_font(Some(&styled(Some("comic"), None))), "default");
        assert_eq!(picked_color(None), None);
        assert_eq!(
            picked_color(Some(&styled(None, Some("#E5517C")))).as_deref(),
            Some("#e5517c")
        );
    }

    #[test]
    fn a_font_is_set_and_default_removes_it() {
        let serif = edited(None, StyleEdit::Font("serif")).expect("a change");
        assert_eq!(picked_font(Some(&serif)), "serif");
        let plain = edited(Some(&serif), StyleEdit::Font("default")).expect("a change");
        assert_eq!(plain.name_style, None);
        assert_eq!(edited(Some(&serif), StyleEdit::Font("serif")), None);
        assert_eq!(edited(None, StyleEdit::Font("default")), None);
        assert_eq!(edited(None, StyleEdit::Font("comic")), None);
    }

    #[test]
    fn a_colour_keeps_the_font_and_the_rest() {
        let mut stored = styled(Some("mono"), None);
        stored.bio = Some("hi".into());
        let red = edited(Some(&stored), StyleEdit::Color("#ef4444")).expect("a change");
        assert_eq!(picked_font(Some(&red)), "mono");
        assert_eq!(picked_color(Some(&red)).as_deref(), Some("#ef4444"));
        assert_eq!(red.bio.as_deref(), Some("hi"));
        assert_eq!(edited(Some(&red), StyleEdit::Color("#ef4444")), None);
        assert_eq!(edited(None, StyleEdit::Color("red")), None);
    }

    #[test]
    fn every_offered_colour_is_accepted() {
        for color in NAME_COLORS {
            assert!(safe_color(color).is_some(), "{color}");
        }
    }

    #[test]
    fn save_messages_follow_the_previous_client() {
        assert_eq!(save_message(Ok(())), "Saved.");
        assert_eq!(
            save_message(Err(" No connection ")),
            "Could not save: No connection"
        );
    }
}
