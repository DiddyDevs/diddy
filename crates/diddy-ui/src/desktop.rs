use diddy_core::{RoomSummary, SessionState};
use gpui::{App, SystemNotification, SystemNotificationAction};

use crate::rail::{RailSelection, Unread};
use crate::{APP_ID, AppState, show_main_window};

pub(crate) fn init(cx: &mut App) {
    cx.set_app_identity(APP_ID, "Diddy");
    cx.on_system_notification_response(|response, cx| {
        let state = AppState::global(cx);
        if response.tag.as_ref() == INVITES_TAG {
            let app = state.read(cx);
            if matches!(app.session, SessionState::LoggedIn { .. }) && !app.invites.is_empty() {
                state.update(cx, |state, cx| {
                    state.select_rail(RailSelection::Invites, cx)
                });
            }
            show_main_window(cx);
            return;
        }
        let room_id = response.tag.to_string();
        let app = state.read(cx);
        if matches!(app.session, SessionState::LoggedIn { .. })
            && !app.session_expired
            && app.rooms.iter().any(|room| room.id == room_id)
        {
            state.update(cx, |state, cx| state.select_room(room_id, cx));
            show_main_window(cx);
        }
    });
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            AppState::global(cx).update(cx, |state, _| state.set_window_focused(false));
        }
    })
    .detach();
}

pub(crate) fn show_notification(room_id: String, title: String, body: String, cx: &App) {
    // Freedesktop notification daemons may interpret markup in the body.
    #[cfg(target_os = "linux")]
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");

    cx.show_system_notification(SystemNotification {
        // Where supported, replace the previous notification for this room.
        tag: room_id.into(),
        title: title.into(),
        body: body.into(),
        actions: vec![SystemNotificationAction {
            id: "open-room".into(),
            label: "Open room".into(),
        }],
    });
}

/// Tag of the notification about new invitations; room ids start with `!`,
/// so it never names a room.
const INVITES_TAG: &str = "invites";

/// Tells about new invitations; clicking it opens them. A newer one replaces
/// it, as in the previous client.
pub(crate) fn show_invite_notification(title: String, body: String, cx: &App) {
    cx.show_system_notification(SystemNotification {
        tag: INVITES_TAG.into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    });
}

pub(crate) fn dismiss_invite_notification(cx: &App) {
    cx.dismiss_system_notification(INVITES_TAG).detach();
}

pub(crate) fn unread_total(rooms: &[RoomSummary]) -> u64 {
    rooms.iter().fold(0u64, |total, room| {
        // Highlights already belong to the notification count.
        total.saturating_add(Unread::of(room).notifications)
    })
}

pub(crate) fn window_title(unread: u64) -> String {
    if unread == 0 {
        "Diddy".into()
    } else {
        format!("({unread}) Diddy")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(notifications: u64, highlights: u64) -> RoomSummary {
        RoomSummary {
            id: String::new(),
            name: String::new(),
            is_direct: false,
            unread_notifications: notifications,
            unread_highlights: highlights,
            recency: None,
            ..Default::default()
        }
    }

    #[test]
    fn totals_count_highlights_once() {
        assert_eq!(unread_total(&[]), 0);
        assert_eq!(unread_total(&[room(2, 1), room(4, 2)]), 6);
        assert_eq!(unread_total(&[room(u64::MAX, 1), room(1, 0)]), u64::MAX);
    }

    #[test]
    fn muted_rooms_add_only_their_mentions_to_the_total() {
        let muted = |notifications, highlights| RoomSummary {
            notification_level: diddy_core::NotificationLevel::Mute,
            ..room(notifications, highlights)
        };
        assert_eq!(unread_total(&[muted(7, 0), muted(5, 2), room(1, 0)]), 3);
    }

    #[test]
    fn title_only_shows_nonzero_count() {
        assert_eq!(window_title(0), "Diddy");
        assert_eq!(window_title(6), "(6) Diddy");
    }
}
