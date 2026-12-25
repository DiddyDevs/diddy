//! The call screen of a phone: its bar, and what it shows before one is in the call. Calm like
//! the calls of the system: who it is, large, and a few round buttons.

use diddy_core::settings::CallDeviceKind;
use diddy_core::{CallSessionView, CallStatus};
use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, SharedString, div, px};

use super::clock::CallClock;
use super::panel::status_label;
use super::prescreen::problem_card;
use super::stage::distinct_people;
use super::tile::{Tile, plate_icons, plate_text};
use super::words::{Problem, people_line};
use super::{BarMenu, CallView};
use crate::avatar_motion_model::AvatarPlace;
use crate::call_state::{CallLock, rings_out_alone};
use crate::components::press::rounded_press_mark;
use crate::components::{Avatar, Button, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::state::on_phone;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::phone;

/// The picture of the room before one is in its call.
const PICTURE: f32 = 112.;

struct Room {
    name: String,
    picture: Option<String>,
    seed: String,
    direct: bool,
}

impl CallView {
    fn phone_call_room(&self, cx: &Context<Self>) -> Option<Room> {
        let state = self.state.read(cx);
        let room = state.rooms.iter().find(|room| room.id == self.room)?;
        let partner = room.dm_user_id.as_deref().filter(|_| room.is_direct);
        Some(Room {
            name: room.title().to_owned(),
            picture: super::room_picture(state, room),
            seed: partner.unwrap_or(&room.id).to_owned(),
            direct: partner.is_some(),
        })
    }

    /// Down to the chat or list below, whose call it is and how it is going, and to its messages.
    /// Before the call the screen says who it is itself.
    pub(super) fn phone_bar(
        &mut self,
        on_stage: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !on_phone(cx) {
            return None;
        }
        let theme = cx.theme().clone();
        let session = self.state.read(cx).calls.session.clone();
        let middle = session
            // While it rings the name is large in the middle.
            .filter(|session| on_stage && !rings_out_alone(session))
            .zip(self.phone_call_room(cx))
            .map(|(session, room)| self.phone_title(&session, room.name, cx));
        let round = |id: &'static str, glyph: Icon, label: &'static str| {
            h_flex()
                .id(id)
                .relative()
                .flex_none()
                .size(px(TOUCH_TARGET))
                .mx(px(4.))
                .justify_center()
                .aria_label(label)
                .child(
                    h_flex()
                        .size(px(36.))
                        .justify_center()
                        .rounded_full()
                        .bg(theme.secondary)
                        .child(icon(glyph, px(20.)).filled(true)),
                )
                .child(rounded_press_mark(
                    px(TOUCH_TARGET / 2.),
                    theme.ghost_active,
                ))
        };
        let minimise = diddy_i18n::t!("Minimise call");
        let down = phone::glass::Button::new("call-minimise", Icon::ChevronBottom, minimise)
            .render(window, cx, phone::go_back)
            .unwrap_or_else(|| {
                round("call-minimise", Icon::ChevronBottom, minimise)
                    .on_click(|_, window, cx| phone::go_back(window, cx))
                    .into_any_element()
            });
        let this = cx.weak_entity();
        let show = |this: &mut Self, cx: &mut Context<Self>| {
            this.state
                .update(cx, |state, cx| state.show_chat_of_call(cx))
        };
        let open = diddy_i18n::t!("Open Chat");
        let chat = phone::glass::Button::new("call-to-chat", Icon::Message, open)
            .render(window, cx, move |_, cx| {
                this.update(cx, show).ok();
            })
            .unwrap_or_else(|| {
                round("call-to-chat", Icon::Message, open)
                    .on_click(cx.listener(move |this, _, _, cx| show(this, cx)))
                    .into_any_element()
            });
        let bar = phone::bar(theme.background, &theme)
            .px(px(12.))
            .child(down)
            .child(div().flex_1().min_w_0().children(middle))
            .child(chat);
        Some(bar.into_any_element())
    }

    /// A call with one person and without pictures: only who it is, large. A ring says that they
    /// speak.
    pub(super) fn phone_person(&self, tile: &Tile, cx: &mut Context<Self>) -> AnyElement {
        const PERSON: f32 = 168.;
        let theme = cx.theme().clone();
        let line = if tile.connecting || tile.muted || tile.key_problem.is_some() {
            Some(plate_text(tile))
        } else {
            None
        };
        let menu = self.tile_user(tile);
        v_flex()
            .id("call-person")
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(20.))
            .child(
                div()
                    .p(px(5.))
                    .rounded_full()
                    .border_3()
                    .border_color(if tile.speaking {
                        theme.success
                    } else {
                        gpui::transparent_black()
                    })
                    .child(
                        Avatar::new(tile.name.clone())
                            .seed(tile.user_id.clone())
                            .place(AvatarPlace::Calls)
                            .image(tile.avatar_url.clone())
                            .size(px(PERSON)),
                    ),
            )
            // Kept free, so that the picture stays where it is.
            .child(
                h_flex()
                    .h(px(20.))
                    .gap(px(6.))
                    .text_size(px(15.))
                    .text_color(theme.muted_foreground)
                    .children(line.map(|line| {
                        h_flex()
                            .gap(px(6.))
                            .children(
                                plate_icons(tile)
                                    .into_iter()
                                    .map(|(glyph, _)| icon(glyph, px(16.)).filled(true)),
                            )
                            .child(line)
                    })),
            )
            .when_some(menu, |el, (user, member, sound)| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.user_menu =
                            Some((event.position, user.clone(), member.clone(), sound));
                        cx.notify();
                    }),
                )
            })
            .into_any_element()
    }

    fn phone_title(
        &self,
        session: &CallSessionView,
        name: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let lock = CallLock::of(session);
        let (glyph, lock_color) = match lock {
            CallLock::NotEncrypted => (Icon::Warning, theme.muted_foreground),
            CallLock::Encrypted => (Icon::Lock, theme.muted_foreground),
            CallLock::KeysMissing(_) => (Icon::Lock, theme.warning),
            CallLock::KeysRefused { .. } => (Icon::Lock, theme.danger),
        };
        let people = distinct_people(session).len();
        let status = match status_label(&session.status) {
            Some(waits) => div().child(waits).into_any_element(),
            None => CallClock.into_any_element(),
        };
        let color = if session.status == CallStatus::Reconnecting {
            theme.warning
        } else {
            theme.muted_foreground
        };
        let title = v_flex()
            .id("call-title")
            .relative()
            .w_full()
            .h(px(TOUCH_TARGET))
            .items_center()
            .justify_center()
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(px(17.))
                    .line_height(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(
                h_flex()
                    .gap(px(5.))
                    .text_size(px(13.))
                    .line_height(px(16.))
                    .text_color(color)
                    .child(icon(glyph, px(12.)).filled(true).color(lock_color))
                    .child(status)
                    .when(people > 2, |el| {
                        el.child("\u{b7}")
                            .child(icon(Icon::User, px(12.)).filled(true))
                            .child(people.to_string())
                    }),
            )
            .child(rounded_press_mark(px(12.), theme.ghost_active));
        self.opens(title, BarMenu::People, cx).into_any_element()
    }

    /// Who one is about to call or join, the three switches, and the button at the thumb. Without
    /// `join` it is pressed already.
    #[expect(clippy::too_many_arguments)]
    pub(super) fn phone_prescreen(
        &self,
        room_id: &str,
        users: &[String],
        problem: Option<Problem>,
        hint: Option<gpui::Div>,
        dismiss: Option<Button>,
        join: Option<Button>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let names: Vec<_> = users
            .iter()
            .take(2)
            .map(|user| self.person(user).name)
            .collect();
        let line: SharedString = match people_line(&names, users.len()) {
            _ if join.is_none() => diddy_i18n::t!("Connecting\u{2026}").into(),
            Some(line) => line.into(),
            None => diddy_i18n::t!("Nobody is in the call yet.").into(),
        };
        let who = self.phone_call_room(cx).map(|room| {
            v_flex()
                .w_full()
                .items_center()
                .gap(px(6.))
                .child(
                    Avatar::new(room.name.clone())
                        .seed(room.seed)
                        .place(AvatarPlace::Calls)
                        .image(room.picture)
                        .size(px(PICTURE))
                        .when(!room.direct, |avatar| avatar.radius(radius::SHEET)),
                )
                .child(
                    div()
                        .max_w_full()
                        .mt(px(14.))
                        .truncate()
                        .text_size(fs(font_size::TITLE1))
                        .line_height(fs(32.))
                        .font_weight(FontWeight::BOLD)
                        .child(room.name),
                )
                .child(
                    div()
                        .text_center()
                        .text_size(fs(15.))
                        .line_height(fs(20.))
                        .text_color(theme.muted_foreground)
                        .child(line),
                )
        });
        // On the way in there is nothing left to choose.
        let ready = problem.is_none() && join.is_some();
        let check = (ready && self.state.read(cx).calls.prefs.microphone)
            .then(|| self.phone_mic_check(room_id, cx));
        v_flex()
            .flex_1()
            .min_h_0()
            .px(px(24.))
            .pb(phone::home_indicator().max(px(16.)) + px(8.))
            .gap(px(20.))
            .child(
                v_flex()
                    .id("call-prescreen")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .justify_center()
                    .gap(px(28.))
                    .children(who)
                    .children(problem.map(|problem| problem_card(&problem, &theme))),
            )
            .children(hint)
            .children(check)
            .when(ready, |el| el.child(self.phone_switches(cx)))
            .child(
                v_flex()
                    .w_full()
                    .items_stretch()
                    .gap(px(12.))
                    .children(join)
                    .children(dismiss),
            )
            .into_any_element()
    }

    fn phone_mic_check(&self, room_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let check = self.mic_check.as_ref().map(|(_, check)| check.clone());
        v_flex()
            .items_center()
            .gap(px(8.))
            .children(check)
            .child(self.mic_check_button(room_id, cx))
            .into_any_element()
    }

    fn phone_switches(&self, cx: &mut Context<Self>) -> AnyElement {
        let [mic, sound, camera] = [
            CallDeviceKind::Microphone,
            CallDeviceKind::Speakers,
            CallDeviceKind::Camera,
        ]
        .map(|kind| self.join_switch(kind, cx));
        h_flex()
            .w_full()
            .justify_center()
            .gap(px(28.))
            .child(mic)
            .child(sound)
            .child(camera)
            .into_any_element()
    }
}
