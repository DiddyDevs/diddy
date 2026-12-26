//! The lists of a phone: the chats with the last message of each, the channels of a space, and
//! what stands over them. The sizes are those of the first Diddy for iPhone (`PhoneShell.swift`
//! and `MainView.swift` of the previous client).

use diddy_core::RoomSummary;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, Hsla, MouseButton, MouseDownEvent, Point, SharedString,
    Stateful, Window, div, px,
};

use super::membership::Menu;
use super::{Sidebar, live};
use crate::components::press::{press_mark, rounded_press_mark};
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::list_menu;
use crate::native::{Haptic, haptic};
use crate::phone_theme::faint;
use crate::rail::{self, RailSelection, Unread};
use crate::room_preview::preview_line;
use crate::state::Page;
use crate::theme::{ActiveTheme as _, Theme, fs};
use crate::views::phone::glass::Button as GlassButton;
use crate::views::phone::{self, count_badge};
use crate::views::trust_mark;

const PICTURE: f32 = 48.;

/// How much of a muted chat is left to see.
const MUTED: f32 = 0.55;

/// The mark for something new without a number.
fn unread_dot(theme: &Theme) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .size(px(9.))
        .rounded_full()
        .bg(theme.primary)
}

/// A round button beside a title.
fn round_button(id: &'static str, glyph: Icon, theme: &Theme) -> Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .flex_none()
        .size(px(crate::phone_model::TOUCH_TARGET))
        .justify_center()
        .child(
            h_flex()
                .relative()
                .size(px(36.))
                .justify_center()
                .rounded_full()
                .bg(theme.cell.unwrap_or(theme.surface_variant))
                .child(icon(glyph, px(18.)))
                .child(rounded_press_mark(px(18.), theme.ghost_active)),
        )
}

/// What stands where a picture would, for something that has none.
fn tile(glyph: Icon, color: Hsla, background: Hsla) -> gpui::Div {
    h_flex()
        .flex_none()
        .size(px(PICTURE))
        .justify_center()
        .rounded_full()
        .bg(background)
        .child(icon(glyph, px(22.)).color(color))
}

impl Sidebar {
    /// The invites as the first of the chats.
    pub(super) fn render_phone_invites_row(
        &self,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        h_flex()
            .id("home-invites")
            .relative()
            .w_full()
            .items_center()
            .gap(px(12.))
            .pl(px(16.))
            .pr(px(14.))
            .py(px(10.))
            .child(tile(Icon::Mail, theme.primary, theme.primary.opacity(0.16)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(fs(16.))
                    .line_height(fs(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(diddy_i18n::t!("Invites")),
            )
            .child(count_badge(count, theme.window, &theme))
            .child(icon(Icon::ChevronRight, px(16.)).color(faint(&theme)))
            .child(press_mark(&theme))
            .on_click(cx.listener(|this, _, _, cx| this.open_invites(cx)))
            .into_any_element()
    }

    /// The title of the tab with its buttons, in the Spaces tab under the row of spaces, and the
    /// field that opens the search.
    pub(super) fn render_phone_list_header(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let on_side = phone::on_its_side(window);
        let mut round = |id: &'static str,
                         glyph: Icon,
                         label: &'static str,
                         press: fn(&mut Self, &mut Context<Self>),
                         cx: &mut Context<Self>| {
            let this = cx.weak_entity();
            GlassButton::new(id, glyph, label)
                .render(window, cx, move |_, cx| {
                    this.update(cx, press).ok();
                })
                .unwrap_or_else(|| {
                    round_button(id, glyph, &theme)
                        .on_click(cx.listener(move |this, _, _, cx| press(this, cx)))
                        .into_any_element()
                })
        };
        let add = round(
            "list-add",
            Icon::Pencil,
            diddy_i18n::t!("Start Chat"),
            |this, cx| this.open_menu(Point::default(), Menu::Add, cx),
            cx,
        );
        let notifications = round(
            "list-notifications",
            Icon::BellRing,
            diddy_i18n::t!("Notifications"),
            |this, cx| {
                this.state
                    .update(cx, |state, cx| state.open_page(Page::Notifications, cx))
            },
            cx,
        );
        let lobby = round(
            "space-lobby",
            Icon::Flag,
            diddy_i18n::t!("Lobby"),
            |this, cx| {
                this.state.update(cx, |state, cx| {
                    if let RailSelection::Space(id) = state.rail.clone() {
                        state.open_page(Page::Lobby(id), cx);
                    }
                })
            },
            cx,
        );
        let state = self.state.read(cx);
        let selection = state.rail.clone();
        let title = |text: SharedString, size: f32| {
            div()
                .min_w_0()
                .truncate()
                .text_size(px(size))
                .line_height(px(size + 7.))
                .font_weight(FontWeight::BOLD)
                .child(text)
        };
        let large = if on_side { 22. } else { 34. };
        let (rail, title, button) = match &selection {
            RailSelection::Home => (
                None,
                title(diddy_i18n::t!("Chats").into(), large).into_any_element(),
                add,
            ),
            RailSelection::Inbox => (
                None,
                title(diddy_i18n::t!("Activity").into(), large).into_any_element(),
                notifications,
            ),
            RailSelection::Space(_) => {
                let name = rail::title(&selection, &state.spaces).to_owned();
                let menu = list_menu::list_menu(&selection).map(Menu::from_list);
                let name = h_flex()
                    .id("list-menu")
                    .min_w_0()
                    .h(px(crate::phone_model::TOUCH_TARGET))
                    .gap(px(5.))
                    .child(title(name.into(), 22.))
                    .child(icon(Icon::ChevronBottom, px(18.)).color(theme.muted_foreground))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(menu) = menu.clone() {
                            this.open_menu(Point::default(), menu, cx);
                        }
                    }));
                let rail = (!on_side).then(|| phone::server_rail(false, cx));
                (rail, name.into_any_element(), lobby)
            }
        };
        let searches = selection != RailSelection::Inbox;
        let field = searches.then(|| {
            phone::search_field(&theme)
                .id("list-search")
                .relative()
                .map(|el| {
                    if on_side {
                        el.flex_1().min_w_0()
                    } else {
                        el.mx(px(16.)).mb(px(8.))
                    }
                })
                .pr(px(14.))
                .child(rounded_press_mark(px(22.), theme.ghost_active))
                .child(diddy_i18n::t!("Search"))
                .on_click(|_, window, cx| phone::open_search(window, cx))
        });
        if on_side {
            // One line for all of it leaves the height to the rows.
            return h_flex()
                .flex_none()
                .w_full()
                .pt(phone::insets().top + px(6.))
                .pb(px(4.))
                .pl(px(18.))
                .pr(px(10.))
                .gap(px(14.))
                .child(div().flex_none().max_w(gpui::relative(0.45)).child(title))
                .child(match field {
                    Some(field) => field.into_any_element(),
                    None => div().flex_1().into_any_element(),
                })
                .child(button)
                .into_any_element();
        }
        let large = rail.is_none();
        v_flex()
            .flex_none()
            .pt(phone::insets().top)
            .children(rail)
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .pl(px(18.))
                    .pr(px(10.))
                    .pt(px(if large { 6. } else { 0. }))
                    .pb(px(if large { 8. } else { 4. }))
                    .child(title)
                    .child(h_flex().flex_none().child(button)),
            )
            .children(field)
            .into_any_element()
    }

    pub(super) fn render_phone_row(
        &self,
        room: &RoomSummary,
        in_call: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let row = self.render_chat_row(room, in_call, cx);
        let room_id = room.id.clone();
        let menu = Menu::Room {
            room_id: room.id.clone(),
            name: room.title().to_owned(),
        };
        let voice = room.is_call_room;
        row.child(press_mark(cx.theme()))
            .on_click(cx.listener(move |this, _, _, cx| {
                let room_id = room_id.clone();
                this.state.update(cx, |state, cx| {
                    // Such a room is there for its call; the chat is one tap further.
                    if voice {
                        state.show_call(room_id, cx);
                    } else {
                        state.select_room(room_id, cx);
                    }
                });
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    haptic(Haptic::Lift, cx);
                    this.open_menu(event.position, menu.clone(), cx)
                }),
            )
    }

    /// Picture, name and time, and under them the newest message.
    fn render_chat_row(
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
        let presence = partner
            .and_then(|user_id| state.presences.get(user_id))
            .map(|presence| presence.state);
        let typing = state.typing_rooms.contains(&room.id);
        let unread = Unread::of(room);
        let muted = room.is_muted();
        let new = !unread.is_empty();
        let line = if typing {
            diddy_i18n::t!("typing…").to_owned()
        } else {
            match &room.latest {
                Some(latest) => preview_line(latest),
                None => room.topic.clone().unwrap_or_default(),
            }
        };
        // Which space a channel is from, where that is not said already.
        let in_space = matches!(state.rail, RailSelection::Space(_));
        let line =
            match state.spaces.iter().find(|space| {
                !in_space && !room.is_direct && room.parent_space_ids.contains(&space.id)
            }) {
                Some(space) => format!("{} · {line}", space.name),
                None => line,
            };
        let warning = room
            .latest
            .as_ref()
            .and_then(|latest| latest.trust.filter(|_| !typing));
        let time = room
            .latest
            .as_ref()
            .map(|latest| self.clock.label(latest.at_ms));
        let mut avatar = Avatar::new(room.title().to_owned())
            .seed(partner.cloned().unwrap_or_else(|| room.id.clone()))
            .place_on_phone(crate::avatar_motion_model::AvatarPlace::Chat)
            .image(picture)
            .presence_ring(theme.window)
            .size(px(PICTURE));
        if let Some(presence) = presence {
            avatar = avatar.presence(presence);
        }
        let avatar = if room.is_call_room && room.avatar_url.is_none() {
            let tone = if in_call > 0 {
                theme.success
            } else {
                theme.muted_foreground
            };
            tile(Icon::VolumeHigh, tone, theme.foreground.opacity(0.075)).into_any_element()
        } else {
            avatar.into_any_element()
        };
        let quiet = theme.muted_foreground;
        let first = h_flex()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(fs(16.))
                    .line_height(fs(20.))
                    .font_weight(if new {
                        FontWeight::BOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .child(room.title().to_owned()),
            )
            .children(time.map(|time| {
                div()
                    .flex_none()
                    .text_size(fs(12.))
                    .text_color(theme.muted_foreground)
                    .child(time)
            }));
        let second = h_flex()
            .gap(px(6.))
            .h(fs(20.))
            .children(trust_mark::sign("latest-trust".into(), warning, &theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(fs(14.))
                    .line_height(fs(19.))
                    .text_color(quiet)
                    .child(line),
            )
            .when(in_call > 0, |el| {
                el.child(live::live_badge(in_call, &theme))
            })
            .when(muted, |el| {
                el.child(icon(Icon::BellMute, px(13.)).color(faint(&theme)))
            })
            .map(|el| {
                if unread.highlights > 0 {
                    el.child(count_badge(
                        unread.highlights as usize,
                        theme.window,
                        &theme,
                    ))
                } else if new && !muted {
                    el.child(unread_dot(&theme))
                } else {
                    el
                }
            });
        h_flex()
            .id(gpui::ElementId::Name(room.id.clone().into()))
            .relative()
            .w_full()
            .items_center()
            .gap(px(12.))
            .pl(px(16.))
            .pr(px(14.))
            .py(px(10.))
            .when(muted, |el| el.opacity(MUTED))
            .child(avatar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(first)
                    .child(second),
            )
    }
}
