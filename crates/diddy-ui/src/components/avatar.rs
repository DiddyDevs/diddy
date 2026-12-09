use gpui::{
    App, FontWeight, IntoElement, ParentElement, Pixels, RenderOnce, SharedString, Styled, Window,
    div, hsla, px,
};

/// Initials on a color derived from the name, until we load real avatars.
#[derive(IntoElement)]
pub struct Avatar {
    name: SharedString,
    size: Pixels,
}

impl Avatar {
    pub fn new(name: impl Into<SharedString>) -> Self {
        Self {
            name: name.into(),
            size: px(28.),
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for Avatar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(self.size)
            .rounded_full()
            .bg(hsla(hue(&self.name), 0.55, 0.5, 1.))
            .text_color(gpui::white())
            .text_size(self.size * 0.42)
            .font_weight(FontWeight::SEMIBOLD)
            .child(initials(&self.name))
    }
}

/// Up to two letters: the first of the first two words. For Matrix IDs only the
/// local part counts.
fn initials(name: &str) -> String {
    let name = match name.strip_prefix(['@', '#', '!', '+']) {
        Some(id) => id.split(':').next().unwrap_or(id),
        None => name,
    };
    let mut words = name
        .split(|c: char| c.is_whitespace() || c == '_' || c == '-' || c == '.')
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()));
    let mut out: String = words.next().into_iter().chain(words.next()).collect();
    if out.is_empty() {
        out.push('?');
    }
    out.to_uppercase()
}

/// Stable across runs and platforms, unlike `std`'s hasher.
fn hue(name: &str) -> f32 {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    (hash % 360) as f32 / 360.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_skip_sigils_and_servers() {
        assert_eq!(initials("Rust Matrix"), "RM");
        assert_eq!(initials("@alice:example.org"), "A");
        assert_eq!(initials("@alice.smith:example.org"), "AS");
        assert_eq!(initials("#diddy"), "D");
        assert_eq!(initials("élan vital"), "ÉV");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn hue_is_stable_and_in_range() {
        assert_eq!(hue("diddy"), hue("diddy"));
        for name in ["", "a", "@bob:matrix.org"] {
            assert!((0. ..1.).contains(&hue(name)));
        }
    }
}
