use diddy_audio::AppSound;
use diddy_core::settings::NotificationContent;
use diddy_core::{RoomSummary, SessionState};
use gpui::{App, SystemNotification, SystemNotificationAction};

use crate::rail::Unread;
use crate::state::Page;
use crate::tapped_model::{Account, Next, Tapped};
use crate::waiting_room_model::Ticket;
use crate::{APP_ID, AppState, show_main_window, uncover_rooms};

pub(crate) fn init(cx: &mut App) {
    cx.set_app_identity(APP_ID, "Diddy");
    cx.set_global(PendingClick::default());
    cx.observe(&AppState::global(cx), |_, cx| {
        if cx.global::<PendingClick>().tapped.waits() {
            cx.defer(open_tapped);
        }
    })
    .detach();
    #[cfg(target_os = "linux")]
    crate::linux_notifications::init(tapped, cx);
    #[cfg(target_family = "wasm")]
    crate::browser_notifications::init(tapped, cx);
    cx.on_system_notification_response(|response, cx| tapped(response.tag.as_ref(), cx));
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            AppState::global(cx).update(cx, |state, _| {
                state.set_window_focused(false);
            });
        }
    })
    .detach();
}

#[derive(Default)]
struct PendingClick {
    tapped: Tapped,
    ticket: Option<Ticket>,
    /// The message the tapped notification leads to, read at the tap: the notification may be
    /// withdrawn while its account is still coming.
    event: Option<String>,
}

impl gpui::Global for PendingClick {}

/// A notification was tapped; opens what it is about as soon as its account is there.
fn tapped(tag: &str, cx: &mut App) {
    let (ticket, event) = AppState::global(cx).update(cx, |state, _| {
        (state.ask_for_room(), state.notified_event(tag))
    });
    let alerts = cx.global_mut::<PendingClick>();
    alerts.tapped.tap(tag);
    alerts.ticket = Some(ticket);
    alerts.event = event;
    open_tapped(cx);
}

fn open_tapped(cx: &mut App) {
    let state = AppState::global(cx).read(cx);
    let Some(ticket) = cx.global::<PendingClick>().ticket else {
        return;
    };
    if !state.is_still_asked(ticket) {
        cx.global_mut::<PendingClick>().tapped.left();
        return;
    }
    let accounts = |tag: &str| account(tag, state);
    let mut tapped = cx.global::<PendingClick>().tapped.clone();
    let next = tapped.take(accounts);
    cx.global_mut::<PendingClick>().tapped = tapped;
    let Some((tag, next)) = next else {
        return;
    };
    let (account, target) = parse_tag(&tag);
    let event = cx.global_mut::<PendingClick>().event.take();
    let state = AppState::global(cx);
    match next {
        Next::Switch => {
            let Some(account) = account else { return };
            let room_id = (target != INVITES_TAG).then(|| target.to_owned());
            state.update(cx, |state, cx| {
                state.open_account_at(ticket, account, room_id, event, cx)
            });
        }
        Next::Open if target == INVITES_TAG => {
            state.update(cx, |state, cx| state.open_inbox(Page::Invites, cx));
        }
        Next::Open => {
            state.update(cx, |state, cx| {
                state.open_notified_room(target.to_owned(), event, cx)
            });
        }
        Next::Forget | Next::Wait => return,
    }
    uncover_rooms(cx);
    show_main_window(cx);
}

fn account(tag: &str, state: &AppState) -> Account {
    let (account, target) = parse_tag(tag);
    let on_screen = account.is_none_or(|id| id == state.core().account_id());
    if on_screen {
        return match state.session {
            _ if state.session_expired => Account::Gone,
            SessionState::LoggedIn { .. } => Account::OnScreen,
            SessionState::Restoring => Account::Coming,
            SessionState::LoggedOut => Account::Gone,
        };
    }
    let behind = state
        .background_accounts()
        .iter()
        .find(|running| account == Some(running.account_id().as_str()));
    match behind {
        Some(running) if running.session_expired => Account::Gone,
        Some(running) if matches!(running.session, SessionState::LoggedIn { .. }) => {
            if target == INVITES_TAG {
                Account::background_invites(running.has_invites())
            } else {
                Account::Behind
            }
        }
        Some(running) if matches!(running.session, SessionState::LoggedOut) => Account::Gone,
        Some(_) => Account::Coming,
        None if !state.background_restored() => Account::Coming,
        None => Account::Gone,
    }
}

/// What a phone has to know of a notification. Elsewhere the app plays the sound itself.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Alert {
    pub sound: Option<AppSound>,
    /// It is for an account behind the one on screen, which shows nothing of it.
    pub behind: bool,
}

/// Hands a notification to the system.
fn post(notification: SystemNotification, alert: Alert, cx: &App) {
    let posted = crate::phone_alerts::post(notification, alert.sound, alert.behind, cx);
    let Some(notification) = posted else {
        return;
    };
    // GPUI cannot withdraw on Linux, so those are posted here.
    #[cfg(target_os = "linux")]
    crate::linux_notifications::show("Diddy", notification, cx);
    // GPUI has none in a browser.
    #[cfg(target_family = "wasm")]
    crate::browser_notifications::show(&notification, cx);
    #[cfg(not(any(target_os = "linux", target_family = "wasm")))]
    cx.show_system_notification(notification);
}

/// Takes back the system notification with `tag`, if it is still there.
pub(crate) fn withdraw_notification(tag: &str, cx: &App) {
    #[cfg(target_os = "linux")]
    crate::linux_notifications::withdraw(tag, cx);
    #[cfg(target_family = "wasm")]
    crate::browser_notifications::withdraw(tag, cx);
    #[cfg(not(any(target_os = "linux", target_family = "wasm")))]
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
    alert: Alert,
    cx: &App,
) {
    #[cfg(target_os = "linux")]
    let body = escape_body_markup(&body);

    let notification = SystemNotification {
        // Replaces the previous notification for this room.
        tag: notification_tag(account_id, &room_id).into(),
        title: title.into(),
        body: body.into(),
        actions: vec![SystemNotificationAction {
            id: "open-room".into(),
            label: diddy_i18n::t!("Open room").into(),
        }],
    };
    post(notification, alert, cx);
}

/// Target of the notification about new invitations; room ids start with
/// `!`, so it never names a room.
const INVITES_TAG: &str = "invites";

pub(crate) fn show_invite_notification(
    account_id: &str,
    title: String,
    body: String,
    behind: bool,
    cx: &App,
) {
    let notification = SystemNotification {
        tag: notification_tag(account_id, INVITES_TAG).into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    };
    let sound = Some(AppSound::Invitation);
    post(notification, Alert { sound, behind }, cx);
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
    let (room, space) = if crate::settings::get(cx).dynamic_page_title {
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
