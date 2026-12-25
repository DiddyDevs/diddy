//! One tile of the stage: a person or a screen share.

use std::sync::Arc;

use diddy_core::{Drawn, FrameSlot, KeyProblem, UserRef};
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, CursorStyle, Div, FontWeight, Hsla,
    ImageSource, MouseButton, MouseDownEvent, ObjectFit, Pixels, RenderImage, SharedString, Size,
    Stateful, canvas, div, point, px, relative, rgb, rgba,
};

use super::CallView;
use super::layout::{TileLook, tile_look};
use crate::avatar_motion_model::AvatarPlace;
use crate::call_state;
use crate::call_volume_model::Sound;
use crate::components::{Avatar, Spinner, Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, img, radius};

pub(super) struct Tile {
    /// `p:` or `s:` with the call member's ID for a person or their screen,
    /// `local-preview` for our own screen, `calling` for whom we ring.
    pub key: String,
    pub share: bool,
    pub user_id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    /// Our own camera.
    pub own: bool,
    /// Their media has not connected yet.
    pub connecting: bool,
    pub speaking: bool,
    pub muted: bool,
    /// We turned our sound off.
    pub deafened: bool,
    /// We turned them down to nothing.
    pub silenced: bool,
    /// The person raised their hand (#87).
    pub hand_raised: bool,
    /// The emoji they just reacted with.
    pub reaction: Option<String>,
    pub image: Option<Arc<RenderImage>>,
    /// Where the next picture comes from.
    pub slot: Option<FrameSlot>,
    /// The person we are still ringing.
    pub waiting: bool,
    pub dictating: bool,
    /// Why we cannot hear or see the person (#737).
    pub key_problem: Option<KeyProblem>,
    /// The text of a screen share we do not watch yet.
    pub offer: Option<String>,
    /// Said under the avatar.
    pub note: Option<String>,
}

impl Tile {
    pub(super) fn new(key: String, user_id: String, name: String) -> Self {
        Self {
            key,
            user_id,
            name,
            share: false,
            avatar_url: None,
            own: false,
            connecting: false,
            speaking: false,
            muted: false,
            deafened: false,
            silenced: false,
            hand_raised: false,
            reaction: None,
            image: None,
            slot: None,
            waiting: false,
            dictating: false,
            key_problem: None,
            offer: None,
            note: None,
        }
    }

    /// Whether it can fill the screen: a stream we watch or a camera.
    pub(super) fn fills_screen(&self) -> bool {
        match (self.key.strip_prefix("s:"), self.key.strip_prefix("p:")) {
            (Some(_), _) => self.offer.is_none(),
            (_, Some(_)) => self.image.is_some(),
            _ => false,
        }
    }
}

/// The only other person in a call nobody shows a picture in.
pub(super) fn lone_voice(tiles: &[Tile]) -> Option<usize> {
    let quiet = |tile: &Tile| !tile.share && !tile.waiting && tile.image.is_none();
    match tiles {
        [a, b] if quiet(a) && quiet(b) && a.own != b.own => Some(usize::from(a.own)),
        _ => None,
    }
}

/// What the name plate says.
pub(super) fn plate_text(tile: &Tile) -> String {
    let name = &tile.name;
    if let Some(problem) = tile.key_problem {
        format!("{name} \u{b7} {}", call_state::key_problem_label(problem))
    } else if tile.connecting {
        diddy_i18n::t!("{{name}} · Connecting…", name = name)
    } else if tile.dictating {
        diddy_i18n::t!("{{name}} · Talking to an agent", name = name)
    } else if tile.own && !tile.share {
        diddy_i18n::t!("{{name}} (you)", name = name)
    } else {
        name.clone()
    }
}

/// What the plate shows in front of the name, the most important first, and
/// whether it is a warning. Nothing for somebody one can hear.
pub(super) fn plate_icons(tile: &Tile) -> Vec<(Icon, bool)> {
    let mut icons = Vec::new();
    if tile.key_problem.is_some() {
        icons.push((Icon::Warning, true));
    }
    if tile.share {
        icons.push((Icon::ScreenShare, false));
    }
    if tile.muted {
        icons.push((Icon::MicMute, true));
    }
    if tile.deafened {
        icons.push((Icon::HeadphoneMute, true));
    }
    if tile.silenced {
        icons.push((Icon::VolumeMute, true));
    }
    icons
}

/// Dark enough for white text on any picture.
fn scrim() -> Hsla {
    rgba(0x121212b8).into()
}

fn on_scrim() -> Hsla {
    rgb(0xf5f5f5).into()
}

/// A button over a picture.
pub(super) fn scrim_button(
    id: impl Into<gpui::ElementId>,
    glyph: Icon,
    tip: impl Into<SharedString>,
    theme: &Theme,
) -> Stateful<Div> {
    let tip = tip.into();
    let button = div()
        .id(id)
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::SMALL);
    focus::control(button, theme)
        .cursor_pointer()
        .hover(|el| el.bg(rgba(0xffffff2e)))
        .active(|el| el.bg(rgba(0xffffff42)))
        .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        .child(icon(glyph, px(16.)).color(on_scrim()))
}

/// The buttons over a picture sit on one dark plate.
pub(super) fn scrim_bar() -> Div {
    h_flex()
        .gap(px(2.))
        .p(px(2.))
        .rounded(radius::CONTROL)
        .bg(scrim())
        .text_color(on_scrim())
}

/// The tile of a share we do not watch yet: who shares, and "Watch". The
/// whole tile is the button.
fn share_card(text: String, small: bool, theme: &Theme) -> impl IntoElement + use<> {
    v_flex()
        .items_center()
        .gap(px(if small { 6. } else { 12. }))
        .px(px(12.))
        .max_w_full()
        .when(!small, |el| el.child(icon(Icon::ScreenShare, px(32.))))
        .child(
            div()
                .max_w_full()
                .line_clamp(2)
                .text_center()
                .text_size(fs(if small {
                    font_size::CAPTION
                } else {
                    font_size::CALLOUT
                }))
                .font_weight(FontWeight::MEDIUM)
                .child(text),
        )
        .child(
            div()
                .min_h(fs(if small { 22. } else { 32. }))
                .px(px(if small { 10. } else { 16. }))
                .flex()
                .items_center()
                .rounded(radius::CONTROL)
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .text_size(fs(font_size::BODY))
                .font_weight(FontWeight::SEMIBOLD)
                .child(diddy_i18n::t!("Watch")),
        )
}

/// How long one pulse of the ring around the person we call takes.
const CALLING_PULSE: std::time::Duration = std::time::Duration::from_millis(2200);
const CALLING_AVATAR: f32 = 144.;
const CALLING_HALO: f32 = 240.;

/// The outgoing-call screen: the person we ring, large and centred, with a
/// pulsing ring around their picture and "Calling…" above their name.
pub(super) fn calling_screen(tile: &Tile, theme: &Theme) -> AnyElement {
    let (primary, foreground) = (theme.primary, theme.foreground);
    let pulse = |index: usize| {
        div()
            .absolute()
            .rounded_full()
            .border_2()
            .border_color(primary)
            .with_animation(
                ("calling-pulse", index),
                Animation::new(CALLING_PULSE).repeat().with_max_fps(30.),
                move |ring, phase| {
                    // The second ring runs half a cycle behind the first.
                    let phase = (phase + index as f32 * 0.5).fract();
                    let size = CALLING_AVATAR + (CALLING_HALO - CALLING_AVATAR) * phase;
                    let inset = (CALLING_HALO - size) / 2.;
                    ring.size(px(size))
                        .left(px(inset))
                        .top(px(inset))
                        .opacity(0.55 * (1. - phase))
                },
            )
    };
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap(px(20.))
        .child(
            div()
                .relative()
                .size(px(CALLING_HALO))
                .flex()
                .items_center()
                .justify_center()
                .child(pulse(0))
                .child(pulse(1))
                .child(
                    Avatar::new(tile.name.clone())
                        .seed(tile.user_id.clone())
                        .place(crate::avatar_motion_model::AvatarPlace::Calls)
                        .image(tile.avatar_url.clone())
                        .size(px(CALLING_AVATAR)),
                ),
        )
        .child(
            v_flex()
                .items_center()
                .gap(px(6.))
                .max_w(px(480.))
                .px(px(16.))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .text_color(foreground.opacity(0.7))
                        .text_size(fs(font_size::BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon(Icon::Phone, px(16.)).filled(true))
                        .child(diddy_i18n::t!("Calling\u{2026}")),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(fs(font_size::TITLE1))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tile.name.clone()),
                ),
        )
        .into_any_element()
}

/// Asks for the next picture of a stream, in the size it is drawn at. Only what
/// is on the screen is painted, so a tile that is scrolled away asks for none.
pub(in crate::views) fn asks_for_pictures(
    slot: FrameSlot,
    zoom: f32,
    fills: bool,
) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let shown = bounds.intersect(&window.content_mask().bounds);
            if let Some(drawn) = drawn(bounds.size, shown.size, window.scale_factor() * zoom, fills)
            {
                slot.request(drawn);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// How a picture in a tile of `size` is drawn, of which `shown` is on the
/// screen. `scale` is how many pixels of the screen one of ours has.
fn drawn(size: Size<Pixels>, shown: Size<Pixels>, scale: f32, fills: bool) -> Option<Drawn> {
    let visible = shown.width > px(0.) && shown.height > px(0.);
    let pixels = |side: Pixels| (f32::from(side) * scale).round() as u32;
    visible.then(|| Drawn {
        width: pixels(size.width),
        height: pixels(size.height),
        fills,
    })
}

impl CallView {
    /// Who a tile's menu is about; the person still being called and our own
    /// screen have none.
    pub(super) fn tile_user(&self, tile: &Tile) -> Option<(UserRef, String, Sound)> {
        let (member_id, sound) = match (tile.key.strip_prefix("p:"), tile.key.strip_prefix("s:")) {
            (Some(member_id), _) => (member_id, Sound::Voice),
            (_, Some(member_id)) => (member_id, Sound::Stream),
            _ => return None,
        };
        let person = self.person(&tile.user_id);
        let user = UserRef {
            id: tile.user_id.clone(),
            name: person.name,
            avatar_url: person.avatar_url,
        };
        Some((user, member_id.to_owned(), sound))
    }

    /// The name plate in the lower left corner, readable on any picture.
    fn name_plate(&self, tile: &Tile, small: bool, theme: &Theme) -> impl IntoElement + use<> {
        let problem = tile.key_problem;
        let icons = plate_icons(tile);
        let inset = px(if small { 6. } else { 10. });
        // The plate has no width of its own: a long name ends at the tile's edge.
        div()
            .absolute()
            .left(inset)
            .right(inset)
            .bottom(inset)
            .flex()
            .child(
                h_flex()
                    .id(SharedString::from(format!("tag-{}", tile.key)))
                    .when_some(problem, |el, problem| {
                        el.tooltip(move |_, cx| {
                            Tooltip::explained(
                                call_state::key_problem_label(problem),
                                call_state::key_problem_explanation(problem),
                                cx,
                            )
                        })
                    })
                    .min_w_0()
                    .h(fs(if small { 22. } else { 26. }))
                    .px(px(8.))
                    .gap(px(5.))
                    .rounded(radius::SMALL)
                    .bg(scrim())
                    .text_color(on_scrim())
                    .text_size(fs(if small {
                        font_size::CAPTION
                    } else {
                        font_size::BODY
                    }))
                    .font_weight(FontWeight::MEDIUM)
                    .when(tile.own, |el| el.border_1().border_color(theme.primary))
                    .children(icons.into_iter().map(|(glyph, warning)| {
                        icon(glyph, px(14.)).color(if warning {
                            rgb(0xff8a8f).into()
                        } else {
                            on_scrim()
                        })
                    }))
                    .when(tile.hand_raised, |el| {
                        el.child(div().flex_none().child("\u{270b}"))
                    })
                    .child(div().min_w_0().truncate().child(plate_text(tile))),
            )
    }

    /// What one can do with a tile, in its upper right corner while the
    /// pointer is on it.
    fn tile_buttons(
        &self,
        tile: &Tile,
        look: TileLook,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let mut buttons: Vec<Stateful<Div>> = Vec::new();
        let id = |action: &str| SharedString::from(format!("{action}-{}", tile.key));
        if let Some(user) = self.tile_user(tile).filter(|_| !tile.own) {
            buttons.push(
                scrim_button(
                    id("volume"),
                    if tile.silenced {
                        Icon::VolumeMute
                    } else {
                        Icon::VolumeHigh
                    },
                    diddy_i18n::t!("Volume and more"),
                    &theme,
                )
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let position = event.position() + point(px(0.), px(12.));
                    this.show_person_menu(position, user.clone(), cx);
                })),
            );
        }
        if !look.small && tile.offer.is_none() {
            let key = tile.key.clone();
            let large = self.focus.as_deref() == Some(key.as_str());
            buttons.push(
                scrim_button(
                    id("focus"),
                    Icon::Pin,
                    if large {
                        diddy_i18n::t!("Back to the grid")
                    } else {
                        diddy_i18n::t!("Show large")
                    },
                    &theme,
                )
                .when(large, |el| el.bg(rgba(0xffffff2e)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.focus = (!large).then(|| key.clone());
                    cx.notify();
                })),
            );
        }
        if tile.fills_screen() {
            let key = tile.key.clone();
            buttons.push(
                scrim_button(
                    id("fill"),
                    Icon::Fullscreen,
                    diddy_i18n::t!("Full screen"),
                    &theme,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_stream_full_screen(&key, window, cx);
                })),
            );
        }
        if let Some(member_id) = tile.key.strip_prefix("s:").filter(|_| tile.offer.is_none()) {
            let member_id = member_id.to_owned();
            buttons.push(
                scrim_button(
                    id("stop-watching"),
                    Icon::EyeBlind,
                    diddy_i18n::t!("Stop watching"),
                    &theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.watch_share(member_id.clone(), false, cx);
                })),
            );
        }
        let inset = px(if look.small { 4. } else { 8. });
        (!buttons.is_empty()).then(|| {
            scrim_bar()
                .absolute()
                .top(inset)
                .right(inset)
                .opacity(0.)
                .group_hover(group, |el| el.opacity(1.))
                .children(buttons)
                .into_any_element()
        })
    }

    /// `large` is the stream in front or whatever fills the screen, which can
    /// be zoomed.
    pub(super) fn tile(
        &self,
        tile: Tile,
        size: (f32, f32),
        large: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let key = tile.key.clone();
        let look = tile_look(size.0, size.1);
        let small = look.small;
        let group = SharedString::from(format!("tile-{key}"));
        let bg = if tile.share {
            rgb(0x161616).into()
        } else {
            theme.surface_variant
        };
        let unwatched = tile.offer.is_some();
        let offer = tile
            .offer
            .clone()
            .map(|text| share_card(text, small, &theme));
        let watch_on_click = key
            .strip_prefix("s:")
            .filter(|_| unwatched)
            .map(str::to_owned);
        let full_screen = large && self.stream.full_screen_key() == Some(key.as_str());
        // A person's picture may lose its edges, a screen must not.
        let fills = !tile.share && !full_screen;
        let controls_hidden = large && self.stream.controls_hidden();
        let buttons = if !large {
            self.tile_buttons(&tile, look, group.clone(), cx)
        } else if controls_hidden {
            None
        } else {
            Some(self.stream_toolbar(&key, group.clone(), cx))
        };
        let pointer = large.then(|| self.stream_pointer(cx));
        let zoom = if large {
            self.stream.zoom
        } else {
            Default::default()
        };
        let menu_user = self.tile_user(&tile);
        let remote_share = tile.share && menu_user.is_some();
        let corner = if small { radius::ROW } else { radius::PANEL };
        let element = div()
            .id(SharedString::from(key.clone()))
            .group(group)
            .relative()
            .w(px(size.0))
            .h(px(size.1))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(corner)
            .bg(bg)
            .text_color(theme.foreground)
            .cursor_pointer();
        // The large stream has a focus of its own, for the zoom keys.
        let element = if large {
            element
                .track_focus(&self.stream.focus)
                .on_key_down(cx.listener(Self::stream_key_down))
        } else {
            focus::control(element, &theme)
        };
        element
            .when(full_screen, |el| {
                el.size_full().rounded(px(0.)).bg(gpui::black())
            })
            .when(zoom.is_zoomed(), |el| {
                el.cursor(if self.stream.is_dragging() {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                })
            })
            // Behind a stream on the whole screen nobody sees the others.
            .when_some(
                tile.slot
                    .clone()
                    .filter(|_| large || self.stream.full_screen_key().is_none()),
                |el, slot| el.child(asks_for_pictures(slot, zoom.scale, fills)),
            )
            .when_some(tile.image.clone(), |el, image| {
                // Zoomed, the picture is larger than the tile, which cuts it
                // off.
                el.child(
                    img(ImageSource::Render(image))
                        .absolute()
                        .left(relative(zoom.x))
                        .top(relative(zoom.y))
                        .w(relative(zoom.scale))
                        .h(relative(zoom.scale))
                        .when(zoom.scale <= 1. && !full_screen, |el| el.rounded(corner))
                        .object_fit(if fills {
                            ObjectFit::Cover
                        } else {
                            ObjectFit::Contain
                        }),
                )
            })
            .children(pointer)
            .when(tile.image.is_none() && !tile.share, |el| {
                el.child(
                    v_flex()
                        .items_center()
                        .gap(px(16.))
                        .max_w_full()
                        .px(px(16.))
                        .child(
                            div().when(tile.connecting, |el| el.opacity(0.45)).child(
                                Avatar::new(tile.name.clone())
                                    .seed(tile.user_id.clone())
                                    .place(AvatarPlace::Calls)
                                    .image(tile.avatar_url.clone())
                                    .size(px(look.avatar)),
                            ),
                        )
                        .children(tile.note.clone().map(|note| {
                            div()
                                .text_center()
                                .text_size(fs(font_size::BODY))
                                .text_color(theme.muted_foreground)
                                .child(note)
                        })),
                )
            })
            .when(tile.image.is_none() && tile.share && !unwatched, |el| {
                el.child(
                    h_flex()
                        .gap(px(8.))
                        .text_size(fs(font_size::BODY))
                        .text_color(on_scrim().opacity(0.8))
                        .child(Spinner::new().size(px(16.)).color(on_scrim()))
                        .when(!small, |el| {
                            el.child(diddy_i18n::t!("Waiting for the stream\u{2026}"))
                        }),
                )
            })
            .when(tile.share && !controls_hidden, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(if small { 6. } else { 10. }))
                        .top(px(if small { 6. } else { 10. }))
                        .min_h(fs(20.))
                        .px(px(7.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .bg(rgb(0xd6373c))
                        .text_color(gpui::white())
                        .text_size(fs(font_size::CAPTION2))
                        .font_weight(FontWeight::BOLD)
                        .child(if tile.own {
                            diddy_i18n::t!("PREVIEW")
                        } else {
                            diddy_i18n::t!("LIVE")
                        }),
                )
            })
            .when_some(tile.reaction.clone(), |el, emoji| {
                el.child(
                    div()
                        .absolute()
                        .left(px(if small { 6. } else { 10. }))
                        .top(px(if small { 6. } else { 10. }))
                        .size(fs(if small { 30. } else { 48. }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(scrim())
                        .text_size(fs(if small { 17. } else { 28. }))
                        .child(emoji),
                )
            })
            .when(!controls_hidden, |el| {
                el.child(self.name_plate(&tile, small, &theme))
            })
            .children(offer.map(|offer| div().max_w_full().text_color(on_scrim()).child(offer)))
            // Drawn over the picture and inside the tile, so that nothing
            // moves when somebody starts to speak.
            .when(tile.speaking && !full_screen, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded(corner)
                        .border(px(if small { 2. } else { 3. }))
                        .border_color(theme.primary),
                )
            })
            .children(buttons)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if let Some(member_id) = watch_on_click.clone() {
                    this.watch_share(member_id, true, cx);
                    window.focus(&this.stream.focus, cx);
                    return;
                }
                if large {
                    this.stream_clicked(event, window, cx);
                    return;
                }
                this.focus = if this.focus.as_deref() == Some(key.as_str()) {
                    None
                } else {
                    Some(key.clone())
                };
                // A stream put in front takes the zoom keys right away.
                if remote_share && this.focus.is_some() {
                    window.focus(&this.stream.focus, cx);
                }
                cx.notify();
            }))
            .when_some(menu_user, |el, user| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.show_person_menu(event.position, user.clone(), cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(key: &str) -> Tile {
        Tile::new(key.into(), "@mia:x".into(), "Mia".into())
    }

    #[test]
    fn a_picture_is_asked_for_in_pixels_of_the_screen_while_it_is_there() {
        let size = |width, height| gpui::size(px(width), px(height));
        let tile = size(400., 225.);
        assert_eq!(
            drawn(tile, size(10., 1.), 1.5, true),
            Some(Drawn {
                width: 600,
                height: 338,
                fills: true
            })
        );
        for gone in [size(0., 0.), size(400., 0.), size(400., -20.)] {
            assert_eq!(drawn(tile, gone, 1., true), None, "scrolled away");
        }
    }

    #[test]
    fn a_call_for_two_without_pictures_shows_the_other_one() {
        let own = || Tile {
            own: true,
            ..tile("p:1")
        };
        assert_eq!(lone_voice(&[own(), tile("p:2")]), Some(1));
        assert_eq!(lone_voice(&[tile("p:2"), own()]), Some(0));
        let share = Tile {
            share: true,
            ..tile("s:2")
        };
        assert_eq!(lone_voice(&[own(), share]), None);
        assert_eq!(lone_voice(&[own()]), None, "nobody is there yet");
        assert_eq!(lone_voice(&[own(), tile("p:2"), tile("p:3")]), None);
        // The same person with another device is nobody else to look at.
        assert_eq!(lone_voice(&[own(), own()]), None);
    }

    #[test]
    fn the_plate_says_what_keeps_us_from_hearing_them() {
        let mut mia = tile("p:1");
        assert_eq!(plate_text(&mia), "Mia");
        mia.dictating = true;
        assert_eq!(plate_text(&mia), "Mia · Talking to an agent");
        mia.connecting = true;
        assert_eq!(plate_text(&mia), "Mia · Connecting…");
        mia.key_problem = Some(KeyProblem::NotVerified);
        assert_eq!(plate_text(&mia), "Mia · Not verified");
        let mut me = tile("p:2");
        me.own = true;
        assert_eq!(plate_text(&me), "Mia (you)");
        me.share = true;
        assert_eq!(plate_text(&me), "Mia", "a screen is not us");
    }

    #[test]
    fn a_person_one_can_hear_has_no_icons() {
        let mut mia = tile("p:1");
        assert!(plate_icons(&mia).is_empty());
        mia.muted = true;
        mia.silenced = true;
        assert_eq!(
            plate_icons(&mia),
            [(Icon::MicMute, true), (Icon::VolumeMute, true)]
        );
    }

    #[test]
    fn only_what_is_watched_fills_the_screen() {
        let mut share = tile("s:1");
        assert!(share.fills_screen());
        share.offer = Some("Mia is sharing".into());
        assert!(!share.fills_screen());
        assert!(!tile("p:1").fills_screen(), "an avatar");
        assert!(!tile("local-preview").fills_screen());
    }
}
