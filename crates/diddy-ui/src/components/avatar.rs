use crate::theme::img;
use diddy_core::Presence;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ElementId, FontWeight, Hsla, ImageSource, IntoElement, ParentElement, Pixels,
    RenderOnce, SharedString, Styled, Window, div, px, rgb, svg,
};

use crate::assets;
use crate::avatar_motion_model::{AvatarPlace, animates, is_speaking};
use crate::state::AppState;
use crate::theme::ActiveTheme;
use crate::views::positioned_image::positioned_image;

/// The fixed colour of a presence, the same in every theme so a status reads
/// the same everywhere (previous client's `PRESENCE_STATE_HEX`).
pub fn presence_color(presence: Presence) -> Hsla {
    rgb(match presence {
        Presence::Online => 0x23a55a,
        Presence::Idle => 0xf0b232,
        Presence::DoNotDisturb => 0xf23f43,
        Presence::Invisible => 0x80848e,
    })
    .into()
}

/// The shape that tells a presence apart without its colour: a filled circle
/// for online, a crescent for idle, a circle with a bar for do not disturb and
/// a ring for offline or invisible (previous client's `StatusIcon`).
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

/// Size of the presence shape on an avatar, the width of the ring around it
/// and how far the ring reaches past the avatar's bottom right corner: 12 px
/// with a 2 px ring 3 px out on the 36 px avatar of the user panel, as in the
/// previous client, smaller on small avatars. Large avatars (profile card)
/// get a fifth of their width so the dot does not swallow the picture, with
/// the ring sitting on the avatar's edge instead of past it.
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
    presence_ring: Option<Hsla>,
    place: Option<AvatarPlace>,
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
            presence_ring: None,
            place: None,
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

    /// Where this picture of a person sits, so a GIF or animated WebP moves
    /// there if the settings allow it. The seed is the owner's user ID.
    /// Without a place the picture stands still.
    pub fn place(mut self, place: AvatarPlace) -> Self {
        self.place = Some(place);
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
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let view = Some(window.current_view());
        let place = self.place;
        let animate = place.is_some_and(|place| {
            let settings = crate::settings::store(cx).read(cx).settings();
            let user_id = self.seed.as_ref().unwrap_or(&self.name);
            let speaking = settings.avatars_only_while_speaking
                && is_speaking(
                    AppState::global(cx).read(cx).calls.session.as_ref(),
                    user_id,
                );
            animates(
                place,
                &settings.animated_avatars,
                settings.avatars_only_while_speaking,
                speaking,
            )
        });
        let image = self.image.as_ref().and_then(|uri| {
            let size = u32::from(self.size);
            if animate {
                crate::images::animated_thumbnail(uri, size, view, cx)
            } else {
                crate::images::thumbnail(uri, size, view, cx)
            }
        });
        let image_missing = image.is_none();
        let radius = self.radius;
        let size = self.size;
        let rounding = picture_rounding(radius);
        // Decode on GPUI's asset task (the same one `img` uses), then let
        // `positioned_image` paint the frames at their own pace: an `img`
        // without an id keeps GPUI on the first frame.
        let frame = if animate {
            image
                .as_ref()
                .and_then(|image| image.clone().use_render_image(window, cx))
        } else {
            None
        };
        let theme = cx.theme();
        let ring = self.presence_ring.unwrap_or(theme.sidebar);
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
        let round = |el: gpui::Div| match radius {
            Some(radius) => el.rounded(radius),
            None => el.rounded_full(),
        };
        let picture: Option<AnyElement> = image.and_then(|image| {
            if animate {
                frame.map(|frame| {
                    let id = ElementId::Name(
                        format!(
                            "avatar-{}:{}:{}",
                            place.map_or("", |place| place.id()),
                            seed,
                            f32::from(size)
                        )
                        .into(),
                    );
                    positioned_image(id, ImageSource::Render(frame), None, rounding, cx)
                })
            } else {
                Some(match radius {
                    Some(radius) => img(image).size(size).rounded(radius).into_any_element(),
                    None => img(image).size(size).rounded_full().into_any_element(),
                })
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
    }
}

/// The corner radius for a painted picture: the avatar's own rounding, or
/// the whole box for a circle (the painter clamps it to half the side).
fn picture_rounding(radius: Option<Pixels>) -> Pixels {
    radius.unwrap_or(px(9999.))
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
        assert_eq!(initials("Rust Matrix"), "R");
        assert_eq!(initials("@alice:example.org"), "A");
        assert_eq!(initials("#diddy"), "D");
        assert_eq!(initials("élan vital"), "É");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("  "), "?");
    }
}
