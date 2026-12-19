//! Calls in the room list: the "N Live" badge on a room with a call and the
//! people in it, one row each under the room, as in the previous client
//! (`RoomNavItem.tsx`, `CallMemberList.tsx`).

use std::collections::HashSet;

use diddy_core::{CallSessionView, CallStatus, UserRef};
use gpui::prelude::*;
use gpui::{BoxShadow, EventEmitter, FontWeight, SharedString, div, point, px};

use super::Sidebar;
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{Theme, font_size, radius};

/// What the room list asks of the views around it.
pub enum SidebarEvent {
    /// Show the profile card of somebody in a call.
    OpenProfile(UserRef),
}

impl EventEmitter<SidebarEvent> for Sidebar {}

/// Somebody in a room's call, as its row under the room shows them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallPerson {
    pub user_id: String,
    /// Talking right now: an accent ring around the avatar.
    pub speaking: bool,
    /// Their microphone is off.
    pub muted: bool,
    /// Their sound is off; only known for ourselves, Matrix does not carry
    /// it for the others.
    pub deafened: bool,
}

/// The people in the call of `room_id`, each once, in the order the room's
/// call lists them. Speaking and mute states are only known for the call we
/// are in, which also adds anybody it already sees that the room's call
/// does not list yet. `own_user_id` gets our own switches.
pub fn call_people(
    listed: &[String],
    session: Option<&CallSessionView>,
    room_id: &str,
    own_user_id: &str,
) -> Vec<CallPerson> {
    let session = session.filter(|session| {
        session.room_id == room_id && !matches!(session.status, CallStatus::Ended(_))
    });
    let in_session = session
        .into_iter()
        .flat_map(|session| session.participants.iter().map(|p| &p.user_id));
    let mut seen = HashSet::new();
    let users: Vec<&String> = listed
        .iter()
        .chain(in_session)
        .filter(|user_id| seen.insert(user_id.as_str()))
        .collect();
    users
        .into_iter()
        .map(|user_id| {
            let Some(session) = session else {
                return CallPerson {
                    user_id: user_id.clone(),
                    ..CallPerson::default()
                };
            };
            let devices: Vec<_> = session
                .participants
                .iter()
                .filter(|p| &p.user_id == user_id)
                .collect();
            let own = user_id == own_user_id;
            CallPerson {
                user_id: user_id.clone(),
                speaking: devices.iter().any(|p| p.speaking),
                // Muted only when no device of theirs has a microphone on.
                muted: if own {
                    session.muted
                } else {
                    !devices.is_empty() && devices.iter().all(|p| p.mic_muted)
                },
                deafened: own && session.deafened,
            }
        })
        .collect()
}

/// The badge of a room with a call: how many people are in it.
pub fn live_label(people: usize) -> String {
    format!("{people} Live")
}

/// The red "N Live" badge (folds `Badge` 400, `Critical`, solid).
pub(super) fn live_badge(people: usize, theme: &Theme) -> impl IntoElement + use<> {
    h_flex()
        .h(px(16.))
        .min_w(px(16.))
        .px(px(4.))
        .flex_none()
        .justify_center()
        .rounded_full()
        .bg(theme.danger)
        .text_color(theme.danger_foreground)
        .text_size(px(font_size::CAPTION2))
        .font_weight(FontWeight::SEMIBOLD)
        .child(live_label(people))
}

impl Sidebar {
    /// The people in the call of `room_id`, for its badge and rows.
    pub(super) fn call_people_in(&self, room_id: &str, cx: &gpui::App) -> Vec<CallPerson> {
        let state = self.state.read(cx);
        call_people(
            state.calls.participants_in(room_id),
            state.calls.session.as_ref(),
            room_id,
            &own_user_id(state),
        )
    }

    /// One 28 px row per person, set in past the room's icon; a click opens
    /// their profile card.
    pub(super) fn render_call_people(
        &self,
        room_id: &str,
        people: &[CallPerson],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let rows: Vec<_> = people
            .iter()
            .map(|person| {
                // Asked for at most once a while; arrives as a profile event.
                self.state
                    .update(cx, |state, cx| state.ensure_profile(&person.user_id, cx));
                let profile = self.state.read(cx).profile(&person.user_id);
                let user = UserRef {
                    id: person.user_id.clone(),
                    name: profile.map_or_else(
                        || local_part(&person.user_id).to_owned(),
                        |profile| profile.name().to_owned(),
                    ),
                    avatar_url: profile.and_then(|profile| profile.avatar_url.clone()),
                };
                self.render_call_person(room_id, person, user, theme, cx)
                    .into_any_element()
            })
            .collect();
        v_flex()
            .flex_none()
            .gap(px(1.))
            .pt(px(2.))
            .pb(px(4.))
            .pl(px(28.))
            .pr(px(4.))
            .children(rows)
    }

    fn render_call_person(
        &self,
        room_id: &str,
        person: &CallPerson,
        user: UserRef,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let group = SharedString::from(format!("call-person-{room_id}-{}", person.user_id));
        let hover = theme.list_hover;
        let ring = theme.primary;
        let avatar = div()
            .flex_none()
            .rounded_full()
            .when(person.speaking, |el| {
                el.shadow(vec![BoxShadow {
                    color: ring,
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(2.),
                    inset: false,
                }])
            })
            .child(
                Avatar::new(user.name.clone())
                    .seed(user.id.clone())
                    .place(crate::avatar_motion_model::AvatarPlace::Calls)
                    .image(user.avatar_url.clone())
                    .person()
                    .size(px(24.)),
            );
        let name = user.name.clone();
        let mute_icon = |glyph: Icon| icon(glyph, px(18.)).filled(true).color(theme.danger);
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(28.))
            .min_w_0()
            .px(px(8.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .text_color(theme.foreground)
            .hover(move |el| el.bg(hover))
            .child(avatar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(font_size::BODY))
                    .font_weight(FontWeight::NORMAL)
                    .opacity(0.85)
                    .group_hover(group, |el| el.opacity(1.))
                    .child(name),
            )
            .when(person.muted || person.deafened, |el| {
                el.child(
                    h_flex()
                        .flex_none()
                        .gap(px(4.))
                        .when(person.muted, |el| el.child(mute_icon(Icon::MicMute)))
                        .when(person.deafened, |el| {
                            el.child(mute_icon(Icon::HeadphoneMute))
                        }),
                )
            })
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(SidebarEvent::OpenProfile(user.clone()));
            }))
    }
}

fn own_user_id(state: &AppState) -> String {
    match &state.session {
        diddy_core::SessionState::LoggedIn { user_id, .. } => user_id.clone(),
        _ => String::new(),
    }
}

/// The part of a Matrix ID before the colon, without the `@`: the name until
/// the profile has loaded.
fn local_part(user_id: &str) -> &str {
    let id = user_id.strip_prefix('@').unwrap_or(user_id);
    id.split(':').next().unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use diddy_core::CallParticipant;

    use super::*;

    fn participant(user_id: &str, speaking: bool, mic_muted: bool) -> CallParticipant {
        CallParticipant {
            member_id: format!("{user_id}/device"),
            user_id: user_id.into(),
            device_id: None,
            is_local: false,
            connected: true,
            speaking,
            mic_muted,
            camera_on: false,
            screen_sharing: false,
            hand_raised: false,
            key_problem: None,
        }
    }

    fn session(room_id: &str, participants: Vec<CallParticipant>) -> CallSessionView {
        CallSessionView {
            room_id: room_id.into(),
            status: CallStatus::Connected,
            muted: true,
            deafened: true,
            camera_on: false,
            screen_sharing: false,
            system_sound: Default::default(),
            watching: Default::default(),
            encrypted: true,
            participants,
            video: Vec::new(),
            notice: None,
            mic_problem: None,
            missing_keys: 0,
            unverified_device: false,
            ping_ms: None,
        }
    }

    fn users(people: &[CallPerson]) -> Vec<&str> {
        people.iter().map(|p| p.user_id.as_str()).collect()
    }

    #[test]
    fn people_of_another_rooms_call_have_no_audio_state() {
        let listed = ["@a:x".to_owned(), "@b:x".to_owned(), "@a:x".to_owned()];
        let elsewhere = session("!other:x", vec![participant("@a:x", true, true)]);
        let people = call_people(&listed, Some(&elsewhere), "!room:x", "@me:x");
        assert_eq!(users(&people), ["@a:x", "@b:x"]);
        assert!(
            people
                .iter()
                .all(|p| !p.speaking && !p.muted && !p.deafened)
        );
        assert!(call_people(&[], None, "!room:x", "@me:x").is_empty());
    }

    #[test]
    fn our_call_adds_speaking_and_mute_states() {
        let listed = ["@a:x".to_owned(), "@me:x".to_owned()];
        let ours = session(
            "!room:x",
            vec![
                participant("@me:x", false, false),
                participant("@a:x", true, true),
                // A second device of @a with the microphone on.
                participant("@a:x", false, false),
                participant("@new:x", false, true),
            ],
        );
        let people = call_people(&listed, Some(&ours), "!room:x", "@me:x");
        assert_eq!(users(&people), ["@a:x", "@me:x", "@new:x"]);
        assert!(people[0].speaking && !people[0].muted && !people[0].deafened);
        // Our own switches come from the session, deafen included.
        assert!(people[1].muted && people[1].deafened);
        assert!(people[2].muted && !people[2].deafened);
    }

    #[test]
    fn an_ended_call_says_nothing_about_audio() {
        let mut ended = session("!room:x", vec![participant("@a:x", true, true)]);
        ended.status = CallStatus::Ended(None);
        let people = call_people(&["@a:x".to_owned()], Some(&ended), "!room:x", "@me:x");
        assert_eq!(
            people,
            [CallPerson {
                user_id: "@a:x".into(),
                ..CallPerson::default()
            }]
        );
    }

    #[test]
    fn live_badge_counts_people() {
        assert_eq!(live_label(1), "1 Live");
        assert_eq!(live_label(12), "12 Live");
        assert_eq!(local_part("@anna:example.org"), "anna");
    }
}
