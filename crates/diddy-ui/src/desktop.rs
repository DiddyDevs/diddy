use diddy_core::settings::NotificationContent;
use diddy_core::{RoomSummary, SessionState};
use gpui::{App, SystemNotification, SystemNotificationAction};

use crate::rail::Unread;
use crate::state::Page;
use crate::{APP_ID, AppState, show_main_window};

pub(crate) fn init(cx: &mut App) {
    cx.set_app_identity(APP_ID, "Diddy");
    #[cfg(target_os = "linux")]
    crate::linux_notifications::init(open_from_notification, cx);
    cx.on_system_notification_response(|response, cx| {
        open_from_notification(response.tag.as_ref(), cx);
    });
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            AppState::global(cx).update(cx, |state, _| state.set_window_focused(false));
        }
    })
    .detach();
}

/// A click on the notification with `tag`: opens what it is about.
fn open_from_notification(tag: &str, cx: &mut App) {
    let state = AppState::global(cx);
    let (account, target) = parse_tag(tag);
    if let Some(account) = account
        && account != state.read(cx).core().account_id()
    {
        // An account in the background: open it there (#67).
        let running = state
            .read(cx)
            .background_accounts()
            .iter()
            .any(|running| running.account_id() == account);
        if running {
            let room_id = (target != INVITES_TAG).then(|| target.to_owned());
            let account = account.to_owned();
            state.update(cx, |state, cx| state.open_account_at(account, room_id, cx));
            show_main_window(cx);
        }
        return;
    }
    if target == INVITES_TAG {
        let app = state.read(cx);
        if matches!(app.session, SessionState::LoggedIn { .. }) {
            state.update(cx, |state, cx| state.open_inbox(Page::Invites, cx));
        }
        show_main_window(cx);
        return;
    }
    let room_id = target.to_owned();
    let app = state.read(cx);
    if matches!(app.session, SessionState::LoggedIn { .. })
        && !app.session_expired
        && app.rooms.iter().any(|room| room.id == room_id)
    {
        state.update(cx, |state, cx| state.select_room(room_id, cx));
        show_main_window(cx);
    }
}

/// Hands a notification to the system.
fn post(notification: SystemNotification, cx: &App) {
    // GPUI cannot withdraw on Linux, so those are posted here.
    #[cfg(target_os = "linux")]
    crate::linux_notifications::show("Diddy", notification, cx);
    #[cfg(not(target_os = "linux"))]
    cx.show_system_notification(notification);
}

/// Takes back the system notification with `tag`, if it is still there.
pub(crate) fn withdraw_notification(tag: &str, cx: &App) {
    #[cfg(target_os = "linux")]
    crate::linux_notifications::withdraw(tag, cx);
    #[cfg(not(target_os = "linux"))]
    cx.dismiss_system_notification(tag).detach();
}

/// The tag of a notification about `target` (a room id or [`INVITES_TAG`])
/// of the account `account_id`, so a click can tell which account it
/// belongs to. Account ids never contain a slash.
pub(crate) fn notification_tag(account_id: &str, target: &str) -> String {
    format!("{account_id}/{target}")
}

/// The account and target of a tag made by [`notification_tag`]; a tag
/// without an account names a target of the account on screen.
pub(crate) fn parse_tag(tag: &str) -> (Option<&str>, &str) {
    match tag.split_once('/') {
        Some((account, target)) => (Some(account), target),
        None => (None, tag),
    }
}

/// The title of a notification from an account in the background, which
/// names that account (#67), unless the notification content setting asks
/// for no names at all.
pub(crate) fn naming_account(content: NotificationContent, title: &str, account: &str) -> String {
    match content {
        NotificationContent::Minimal => title.to_owned(),
        _ => format!("{title} · {account}"),
    }
}

/// The body of a Freedesktop notification, with the characters of its
/// markup escaped so a message cannot format (or break) the notification.
#[cfg(any(target_os = "linux", test))]
fn escape_body_markup(body: &str) -> String {
    body.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn show_notification(
    account_id: &str,
    room_id: String,
    title: String,
    body: String,
    cx: &App,
) {
    // Freedesktop notification daemons may interpret markup in the body.
    // The title (summary) is plain text in the specification and is passed
    // as it is: escaped, a sender called "Tom & Jerry" would read "Tom &amp;
    // Jerry" on daemons that follow it, such as Plasma. Chromium, and with it
    // the previous client, does the same.
    #[cfg(target_os = "linux")]
    let body = escape_body_markup(&body);

    let notification = SystemNotification {
        // Replaces the previous notification for this room.
        tag: notification_tag(account_id, &room_id).into(),
        title: title.into(),
        body: body.into(),
        actions: vec![SystemNotificationAction {
            id: "open-room".into(),
            label: "Open room".into(),
        }],
    };
    post(notification, cx);
}

/// Target of the notification about new invitations; room ids start with
/// `!`, so it never names a room.
const INVITES_TAG: &str = "invites";

/// Tells about new invitations of the account `account_id`; clicking it
/// opens them. A newer one replaces it, as in the previous client.
pub(crate) fn show_invite_notification(account_id: &str, title: String, body: String, cx: &App) {
    let notification = SystemNotification {
        tag: notification_tag(account_id, INVITES_TAG).into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    };
    post(notification, cx);
}

pub(crate) fn dismiss_invite_notification(account_id: &str, cx: &App) {
    withdraw_notification(&notification_tag(account_id, INVITES_TAG), cx);
}

pub(crate) fn unread_total(rooms: &[RoomSummary]) -> u64 {
    rooms.iter().fold(0u64, |total, room| {
        // Highlights already belong to the notification count.
        total.saturating_add(Unread::of(room).notifications)
    })
}

/// The window title: "Diddy", the open room and the selected space in front
/// of it with "Dynamic Page Title" ("Lounge – Friends – Diddy", as in the
/// previous client), and the unread count first ("(6) Diddy"). Empty names are
/// left out.
pub(crate) fn window_title(unread: u64, room: Option<&str>, space: Option<&str>) -> String {
    let mut title = [room, space]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .chain(["Diddy"])
        .collect::<Vec<_>>()
        .join(" – ");
    if unread > 0 {
        title = format!("({unread}) {title}");
    }
    title
}

/// The window title for how things are now; see [`window_title`].
pub(crate) fn current_window_title(cx: &App) -> String {
    let state = AppState::global(cx).read(cx);
    let (room, space) = if crate::settings::current(cx).dynamic_page_title {
        (state.shown_room_name(), state.selected_space_name())
    } else {
        (None, None)
    };
    window_title(state.unread_total(), room, space)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_bodies_cannot_carry_markup() {
        assert_eq!(
            escape_body_markup("<b>Tom & Jerry</b>"),
            "&lt;b&gt;Tom &amp; Jerry&lt;/b&gt;"
        );
    }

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
    fn tags_name_the_account_and_the_target() {
        let tag = notification_tag("main", "!room/with:slash");
        assert_eq!(parse_tag(&tag), (Some("main"), "!room/with:slash"));
        let tag = notification_tag("0123456789abcdef0123456789abcdef", INVITES_TAG);
        assert_eq!(
            parse_tag(&tag),
            (Some("0123456789abcdef0123456789abcdef"), INVITES_TAG)
        );
        assert_eq!(parse_tag("!room:x"), (None, "!room:x"));
    }

    #[test]
    fn background_notifications_name_the_account() {
        assert_eq!(
            naming_account(NotificationContent::Full, "Alice", "@me:example.org"),
            "Alice · @me:example.org"
        );
        assert_eq!(
            naming_account(
                NotificationContent::SenderAndRoom,
                "Alice",
                "@me:example.org"
            ),
            "Alice · @me:example.org"
        );
    }

    #[test]
    fn the_lowest_content_level_leaves_the_account_out() {
        assert_eq!(
            naming_account(NotificationContent::Minimal, "Diddy", "@me:example.org"),
            "Diddy"
        );
    }

    #[test]
    fn title_only_shows_nonzero_count() {
        assert_eq!(window_title(0, None, None), "Diddy");
        assert_eq!(window_title(6, None, None), "(6) Diddy");
    }

    #[test]
    fn dynamic_titles_name_the_room_then_the_space() {
        assert_eq!(
            window_title(0, Some("Lounge"), Some("Friends")),
            "Lounge – Friends – Diddy"
        );
        assert_eq!(window_title(0, Some("Lounge"), None), "Lounge – Diddy");
        assert_eq!(window_title(0, None, Some("Friends")), "Friends – Diddy");
        assert_eq!(
            window_title(3, Some("Lounge"), Some("Friends")),
            "(3) Lounge – Friends – Diddy"
        );
        assert_eq!(window_title(0, Some(" "), Some("")), "Diddy");
    }
}
