use crate::theme::img;
use diddy_core::Presence;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, FontWeight, Hsla, ImageSource, IntoElement, ParentElement, Pixels, RenderOnce,
    SharedString, Styled, Window, div, px, rgb, svg,
};

use super::film_layer::FilmLayer;
use crate::assets;
use crate::avatar_motion_model::{AvatarPlace, animates, is_speaking, waits_for_voice};
use crate::state::{AppState, on_phone};
use crate::theme::ActiveTheme;
use crate::views::positioned_image::positioned_image;

pub fn presence_color(presence: Presence) -> Hsla {
    rgb(match presence {
        Presence::Online => 0x23a55a,
        Presence::Idle => 0xf0b232,
        Presence::DoNotDisturb => 0xf23f43,
        Presence::Invisible => 0x80848e,
    })
    .into()
}

pub fn presence_shape(presence: Presence) -> &'static str {
    match presence {
        Presence::Online => assets::STATUS_ONLINE,
        Presence::Idle => assets::STATUS_IDLE,
        Presence::DoNotDisturb => assets::STATUS_DND,
        Presence::Invisible => assets::STATUS_OFFLINE,
    }
}

/// The presence shape in its colour, `size` wide.
pub fn status_icon(presence: Presence, size: Pixels) -> impl IntoElement {
    svg()
        .path(presence_shape(presence))
        .size(size)
        .flex_none()
        .text_color(presence_color(presence))
}

fn badge_metrics(avatar: f32) -> (f32, f32, f32) {
    if avatar <= 36. {
        let shape = (avatar / 3.).round().max(8.);
        let outset = if avatar >= 32. { 3. } else { 2. };
        return (shape, 2., outset);
    }
    let shape = (avatar / 5.).round().max(12.);
    let ring = (shape / 6.).round().max(2.);
    let outset = if avatar >= 64. { 0. } else { 2. };
    (shape, ring, outset)
}

/// The avatar image if there is one and it has loaded, otherwise initials on
/// a colour derived from the name.
#[derive(Clone, IntoElement)]
pub struct Avatar {
    name: SharedString,
    size: Pixels,
    presence: Option<Presence>,
    image: Option<SharedString>,
    seed: Option<SharedString>,
    tinted: bool,
    radius: Option<Pixels>,
    letters: usize,
    presence_ring: Option<Hsla>,
    place: Option<AvatarPlace>,
    phone_place: Option<AvatarPlace>,
    layer: Option<FilmLayer>,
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
            presence_ring: None,
            place: None,
            phone_place: None,
            layer: None,
        }
    }

    pub fn seed(mut self, seed: impl Into<SharedString>) -> Self {
        self.seed = Some(seed.into());
        self
    }

    pub fn tinted(mut self) -> Self {
        self.tinted = true;
        self
    }

    /// Rounded square instead of a circle.
    pub fn radius(mut self, radius: Pixels) -> Self {
        self.radius = Some(radius);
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

    /// Where this picture of a person sits, so a GIF or animated WebP moves
    /// there if the settings allow it. The seed is the owner's user ID.
    /// Without a place the picture stands still.
    pub fn place(mut self, place: AvatarPlace) -> Self {
        self.place = Some(place);
        self
    }

    /// [`Self::place`] on a phone, where every picture of a person moves; on a
    /// computer this one stands still.
    pub fn place_on_phone(mut self, place: AvatarPlace) -> Self {
        self.phone_place = Some(place);
        self
    }

    /// Once it moves, `layer` draws it, so that the view with this avatar is not drawn for every
    /// frame. Only where nothing of that view lies over the avatar or fades it.
    pub fn in_layer(mut self, layer: Option<&FilmLayer>) -> Self {
        self.layer = layer.cloned();
        self
    }

    pub fn presence(mut self, presence: Presence) -> Self {
        self.presence = Some(presence);
        self
    }

    /// The colour of the ring around the presence shape: the surface the
    /// avatar sits on. Defaults to the room list's.
    pub fn presence_ring(mut self, color: Hsla) -> Self {
        self.presence_ring = Some(color);
        self
    }
}

impl RenderOnce for Avatar {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let view = Some(window.current_view());
        let place = self.place.or(self.phone_place.filter(|_| on_phone(cx)));
        let animate = place.is_some_and(|place| {
            let settings = crate::settings::store(cx).read(cx).settings();
            let user_id = self.seed.as_ref().unwrap_or(&self.name);
            let waits = waits_for_voice(place, settings.avatars_only_while_speaking);
            let speaking = waits
                && is_speaking(
                    AppState::global(cx).read(cx).calls.session.as_ref(),
                    user_id,
                );
            animates(place, &settings.animated_avatars, waits, speaking)
        });
        let size = self.size;
        if let Some(layer) = self.layer.take()
            && animate
            && layer.is_open()
            && (self.image.as_ref())
                .is_some_and(|uri| crate::images::is_film(uri, u32::from(size), cx))
        {
            return layer.place(self, size).into_any_element();
        }
        let image = self.image.as_ref().and_then(|uri| {
            let size = u32::from(self.size);
            if animate {
                crate::images::animated_thumbnail(uri, size, view, cx)
            } else {
                crate::images::thumbnail(uri, size, view, cx)
            }
        });
        let radius = self.radius;
        let rounding = picture_rounding(radius);
        // Until it is there the initials stay, instead of an empty circle.
        let image_missing = image.is_none();
        let theme = cx.theme();
        let ring = self.presence_ring.unwrap_or(theme.sidebar);
        let seed = self.seed.as_ref().unwrap_or(&self.name);
        let color = theme.user_color(seed);
        let (fill, text) = if self.tinted {
            (color.opacity(0.18), color)
        } else if theme.cell.is_some() {
            (
                crate::phone_theme::initials_disc(theme, seed),
                theme.foreground,
            )
        } else {
            (color, theme.background)
        };
        let label = if self.letters > 0 {
            self.name.chars().take(self.letters).collect::<String>()
        } else {
            initials(&self.name, f32::from(self.size) >= TWO_LETTERS_FROM)
        };
        let round = |el: gpui::Div| match radius {
            Some(radius) => el.rounded(radius),
            None => el.rounded_full(),
        };
        let picture: Option<AnyElement> = image.map(|image| {
            if animate {
                return positioned_image(image, None, rounding).into_any_element();
            }
            let source = ImageSource::Render(image);
            match radius {
                Some(radius) => img(source).size(size).rounded(radius).into_any_element(),
                None => img(source).size(size).rounded_full().into_any_element(),
            }
        });
        div()
            .relative()
            .flex_none()
            .size(size)
            .when_some(picture, |el, picture| el.child(picture))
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
                        .text_size(
                            self.size
                                * if label.chars().count() > 1 {
                                    0.38
                                } else {
                                    0.42
                                },
                        )
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                ))
            })
            .children(self.presence.map(|presence| {
                let (shape, ring_width, outset) = badge_metrics(f32::from(self.size));
                div()
                    .absolute()
                    .bottom(px(-outset))
                    .right(px(-outset))
                    .flex()
                    .p(px(ring_width))
                    .rounded_full()
                    .bg(ring)
                    .child(status_icon(presence, px(shape)))
            }))
            .into_any_element()
    }
}

/// The corner radius for a painted picture: the avatar's own rounding, or
/// the whole box for a circle (the painter clamps it to half the side).
fn picture_rounding(radius: Option<Pixels>) -> Pixels {
    radius.unwrap_or(px(9999.))
}

/// From this size on there is room for two initials.
const TWO_LETTERS_FROM: f32 = 32.;

/// The first letter of `name`, and that of its last word when there is room
/// for `two`: with many people of the same first name, "AL" and "AK" tell
/// them apart.
pub(crate) fn initials(name: &str, two: bool) -> String {
    let (name, is_id) = match name.strip_prefix(['@', '#', '!', '+']) {
        Some(id) => (id.split(':').next().unwrap_or(id), true),
        None => (name, false),
    };
    let first_of = |text: &str| text.chars().find(|c| c.is_alphanumeric());
    let mut words = name.split_whitespace().filter_map(first_of);
    let first = words.next().unwrap_or('?');
    let last = words.next_back().filter(|_| two && !is_id);
    first
        .to_uppercase()
        .chain(last.into_iter().flat_map(char::to_uppercase))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_badge_matches_the_user_panel_of_the_previous_client() {
        assert_eq!(badge_metrics(36.), (12., 2., 3.));
        assert_eq!(badge_metrics(24.), (8., 2., 2.));
        assert_eq!(badge_metrics(16.), (8., 2., 2.));
    }

    #[test]
    fn presence_badge_stays_small_on_large_avatars() {
        assert_eq!(badge_metrics(48.), (12., 2., 2.));
        assert_eq!(badge_metrics(80.), (16., 3., 0.));
        assert_eq!(badge_metrics(120.), (24., 4., 0.));
    }

    #[test]
    fn painted_pictures_keep_the_avatar_rounding() {
        assert_eq!(f32::from(picture_rounding(Some(px(8.)))), 8.);
        assert_eq!(f32::from(picture_rounding(None)), 9999.);
    }

    #[test]
    fn every_presence_has_its_own_shape_and_colour() {
        let all = [
            Presence::Online,
            Presence::Idle,
            Presence::DoNotDisturb,
            Presence::Invisible,
        ];
        for (ix, a) in all.iter().enumerate() {
            for b in &all[ix + 1..] {
                assert_ne!(presence_shape(*a), presence_shape(*b));
                assert_ne!(presence_color(*a), presence_color(*b));
            }
        }
        assert_eq!(presence_color(Presence::Online), Hsla::from(rgb(0x23a55a)));
    }

    #[test]
    fn initials_are_one_upper_case_letter_without_sigils() {
        let initials = |name| initials(name, false);
        assert_eq!(initials("Rust Matrix"), "R");
        assert_eq!(initials("@alice:example.org"), "A");
        assert_eq!(initials("#diddy"), "D");
        assert_eq!(initials("élan vital"), "É");
        assert_eq!(initials("🎂 party"), "P");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn large_avatars_have_the_first_and_the_last_initial() {
        let initials = |name| initials(name, true);
        assert_eq!(initials("Ava Laurent"), "AL");
        assert_eq!(initials("ruth b. abernathy"), "RA");
        assert_eq!(initials("tom"), "T");
        assert_eq!(initials("@alice:example.org"), "A");
        assert_eq!(initials("Kai 🎉"), "K");
        assert_eq!(initials(""), "?");
    }
}
