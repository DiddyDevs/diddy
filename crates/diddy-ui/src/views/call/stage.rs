use diddy_core::{CallParticipant, CallSessionView, CallStatus, UserRef, VideoSource};
use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, Window, canvas, div, px};

use super::clock::CallClock;
use super::layout::{self, GAP, Side};
use super::panel::{encryption_lock, signal_bars};
use super::stream_view::over_the_window;
use super::tile::{Tile, calling_screen, lone_voice};
use super::widgets::popover_title;
use super::{BarMenu, CallView, CallViewEvent, run_command};
use crate::avatar_motion_model::AvatarPlace;
use crate::call_state;
use crate::call_volume_model::Sound;
use crate::components::{Avatar, IconButton, Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::on_phone;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// Around the stage.
const PADDING: f32 = 16.;

/// Whom "Spotlight view" puts in front: a stream we watch, whoever speaks, or
/// the first of the others.
fn spotlight_key(session: &CallSessionView) -> Option<String> {
    let share = call_state::stage_shares(session)
        .into_iter()
        .find(|share| share.watched)
        .map(|share| format!("s:{}", share.member_id));
    let people = &session.participants;
    let others = || people.iter().filter(|p| !p.is_local);
    let person = others()
        .find(|p| p.speaking)
        .or_else(|| others().next())
        .or(people.first());
    share.or_else(|| person.map(|p| format!("p:{}", p.member_id)))
}

/// Nobody but us is in the call, and nobody is being rung.
fn alone(session: &CallSessionView) -> bool {
    session.status == CallStatus::Connected && session.participants.iter().all(|p| p.is_local)
}

impl CallView {
    pub(super) fn toggle_spotlight(&mut self, cx: &mut Context<Self>) {
        self.focus = if self.focus.is_some() {
            None
        } else {
            let session = self.state.read(cx).calls.session.as_ref();
            session.and_then(spotlight_key)
        };
        cx.notify();
    }

    fn silenced(user_id: &str, sound: Sound, cx: &App) -> bool {
        let volumes = &crate::settings::get(cx).call_volumes;
        volumes.of(user_id, sound).is_silent()
    }

    fn tiles(
        &mut self,
        room_id: &str,
        session: &CallSessionView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Tile> {
        let mut tiles = Vec::new();
        let alone = alone(session);
        for participant in &session.participants {
            let person = self.person(&participant.user_id);
            let camera = session.video.iter().find(|stream| {
                stream.member_id == participant.member_id && stream.source == VideoSource::Camera
            });
            let image = camera.and_then(|v| self.frame(&v.member_id, v.source, &v.slot, window));
            tiles.push(Tile {
                avatar_url: person.avatar_url,
                own: participant.is_local,
                connecting: !participant.connected && !participant.is_local,
                dictating: crate::agent_voice::shown(room_id, participant, cx),
                speaking: participant.speaking,
                muted: participant.mic_muted,
                deafened: participant.is_local && session.deafened,
                silenced: Self::silenced(&participant.user_id, Sound::Voice, cx),
                hand_raised: participant.hand_raised,
                reaction: participant.reaction.clone(),
                image,
                slot: camera.map(|v| v.slot.clone()),
                key_problem: participant.key_problem,
                note: alone.then(|| {
                    diddy_i18n::t!("Nobody else is here yet. Others see the call in the room.")
                        .to_owned()
                }),
                ..Tile::new(
                    format!("p:{}", participant.member_id),
                    participant.user_id.clone(),
                    person.name,
                )
            });
        }
        if let Some(stream) = call_state::local_preview(session, self.preview_hidden) {
            // A separate key keeps remote watch, volume and zoom controls off our preview.
            tiles.push(Tile {
                share: true,
                own: true,
                image: self.frame(&stream.member_id, stream.source, &stream.slot, window),
                slot: Some(stream.slot.clone()),
                ..Tile::new(
                    "local-preview".into(),
                    stream.user_id.clone(),
                    diddy_i18n::t!("Your screen").into(),
                )
            });
        }
        for share in call_state::stage_shares(session) {
            let person = self.person(&share.user_id);
            let video = session.video.iter().find(|stream| {
                share.watched
                    && stream.member_id == share.member_id
                    && stream.source == VideoSource::ScreenShare
            });
            let image = video.and_then(|v| self.frame(&v.member_id, v.source, &v.slot, window));
            tiles.push(Tile {
                share: true,
                silenced: Self::silenced(&share.user_id, Sound::Stream, cx),
                image,
                slot: video.map(|v| v.slot.clone()),
                offer: (!share.watched).then(|| call_state::share_offer(&person.name)),
                ..Tile::new(
                    format!("s:{}", share.member_id),
                    share.user_id,
                    call_state::share_label(&person.name),
                )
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
                avatar_url: super::room_picture(self.state.read(cx), room),
                waiting: true,
                note: Some(diddy_i18n::t!("Calling\u{2026}").into()),
                ..Tile::new(
                    "calling".into(),
                    room.dm_user_id.clone().unwrap_or_else(|| room.id.clone()),
                    room.title().to_owned(),
                )
            });
        }
        tiles
    }

    pub(super) fn watch_share(&mut self, member_id: String, watch: bool, cx: &mut Context<Self>) {
        // What one chose to watch comes to the front; a share we stop
        // watching has nothing to show large.
        let key = format!("s:{member_id}");
        if watch {
            self.focus = Some(key);
        } else if self.focus.as_deref() == Some(key.as_str()) {
            self.focus = None;
        }
        let state = self.state.clone();
        run_command(&state, cx, move |core| {
            core.watch_call_screen_share(member_id, watch)
        });
        cx.notify();
    }

    /// The line over the stage: is it encrypted, how good is the connection,
    /// for how long, and who is there.
    fn stage_header(
        &self,
        session: &CallSessionView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let people = distinct_people(session).len();
        let open = self.menu_is_open(&BarMenu::People);
        let reconnecting = session.status == CallStatus::Reconnecting;
        let hover = theme.list_hover;
        let people_button = focus::control(
            h_flex()
                .id("call-people")
                .relative()
                .h(fs(32.))
                .px(px(10.))
                .gap(px(6.))
                .rounded(radius::SMALL)
                .when(open, |el| el.bg(theme.list_active)),
            &theme,
        )
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("People in the call"), cx))
        .child(icon(Icon::User, px(16.)).filled(open))
        .child(people.to_string());
        let spotlight = self.focus.is_some();
        h_flex()
            .flex_none()
            .h(fs(40.))
            .px(px(PADDING))
            .gap(px(12.))
            .text_size(fs(font_size::BODY))
            .font_weight(FontWeight::MEDIUM)
            .child(encryption_lock(session, &theme))
            .child(signal_bars(session, &theme))
            .child(div().text_color(theme.muted_foreground).child(CallClock))
            .when(reconnecting, |el| {
                el.child(
                    div()
                        .text_color(theme.warning)
                        .child(diddy_i18n::t!("Reconnecting\u{2026}")),
                )
            })
            .child(div().flex_1())
            .child(self.opens(people_button, BarMenu::People, cx))
            .child(
                IconButton::new(
                    "call-spotlight",
                    Icon::Pin,
                    if spotlight {
                        diddy_i18n::t!("Back to the grid")
                    } else {
                        diddy_i18n::t!("Show one person large")
                    },
                )
                .active(spotlight)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_spotlight(cx))),
            )
    }

    /// Everybody in the call; a click opens their profile.
    pub(super) fn people_list(
        &self,
        session: &CallSessionView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let rows: Vec<_> = distinct_people(session)
            .into_iter()
            .enumerate()
            .map(|(index, participant)| {
                let person = self.person(&participant.user_id);
                let user = UserRef {
                    id: participant.user_id.clone(),
                    name: person.name.clone(),
                    avatar_url: person.avatar_url.clone(),
                };
                let hover = theme.list_hover;
                focus::control(
                    h_flex()
                        .id(("call-person", index))
                        .min_h(fs(40.))
                        .px(px(8.))
                        .gap(px(10.))
                        .rounded(radius::SMALL)
                        .text_size(fs(font_size::BODY)),
                    &theme,
                )
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .child(
                    Avatar::new(person.name.clone())
                        .seed(participant.user_id.clone())
                        .place(AvatarPlace::Calls)
                        .image(person.avatar_url)
                        .size(px(28.)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(if participant.is_local {
                            diddy_i18n::t!("{{name}} (you)", name = person.name)
                        } else {
                            person.name
                        }))
                        .children(participant.key_problem.map(|problem| {
                            div()
                                .truncate()
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.warning)
                                .child(call_state::key_problem_label(problem))
                        })),
                )
                .when(participant.hand_raised, |el| el.child("\u{270b}"))
                .when(participant.screen_sharing, |el| {
                    el.child(icon(Icon::ScreenShare, px(16.)).color(theme.muted_foreground))
                })
                .when(participant.mic_muted, |el| {
                    el.child(icon(Icon::MicMute, px(16.)).color(theme.danger))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_menu(cx);
                    cx.emit(CallViewEvent::OpenProfile(user.clone()));
                }))
            })
            .collect();
        v_flex()
            .child(popover_title(diddy_i18n::t!("In the call")))
            .child(
                v_flex()
                    .id("call-people-list")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }

    /// The size of the stage. It is known once the stage was drawn; until
    /// then the window gives an idea.
    fn stage_area(&self, window: &Window) -> (f32, f32) {
        self.stage_size.get().unwrap_or_else(|| {
            let window = window.viewport_size();
            (
                (f32::from(window.width) - 340.).max(200.),
                (f32::from(window.height) - 220.).max(160.),
            )
        })
    }

    /// Takes note of the size the stage gets, and draws once more if it is
    /// another one.
    fn stage_probe(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (known, view) = (self.stage_size.clone(), cx.weak_entity());
        canvas(
            move |bounds, _, cx| {
                let size = (bounds.size.width.into(), bounds.size.height.into());
                if known.replace(Some(size)) != Some(size) {
                    cx.defer(move |cx| {
                        view.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// All tiles in the same size.
    fn grid(&self, tiles: Vec<Tile>, area: (f32, f32), cx: &mut Context<Self>) -> AnyElement {
        let grid = layout::grid(tiles.len(), area.0, area.1);
        let mut rows = Vec::new();
        let mut tiles = tiles.into_iter().peekable();
        while tiles.peek().is_some() {
            let row: Vec<_> = tiles
                .by_ref()
                .take(grid.columns)
                .map(|tile| self.tile(tile, grid.tile, false, cx))
                .collect();
            rows.push(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .gap(px(GAP))
                    .children(row),
            );
        }
        v_flex()
            .id("call-grid")
            .size_full()
            .gap(px(GAP))
            .when(!grid.scrolls, |el| el.justify_center())
            .when(grid.scrolls, |el| el.overflow_y_scroll())
            .children(rows)
            .into_any_element()
    }

    /// One tile large, the others small beside it.
    fn spotlight(
        &self,
        focused: Tile,
        others: Vec<Tile>,
        large: bool,
        area: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if others.is_empty() {
            return self.tile(focused, area, large, cx);
        }
        let strip = layout::strip(area.0, area.1);
        let right = strip.side == Side::Right;
        let main = if right {
            (area.0 - strip.tile.0 - GAP, area.1)
        } else {
            (area.0, area.1 - strip.tile.1 - GAP)
        };
        let count = others.len() as f32;
        // Centred while they fit, else scrolled from the start.
        let fits = if right {
            count * (strip.tile.1 + GAP) - GAP <= area.1
        } else {
            count * (strip.tile.0 + GAP) - GAP <= area.0
        };
        let others: Vec<_> = others
            .into_iter()
            .map(|tile| self.tile(tile, strip.tile, false, cx))
            .collect();
        let strip = div()
            .id("call-strip")
            .flex()
            .flex_none()
            .gap(px(GAP))
            .when(fits, |el| el.justify_center())
            .map(|el| {
                if right {
                    el.flex_col()
                        .w(px(strip.tile.0))
                        .h_full()
                        .overflow_y_scroll()
                } else {
                    el.w_full().h(px(strip.tile.1)).overflow_x_scroll()
                }
            })
            .children(others);
        div()
            .size_full()
            .flex()
            .gap(px(GAP))
            .when(!right, |el| el.flex_col())
            .child(self.tile(focused, main, large, cx))
            .child(strip)
            .into_any_element()
    }

    pub(super) fn stage(
        &mut self,
        room_id: &str,
        session: CallSessionView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let area = self.stage_area(window);
        let mut tiles = self.tiles(room_id, &session, window, cx);
        if self
            .focus
            .as_deref()
            .is_some_and(|key| !tiles.iter().any(|tile| tile.key == key))
        {
            self.focus = None;
        }
        let fills = |key: &str| {
            tiles
                .iter()
                .any(|tile| tile.key == key && tile.fills_screen())
        };
        self.sync_stream_full_screen(fills, window);
        let large = self
            .stream
            .full_screen_key()
            .map(str::to_owned)
            .or_else(|| {
                self.focus
                    .clone()
                    .filter(|key| key.starts_with("s:") && fills(key))
            });
        self.stream.show(large.as_deref());
        // The tile on the whole screen is drawn over the window instead.
        let full_screen = self
            .stream
            .full_screen_key()
            .and_then(|key| tiles.iter().position(|tile| tile.key == key))
            .map(|index| tiles.remove(index))
            .map(|tile| {
                let size = window.viewport_size();
                let size: (f32, f32) = (size.width.into(), size.height.into());
                // The controls and what they have to say are behind the stream.
                let hint = self
                    .muted_talk_toast(&session, size.0, cx)
                    .map(|hint| hint.bottom(crate::views::phone::home_indicator().max(px(16.))));
                let content = div()
                    .relative()
                    .size_full()
                    .child(self.tile(tile, size, true, cx))
                    .children(hint);
                over_the_window(content.into_any_element(), window)
            });
        let ringing_alone = call_state::rings_out_alone(&session);
        let calling = ringing_alone
            .then(|| {
                tiles
                    .iter()
                    .position(|tile| tile.waiting)
                    .map(|index| tiles.remove(index))
            })
            .flatten();
        let focused = self
            .focus
            .as_ref()
            .and_then(|key| tiles.iter().position(|tile| tile.key == *key))
            .map(|index| tiles.remove(index));
        let lone_voice = (on_phone(cx) && focused.is_none())
            .then(|| lone_voice(&tiles))
            .flatten();
        let stage = if let Some(calling) = calling {
            // Our own camera, if it is on, stays small below the person we call.
            let own = tiles.into_iter().find(|tile| tile.image.is_some());
            v_flex()
                .size_full()
                .items_center()
                .gap(px(GAP))
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .min_h_0()
                        .child(calling_screen(&calling, &theme)),
                )
                .children(own.map(|own| self.tile(own, (210., 118.), false, cx)))
                .into_any_element()
        } else if let Some(person) = lone_voice {
            self.phone_person(&tiles[person], cx)
        } else if let Some(focused) = focused {
            let large = large.as_deref() == Some(focused.key.as_str());
            self.spotlight(focused, tiles, large, area, cx)
        } else if tiles.is_empty() {
            div().into_any_element()
        } else {
            self.grid(tiles, area, cx)
        };
        let plugin = self.plugin_panel(window, cx);
        // The phone bar spans the screen, including the padding outside the measured tiles.
        let bar_width = if on_phone(cx) {
            self.stage_size.get().map_or_else(
                || f32::from(window.viewport_size().width),
                |(w, _)| w + 2. * PADDING,
            )
        } else {
            area.0
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .when(!ringing_alone && !on_phone(cx), |el| {
                el.child(self.stage_header(&session, cx))
            })
            .children(plugin)
            .child(
                div().flex_1().min_h_0().px(px(PADDING)).pb(px(8.)).child(
                    div()
                        .relative()
                        .size_full()
                        .child(self.stage_probe(cx))
                        .child(stage),
                ),
            )
            .child(self.controls(&session, bar_width, window, cx))
            .children(full_screen)
            .into_any_element()
    }
}

/// One entry per person, however many devices they are in the call with.
pub(super) fn distinct_people(session: &CallSessionView) -> Vec<&CallParticipant> {
    let mut seen = std::collections::HashSet::new();
    session
        .participants
        .iter()
        .filter(|p| seen.insert(p.user_id.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call_state::tests::{person, session};

    fn with(people: Vec<CallParticipant>) -> CallSessionView {
        let mut session = session("!a:x", CallStatus::Connected);
        session.participants = people;
        session
    }

    #[test]
    fn the_spotlight_prefers_who_speaks_among_the_others() {
        let mut call = with(vec![
            person("@me:x", true),
            person("@mia:x", false),
            person("@noah:x", false),
        ]);
        let key = |call: &CallSessionView, index: usize| {
            Some(format!("p:{}", call.participants[index].member_id))
        };
        assert_eq!(spotlight_key(&call), key(&call, 1));
        call.participants[2].speaking = true;
        assert_eq!(spotlight_key(&call), key(&call, 2));
        call.participants.truncate(1);
        assert_eq!(spotlight_key(&call), key(&call, 0));
    }

    #[test]
    fn a_ring_is_not_being_alone() {
        let mut call = with(vec![person("@me:x", true)]);
        assert!(alone(&call));
        call.status = CallStatus::Ringing;
        assert!(!alone(&call));
        let both = with(vec![person("@me:x", true), person("@mia:x", false)]);
        assert!(!alone(&both));
    }

    #[test]
    fn a_person_on_two_devices_counts_once() {
        let call = with(vec![person("@mia:x", false), person("@mia:x", false)]);
        assert_eq!(distinct_people(&call).len(), 1);
    }
}
