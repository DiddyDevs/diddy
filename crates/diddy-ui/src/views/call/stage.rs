//! The joined call: the roster strip, the stage of person and stream tiles,
//! and the control bar (`CallView`, `CallStage` and `CallRoster` of the
//! previous client).

use std::sync::Arc;

use diddy_core::{CallSessionView, CallStatus, UserRef, VideoSource};
use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, FontWeight, ImageSource, MouseButton, MouseDownEvent, ObjectFit,
    RenderImage, Window, div, img, point, px, rgb, rgba,
};

use super::widgets::shadow;
use super::{CallView, CallViewEvent};
use crate::components::ContextMenu;
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size};
use crate::views::user_menu::user_menu;

/// One tile of the stage: a person or a screen share.
struct Tile {
    key: String,
    share: bool,
    user_id: String,
    name: String,
    avatar_url: Option<String>,
    speaking: bool,
    muted: bool,
    image: Option<Arc<RenderImage>>,
    /// Label under a person's name, e.g. while ringing.
    waiting: bool,
}

/// Columns for `count` equal tiles: 1, 2, 3 or 4 wide.
fn grid_columns(count: usize) -> u16 {
    match count {
        0 | 1 => 1,
        2..=4 => 2,
        5..=9 => 3,
        _ => 4,
    }
}

impl CallView {
    pub(super) fn toggle_spotlight(&mut self, cx: &mut Context<Self>) {
        if self.focus.is_some() {
            self.focus = None;
        } else if let Some(session) = self.state.read(cx).calls.session.clone() {
            self.focus = session
                .participants
                .iter()
                .find(|p| !p.is_local)
                .or(session.participants.first())
                .map(|p| format!("p:{}", p.member_id));
        }
        cx.notify();
    }

    fn tiles(
        &mut self,
        room_id: &str,
        session: &CallSessionView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Tile> {
        let mut tiles = Vec::new();
        for participant in &session.participants {
            let person = self.person(&participant.user_id);
            let camera = session.video.iter().find(|stream| {
                stream.member_id == participant.member_id && stream.source == VideoSource::Camera
            });
            let image = camera.and_then(|v| self.frame(&v.member_id, v.source, &v.slot, window));
            tiles.push(Tile {
                key: format!("p:{}", participant.member_id),
                share: false,
                user_id: participant.user_id.clone(),
                name: person.name,
                avatar_url: person.avatar_url,
                speaking: participant.speaking,
                muted: participant.mic_muted,
                image,
                waiting: false,
            });
        }
        for stream in session
            .video
            .iter()
            .filter(|stream| stream.source == VideoSource::ScreenShare)
        {
            let person = self.person(&stream.user_id);
            let image = self.frame(&stream.member_id, stream.source, &stream.slot, window);
            tiles.push(Tile {
                key: format!("s:{}", stream.member_id),
                share: true,
                user_id: stream.user_id.clone(),
                name: format!("{}\u{2019}s Stream", person.name),
                avatar_url: None,
                speaking: false,
                muted: false,
                image,
                waiting: false,
            });
        }
        // A ring that nobody has picked up yet: the person we are calling.
        if session.status == CallStatus::Ringing
            && let Some(room) = self
                .state
                .read(cx)
                .rooms
                .iter()
                .find(|room| room.id == room_id)
        {
            tiles.push(Tile {
                key: "calling".to_owned(),
                share: false,
                user_id: room.dm_user_id.clone().unwrap_or_else(|| room.id.clone()),
                name: room.title().to_owned(),
                avatar_url: room.avatar_url.clone(),
                speaking: false,
                muted: false,
                image: None,
                waiting: true,
            });
        }
        tiles
    }

    /// The right-click menu of the person whose tile was right-clicked.
    pub(super) fn participant_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let (position, user) = self.user_menu.clone()?;
        let (profile_view, dismiss_view) = (cx.weak_entity(), cx.weak_entity());
        let profile_user = user.clone();
        Some(user_menu(
            position,
            user,
            cx,
            move |_, cx| {
                let user = profile_user.clone();
                profile_view
                    .update(cx, |this, cx| {
                        this.user_menu = None;
                        cx.emit(CallViewEvent::OpenProfile(user));
                        cx.notify();
                    })
                    .ok();
            },
            move |_, cx| {
                dismiss_view
                    .update(cx, |this, cx| {
                        this.user_menu = None;
                        cx.notify();
                    })
                    .ok();
            },
        ))
    }

    fn tile(&self, tile: Tile, small: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let key = tile.key.clone();
        // People have a menu; streams and the person still being called do not.
        let menu_user = (!tile.share && !tile.waiting).then(|| UserRef {
            id: tile.user_id.clone(),
            name: tile.name.clone(),
            avatar_url: tile.avatar_url.clone(),
        });
        let bg = if tile.share {
            theme.window.blend(gpui::black().opacity(0.55))
        } else {
            theme.surface_variant
        };
        let ring = |theme: &Theme| -> Vec<BoxShadow> {
            vec![
                BoxShadow {
                    color: theme.primary,
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(2.),
                    inset: false,
                },
                BoxShadow {
                    color: theme.primary.opacity(0.22),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(6.),
                    inset: false,
                },
            ]
        };
        let tag_text = gpui::Hsla::from(rgb(0xf2f2f2));
        let tag_bg = gpui::Hsla::from(rgba(0x121212a8));
        div()
            .id(gpui::SharedString::from(key.clone()))
            .relative()
            .min_w_0()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(if small { 12. } else { 14. }))
            .border_1()
            .border_color(theme.border)
            .bg(bg)
            .text_color(theme.foreground)
            .cursor_pointer()
            .when(small, |el| el.w(px(200.)).h_full().flex_none())
            .when(!small, |el| el.size_full())
            .when(tile.speaking, |el| el.shadow(ring(&theme)))
            .when_some(tile.image.clone(), |el, image| {
                el.child(
                    img(ImageSource::Render(image))
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(if tile.share {
                            ObjectFit::Contain
                        } else {
                            ObjectFit::Cover
                        }),
                )
            })
            .when(tile.image.is_none() && !tile.share, |el| {
                el.child(
                    Avatar::new(tile.name.clone())
                        .seed(tile.user_id.clone())
                        .image(tile.avatar_url.clone())
                        .size(px(if small { 52. } else { 104. })),
                )
            })
            .when(tile.image.is_none() && tile.share, |el| {
                el.child(
                    div()
                        .text_size(px(font_size::CALLOUT - 1.))
                        .text_color(theme.muted_foreground)
                        .child("Waiting for the stream\u{2026}"),
                )
            })
            .when(tile.share, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .top(px(10.))
                        .h(px(20.))
                        .px(px(7.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .bg(rgb(0xe5484d))
                        .text_color(gpui::white())
                        .text_size(px(font_size::CAPTION2))
                        .font_weight(FontWeight::BOLD)
                        .child("LIVE"),
                )
            })
            .child(
                h_flex()
                    .absolute()
                    .left(px(if small { 8. } else { 10. }))
                    .bottom(px(if small { 8. } else { 10. }))
                    .max_w_full()
                    .h(px(if small { 24. } else { 28. }))
                    .pl(px(8.))
                    .pr(px(10.))
                    .gap(px(6.))
                    .rounded_full()
                    .bg(tag_bg)
                    .text_color(tag_text)
                    .text_size(px(if small {
                        font_size::CAPTION
                    } else {
                        font_size::BODY
                    }))
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        icon(
                            if tile.share {
                                Icon::ScreenShare
                            } else if tile.muted {
                                Icon::MicMute
                            } else {
                                Icon::Mic
                            },
                            px(15.),
                        )
                        .color(if tile.muted && !tile.share {
                            rgb(0xff8a8f).into()
                        } else {
                            tag_text
                        }),
                    )
                    .child(div().min_w_0().truncate().child(if tile.waiting {
                        format!("{} \u{b7} Calling\u{2026}", tile.name)
                    } else {
                        tile.name.clone()
                    })),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.focus = if this.focus.as_deref() == Some(key.as_str()) {
                    None
                } else {
                    Some(key.clone())
                };
                cx.notify();
            }))
            .when_some(menu_user, |el, user| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.user_menu = Some((event.position, user.clone()));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
            })
            .into_any_element()
    }

    /// Who is on the call, as chips above the stage.
    fn roster(&self, session: &CallSessionView, theme: &Theme) -> impl IntoElement + use<> {
        let mut seen = std::collections::HashSet::new();
        let people = session
            .participants
            .iter()
            .filter(|p| seen.insert(p.user_id.clone()))
            .map(|p| (p.user_id.clone(), self.person(&p.user_id)))
            .collect::<Vec<_>>();
        let (material, border, label) =
            (theme.material, theme.border, theme.foreground.opacity(0.6));
        let shadow1 = shadow(theme, 1);
        h_flex()
            .flex_wrap()
            .gap_y(px(8.))
            .gap_x(px(8.))
            .pt(px(12.))
            .px(px(16.))
            .pb(px(4.))
            .child(
                div()
                    .mr(px(4.))
                    .text_size(px(font_size::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(label)
                    .child("In the call"),
            )
            .children(people.into_iter().map(move |(user_id, person)| {
                h_flex()
                    .h(px(34.))
                    .max_w(px(240.))
                    .min_w_0()
                    .pl(px(3.))
                    .pr(px(12.))
                    .gap(px(8.))
                    .rounded_full()
                    .border_1()
                    .border_color(border)
                    .bg(material)
                    .shadow(shadow1.clone())
                    .child(
                        Avatar::new(person.name.clone())
                            .seed(user_id)
                            .image(person.avatar_url)
                            .size(px(28.)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(font_size::CALLOUT - 1.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(person.name),
                    )
            }))
    }

    pub(super) fn stage(
        &mut self,
        room_id: &str,
        session: CallSessionView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let width = f32::from(window.viewport_size().width);
        let tiles = self.tiles(room_id, &session, window, cx);
        if self
            .focus
            .as_deref()
            .is_some_and(|key| !tiles.iter().any(|tile| tile.key == key))
        {
            self.focus = None;
        }
        let count = tiles.len();
        let stage = if let Some(focus) = self.focus.clone() {
            let (focused, others): (Vec<_>, Vec<_>) =
                tiles.into_iter().partition(|tile| tile.key == focus);
            v_flex()
                .size_full()
                .gap(px(12.))
                .children(
                    focused
                        .into_iter()
                        .map(|tile| div().flex_1().min_h_0().child(self.tile(tile, false, cx))),
                )
                .when(!others.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .id("call-strip")
                            .flex_none()
                            .h(px(118.))
                            .justify_center()
                            .gap(px(10.))
                            .overflow_x_scroll()
                            .children(others.into_iter().map(|tile| self.tile(tile, true, cx))),
                    )
                })
                .into_any_element()
        } else {
            let columns = grid_columns(count);
            let rows = count.div_ceil(usize::from(columns)).max(1) as u16;
            div()
                .size_full()
                .grid()
                .grid_cols(columns)
                .grid_rows(rows)
                .gap(px(10.))
                .when(columns == 1, |el| el.max_w(px(1100.)).mx_auto())
                .children(tiles.into_iter().map(|tile| self.tile(tile, false, cx)))
                .into_any_element()
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(self.roster(&session, &theme))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .px(px(16.))
                    .pt(px(12.))
                    .pb(px(8.))
                    .child(stage),
            )
            .child(self.controls(&session, width, cx))
            .into_any_element()
    }
}
