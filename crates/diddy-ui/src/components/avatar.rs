use diddy_core::Presence;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, FontWeight, IntoElement, ParentElement, Pixels, RenderOnce, SharedString, Styled, Window,
    div, img, px,
};

use crate::theme::ActiveTheme;

/// The avatar image if there is one and it has loaded, otherwise initials on
/// a colour derived from the name.
#[derive(IntoElement)]
pub struct Avatar {
    name: SharedString,
    size: Pixels,
    presence: Option<Presence>,
    image: Option<SharedString>,
    seed: Option<SharedString>,
    tinted: bool,
    radius: Option<Pixels>,
    letters: usize,
    person: bool,
}

impl Avatar {
    pub fn new(name: impl Into<SharedString>) -> Self {
        Self {
            name: name.into(),
            size: px(28.),
            presence: None,
            image: None,
            seed: None,
            tinted: false,
            radius: None,
            letters: 0,
            person: false,
        }
    }

    /// The ID the colour is derived from (user or room ID). Defaults to the
    /// name; the previous client colours by ID.
    pub fn seed(mut self, seed: impl Into<SharedString>) -> Self {
        self.seed = Some(seed.into());
        self
    }

    /// Room and space style of the previous client: a soft tint of the colour
    /// with the letters in that colour, instead of a solid disc.
    pub fn tinted(mut self) -> Self {
        self.tinted = true;
        self
    }

    /// Rounded square instead of a circle.
    pub fn radius(mut self, radius: Pixels) -> Self {
        self.radius = Some(radius);
        self
    }

    /// Draw the person glyph instead of letters when there is no image, as
    /// the previous client does for senders and members.
    pub fn person(mut self) -> Self {
        self.person = true;
        self
    }

    /// Show this many leading characters (as written) instead of the usual initials.
    pub fn letters(mut self, count: usize) -> Self {
        self.letters = count;
        self
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// The `mxc://` URI of the avatar image.
    pub fn image(mut self, mxc_uri: Option<impl Into<SharedString>>) -> Self {
        self.image = mxc_uri.map(Into::into);
        self
    }

    pub fn presence(mut self, presence: Presence) -> Self {
        self.presence = Some(presence);
        self
    }
}

impl RenderOnce for Avatar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let image = self
            .image
            .as_ref()
            .and_then(|uri| crate::images::thumbnail(uri, u32::from(self.size), cx));
        let image_missing = image.is_none();
        let theme = cx.theme();
        let badge_color = self.presence.map(|presence| match presence {
            Presence::Online => theme.success,
            Presence::Idle => theme.warning,
            Presence::DoNotDisturb => theme.danger,
            Presence::Invisible => theme.muted_foreground,
        });
        let seed = self.seed.as_ref().unwrap_or(&self.name);
        let color = theme.user_color(seed);
        let (fill, text) = if self.tinted {
            (color.opacity(0.18), color)
        } else {
            (color, theme.background)
        };
        let label = if self.letters > 0 {
            self.name.chars().take(self.letters).collect::<String>()
        } else {
            initials(&self.name)
        };
        let round = |el: gpui::Div| match self.radius {
            Some(radius) => el.rounded(radius),
            None => el.rounded_full(),
        };
        div()
            .relative()
            .flex_none()
            .size(self.size)
            .when_some(image, |el, image| {
                el.child(match self.radius {
                    Some(radius) => img(image).size(self.size).rounded(radius),
                    None => img(image).size(self.size).rounded_full(),
                })
            })
            .when(image_missing, |el| {
                el.child(round(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(self.size)
                        .bg(fill)
                        .text_color(text)
                        .text_size(self.size * 0.42)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if self.person {
                            crate::components::icon(crate::icons::Icon::User, self.size * 0.55)
                                .filled(true)
                                .color(text)
                                .into_any_element()
                        } else {
                            label.into_any_element()
                        }),
                ))
            })
            .children(badge_color.map(|color| {
                div()
                    .absolute()
                    .bottom(px(0.))
                    .right(px(0.))
                    .size((self.size * 0.3).max(px(8.)))
                    .rounded_full()
                    .border_2()
                    .border_color(theme.sidebar)
                    .bg(color)
            }))
    }
}

/// The first character, upper-cased, as the previous client shows it. For
/// Matrix IDs only the local part counts.
fn initials(name: &str) -> String {
    let name = match name.strip_prefix(['@', '#', '!', '+']) {
        Some(id) => id.split(':').next().unwrap_or(id),
        None => name,
    };
    let first = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    first.to_uppercase().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_are_one_upper_case_letter_without_sigils() {
        assert_eq!(initials("Rust Matrix"), "R");
        assert_eq!(initials("@alice:example.org"), "A");
        assert_eq!(initials("#diddy"), "D");
        assert_eq!(initials("élan vital"), "É");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("  "), "?");
    }
}
