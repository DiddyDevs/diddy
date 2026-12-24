//! The chats of a phone, as Messages lists them: every room with its picture, the last message
//! and when it came, a dot for what is new, and hairlines that start at the text.

use diddy_core::RoomSummary;
use gpui::prelude::*;
use gpui::{Context, FontWeight, MouseButton, MouseDownEvent, Stateful, div, px};

use super::membership::Menu;
use super::{Sidebar, live};
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::{self, Unread};
use crate::room_preview::preview_line;
use crate::theme::{ActiveTheme as _, fs};

const PICTURE: f32 = 52.;
/// The column of the dot, before the picture.
const DOT_COLUMN: f32 = 20.;

impl Sidebar {
    pub(super) fn render_phone_row(
        &self,
        room: &RoomSummary,
        in_call: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let theme = cx.theme().clone();
        let partner = room.dm_user_id.as_ref().filter(|_| room.is_direct);
        if let Some(user_id) = partner {
            self.state
                .update(cx, |state, cx| state.ensure_profile(user_id, cx));
        }
        let state = self.state.read(cx);
        let profile = partner.and_then(|user_id| state.profile(user_id));
        let picture = if room.is_direct {
            rail::dm_row_picture(room, room.partner_avatar(profile)).map(str::to_owned)
        } else {
            room.avatar_url.clone()
        };
        let typing = state.typing_rooms.contains(&room.id);
        let unread = Unread::of(room);
        let muted = room.is_muted();
        let grey = theme.muted_foreground;
        let line = if typing {
            diddy_i18n::t!("typing…").to_owned()
        } else {
            match &room.latest {
                Some(latest) => preview_line(latest),
                None => room.topic.clone().unwrap_or_default(),
            }
        };
        let time = room
            .latest
            .as_ref()
            .map(|latest| self.clock.label(latest.at_ms));
        let avatar = Avatar::new(room.title().to_owned())
            .seed(partner.cloned().unwrap_or_else(|| room.id.clone()))
            .image(picture)
            .size(px(PICTURE));
        let dot = div()
            .w(px(DOT_COLUMN))
            .flex_none()
            .flex()
            .justify_center()
            .children((!unread.is_empty()).then(|| {
                div().size(px(10.)).rounded_full().bg(if muted {
                    grey
                } else if unread.highlights > 0 {
                    theme.danger
                } else {
                    theme.primary
                })
            }));
        let first = h_flex()
            .gap(px(4.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(fs(15.))
                    .line_height(fs(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(room.title().to_owned()),
            )
            .children(muted.then(|| icon(Icon::BellMute, px(14.)).color(grey)))
            .children(time.map(|time| {
                div()
                    .flex_none()
                    .text_size(fs(13.))
                    .text_color(grey)
                    .child(time)
            }))
            .child(icon(Icon::ChevronRight, px(14.)).color(grey.opacity(0.5)));
        let second = h_flex()
            .items_start()
            .gap(px(6.))
            // Two lines, also where there is only one, so that all rows are as high.
            .h(fs(36.))
            .pr(px(18.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_clamp(2)
                    .text_size(fs(13.))
                    .line_height(fs(18.))
                    .text_color(grey)
                    .child(line),
            )
            .when(in_call > 0, |el| {
                el.child(live::live_badge(in_call, &theme))
            });
        let room_id = room.id.clone();
        let menu = Menu::Room {
            room_id: room.id.clone(),
            name: room.title().to_owned(),
        };
        h_flex()
            .id(gpui::ElementId::Name(room.id.clone().into()))
            .w_full()
            .items_center()
            .cursor_pointer()
            .active(move |el| el.bg(theme.list_active))
            .child(dot)
            .child(avatar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .ml(px(12.))
                    .pr(px(12.))
                    .py(px(9.))
                    .border_b(px(0.5))
                    .border_color(theme.border)
                    .child(first)
                    .child(second),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let room_id = room_id.clone();
                this.state
                    .update(cx, |state, cx| state.select_room(room_id, cx));
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.open_menu(event.position, menu.clone(), cx)
                }),
            )
    }
}
