use std::collections::HashMap;
use std::rc::Rc;

use diddy_core::NotificationLevel;
use gpui::prelude::*;
use gpui::{
    App, Bounds, ClickEvent, ClipboardItem, Context, Entity, FontWeight, Pixels, Point,
    SharedString, Window, div, point, px,
};

use super::jump_to_time::{JumpToTimeDialog, JumpToTimeEvent};
use super::room_dialogs::RoomDialogs;
use super::room_settings::{RoomSettingsDialog, RoomSettingsEvent};
use crate::components::{Button, ContextMenu, Modal, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::Unread;
use crate::search_model::{SearchScope, find_label};
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// Closes the room menu, or another action of it with the same shape.
type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// Rendered by the workspace as one of its last children, so its dialogs lie
/// above everything else.
pub struct RoomMenu {
    state: Entity<AppState>,
    settings: Option<Entity<RoomSettingsDialog>>,
    /// "Jump to Time" of the room header's menu.
    jump: Option<Entity<JumpToTimeDialog>>,
    /// What failed last, and why.
    error: Option<(&'static str, SharedString)>,
    /// Whether the user may invite to a room, by room ID, as last read when
    /// its menu opened.
    can_invite: HashMap<String, bool>,
}

impl RoomMenu {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, state, cx| {
            // Leaving the room or space, or signing out, closes its settings.
            let gone = this.settings.as_ref().is_some_and(|dialog| {
                let room_id = dialog.read(cx).room_id();
                let state = state.read(cx);
                !state.rooms.iter().any(|room| room.id == room_id)
                    && !state.spaces.iter().any(|space| space.id == room_id)
            });
            if gone {
                this.settings = None;
                cx.notify();
            }
            let jump_gone = this.jump.as_ref().is_some_and(|dialog| {
                let room_id = dialog.read(cx).room_id();
                !state.read(cx).rooms.iter().any(|room| room.id == room_id)
            });
            if jump_gone {
                this.jump = None;
                cx.notify();
            }
        })
        .detach();
        Self {
            state,
            settings: None,
            jump: None,
            error: None,
            can_invite: HashMap::new(),
        }
    }

    /// Reads again what the room's menu shows from the room's state: whether
    /// "Invite" is enabled. Call when the menu opens.
    pub fn refresh(&mut self, room_id: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().can_invite(room_id.clone());
        cx.spawn(async move |this, cx| {
            let allowed = request.await.unwrap_or_else(|err| {
                tracing::warn!("Could not read the invite permission: {err:#}");
                false
            });
            this.update(cx, |this, cx| {
                if this.can_invite.insert(room_id, allowed) != Some(allowed) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn mark_read(&mut self, room_id: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().mark_rooms_read(vec![room_id]);
        self.report_failure(
            request,
            diddy_i18n::t!("Could not mark the room as read"),
            cx,
        );
    }

    fn copy_link(&mut self, room_id: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().room_link(room_id);
        cx.spawn(async move |this, cx| match request.await {
            Ok(link) => cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(link))),
            Err(err) => {
                tracing::warn!("Could not copy the room link: {err:#}");
                this.update(cx, |this, cx| {
                    this.error = Some((
                        diddy_i18n::t!("Could not copy the link"),
                        format!("{err:#}").into(),
                    ));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Opens the room's settings at "Media & Files".
    fn open_media(&mut self, room_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(room_id, window, cx);
        if let Some(dialog) = &self.settings {
            dialog.update(cx, |dialog, cx| dialog.show_media(window, cx));
        }
    }

    /// Opens the settings dialog of a room, or of a space ("Space Settings").
    pub fn open_settings(&mut self, room_id: String, window: &mut Window, cx: &mut Context<Self>) {
        // The dialog takes the keyboard; closing it gives it back.
        let previous = window.focused(cx);
        let dialog = cx.new(|cx| RoomSettingsDialog::new(room_id, window, cx));
        cx.subscribe_in(
            &dialog,
            window,
            move |this, _, event: &RoomSettingsEvent, window, cx| match event {
                RoomSettingsEvent::Close => {
                    this.settings = None;
                    if let Some(previous) = &previous {
                        previous.focus(window, cx);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        self.settings = Some(dialog);
        cx.notify();
    }

    /// Opens "Jump to Time" for a room; the room opens at the message the
    /// server finds.
    pub fn open_jump_to_time(&mut self, room_id: String, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let dialog = cx.new(|cx| JumpToTimeDialog::new(state, room_id, cx));
        cx.subscribe(&dialog, |this, _, event: &JumpToTimeEvent, cx| {
            if let JumpToTimeEvent::Open { room_id, event_id } = event {
                let (room_id, event_id) = (room_id.clone(), event_id.clone());
                this.state
                    .update(cx, |state, cx| state.open_event(room_id, event_id, cx));
            }
            this.jump = None;
            cx.notify();
        })
        .detach();
        self.jump = Some(dialog);
        cx.notify();
    }

    /// "Close DM": the chat leaves the list at once, see [`AppState::close_dm`].
    pub fn close_dm(&mut self, room_id: String, cx: &mut Context<Self>) {
        let request = self
            .state
            .update(cx, |state, cx| state.close_dm(room_id, cx));
        self.report_failure(request, diddy_i18n::t!("Could not close the DM"), cx);
    }

    fn set_level(&mut self, room_id: String, level: NotificationLevel, cx: &mut Context<Self>) {
        let request = self
            .state
            .read(cx)
            .core()
            .set_room_notification_level(room_id, level);
        self.report_failure(
            request,
            diddy_i18n::t!("Could not change notifications"),
            cx,
        );
    }

    fn set_favourite(&mut self, room_id: String, favourite: bool, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().set_favourite(room_id, favourite);
        self.report_failure(request, diddy_i18n::t!("Could not change favourites"), cx);
    }

    fn report_failure(
        &mut self,
        request: diddy_core::CoreFuture<()>,
        title: &'static str,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                tracing::warn!("{title}: {err:#}");
                this.update(cx, |this, cx| {
                    this.error = Some((title, format!("{err:#}").into()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

impl Render for RoomMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((title, error)) = self.error.clone() {
            return Modal::new("room-menu-error", title)
                .on_close(cx.listener(|this, _, _, cx| {
                    this.error = None;
                    cx.notify();
                }))
                .child(error)
                .footer(
                    Button::new("room-menu-error-close", diddy_i18n::t!("Close"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        if let Some(dialog) = &self.jump {
            return dialog.clone().into_any_element();
        }
        match &self.settings {
            Some(dialog) => dialog.clone().into_any_element(),
            None => div().into_any_element(),
        }
    }
}

pub fn favourite_label(is_favourite: bool) -> &'static str {
    if is_favourite {
        diddy_i18n::t!("Remove from Favourites")
    } else {
        diddy_i18n::t!("Add to Favourites")
    }
}

/// An entry of a room's menu, in the room list or the room header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomEntry {
    /// Message search limited to the room; the room header's menu only.
    SearchMessages,
    Favourite,
    MarkAsRead,
    Notifications,
    Invite,
    CopyLink,
    Settings,
    /// The settings' "Media & Files" page; the room header's menu only.
    MediaFiles,
    /// Opens the room at a moment; the room header's menu only.
    JumpToTime,
    Leave,
    /// Takes a direct chat off the list without leaving it, in place of
    /// "Leave Room" (#501): leaving a direct chat would send the next message
    /// into a new, empty room.
    CloseDm,
}

/// What the entries of a room's menu depend on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoomFacts {
    pub is_favourite: bool,
    /// A direct chat: "Close DM" instead of "Leave Room".
    pub is_direct: bool,
    /// The server cannot search an encrypted room, so the header's menu
    /// offers no "Search Messages" there.
    pub is_encrypted: bool,
    pub has_unread: bool,
    pub can_invite: bool,
    pub level: NotificationLevel,
}

impl RoomEntry {
    pub const GROUPS: [&'static [Self]; 3] = [
        &[Self::Favourite, Self::MarkAsRead, Self::Notifications],
        &[Self::Invite, Self::CopyLink, Self::Settings],
        &[Self::Leave],
    ];

    pub const HEADER_GROUPS: [&'static [Self]; 3] = [
        &[Self::SearchMessages, Self::MarkAsRead, Self::Notifications],
        &[
            Self::Invite,
            Self::CopyLink,
            Self::Settings,
            Self::MediaFiles,
            Self::JumpToTime,
        ],
        &[Self::Leave],
    ];

    pub fn label(self, facts: &RoomFacts) -> &'static str {
        match self {
            Self::SearchMessages => diddy_i18n::t!("Search Messages"),
            Self::Favourite => favourite_label(facts.is_favourite),
            Self::MarkAsRead => diddy_i18n::t!("Mark as Read"),
            Self::Notifications => diddy_i18n::t!("Notifications"),
            Self::Invite => diddy_i18n::t!("Invite"),
            Self::CopyLink => diddy_i18n::t!("Copy Link"),
            Self::Settings => diddy_i18n::t!("Room Settings"),
            Self::MediaFiles => diddy_i18n::t!("Media & Files"),
            Self::JumpToTime => diddy_i18n::t!("Jump to Time"),
            Self::Leave => diddy_i18n::t!("Leave Room"),
            Self::CloseDm => diddy_i18n::t!("Close DM"),
        }
    }

    /// The icon at the end of the row; "Notifications" shows the bell of the
    /// room's current mode.
    pub fn icon(self, facts: &RoomFacts) -> Icon {
        match self {
            Self::SearchMessages => Icon::Search,
            Self::Favourite => Icon::Star,
            Self::MarkAsRead => Icon::CheckTwice,
            Self::Notifications => mode_icon(facts.level),
            Self::Invite => Icon::UserPlus,
            Self::CopyLink => Icon::Link,
            Self::Settings => Icon::Setting,
            Self::MediaFiles => Icon::Photo,
            Self::JumpToTime => Icon::RecentClock,
            Self::Leave => Icon::ArrowGoLeft,
            Self::CloseDm => Icon::Cross,
        }
    }

    /// The entry a menu shows for `self`: a direct chat is closed, never left.
    pub fn for_room(self, facts: &RoomFacts) -> Self {
        match self {
            Self::Leave if facts.is_direct => Self::CloseDm,
            entry => entry,
        }
    }

    /// The entries a phone's header menu has as buttons side by side, under a word short
    /// enough for them.
    pub fn tile_label(self) -> Option<&'static str> {
        match self {
            Self::SearchMessages => Some(diddy_i18n::t!("Search")),
            Self::Notifications => Some(diddy_i18n::t!("Alerts")),
            Self::Invite => Some(diddy_i18n::t!("Invite")),
            Self::Settings => Some(diddy_i18n::t!("Options")),
            _ => None,
        }
    }

    /// Greyed out: nothing to mark as read, or no permission to invite.
    /// Left out of the menu: search in an encrypted room.
    pub fn hidden(self, facts: &RoomFacts) -> bool {
        self == Self::SearchMessages && facts.is_encrypted
    }

    pub fn disabled(self, facts: &RoomFacts) -> bool {
        match self {
            Self::MarkAsRead => !facts.has_unread,
            Self::Invite => !facts.can_invite,
            _ => false,
        }
    }
}

/// Where the top right corner of a menu goes when a button opens it: under the
/// button, in line with its right edge.
pub fn corner_below(button: Bounds<Pixels>) -> Point<Pixels> {
    point(button.right(), button.bottom() + px(6.))
}

pub fn mode_label(level: NotificationLevel) -> &'static str {
    match level {
        NotificationLevel::Default => diddy_i18n::t!("Default"),
        NotificationLevel::AllMessages => diddy_i18n::t!("All Messages"),
        NotificationLevel::MentionsOnly => diddy_i18n::t!("Mention & Keywords"),
        NotificationLevel::Mute => diddy_i18n::t!("Mute"),
    }
}

/// The bell of a notification mode (`getRoomNotificationModeIcon`).
pub fn mode_icon(level: NotificationLevel) -> Icon {
    match level {
        NotificationLevel::Default => Icon::Bell,
        NotificationLevel::AllMessages => Icon::BellRing,
        NotificationLevel::MentionsOnly => Icon::BellPing,
        NotificationLevel::Mute => Icon::BellMute,
    }
}

/// What the room's menu depends on, from the room list and what
/// [`RoomMenu::refresh`] read.
pub fn room_facts(view: &Entity<RoomMenu>, room_id: &str, cx: &App) -> RoomFacts {
    let room = AppState::global(cx)
        .read(cx)
        .rooms
        .iter()
        .find(|room| room.id == room_id);
    RoomFacts {
        is_favourite: room.is_some_and(|room| room.is_favourite),
        is_direct: room.is_some_and(|room| room.is_direct),
        is_encrypted: room.is_some_and(|room| room.is_encrypted),
        has_unread: room.is_some_and(|room| Unread::of(room).notifications > 0),
        can_invite: view.read(cx).can_invite.get(room_id) == Some(&true),
        level: room.map(|room| room.notification_level).unwrap_or_default(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn room_items(
    menu: ContextMenu,
    view: &Entity<RoomMenu>,
    dialogs: &Entity<RoomDialogs>,
    room_id: &str,
    name: &str,
    switcher_open: bool,
    toggle_switcher: impl Fn(&mut Window, &mut App) + 'static,
    dismiss: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> ContextMenu {
    let target = MenuTarget {
        view,
        dialogs,
        room_id,
        name,
    };
    group_items(
        menu,
        &RoomEntry::GROUPS,
        target,
        switcher_open,
        Rc::new(toggle_switcher),
        Rc::new(dismiss),
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn header_items(
    menu: ContextMenu,
    view: &Entity<RoomMenu>,
    dialogs: &Entity<RoomDialogs>,
    room_id: &str,
    name: &str,
    switcher_open: bool,
    toggle_switcher: impl Fn(&mut Window, &mut App) + 'static,
    dismiss: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> ContextMenu {
    let target = MenuTarget {
        view,
        dialogs,
        room_id,
        name,
    };
    group_items(
        menu,
        &RoomEntry::HEADER_GROUPS,
        target,
        switcher_open,
        Rc::new(toggle_switcher),
        Rc::new(dismiss),
        cx,
    )
}

/// The room a menu is about, and the views its entries act through.
#[derive(Clone, Copy)]
struct MenuTarget<'a> {
    view: &'a Entity<RoomMenu>,
    dialogs: &'a Entity<RoomDialogs>,
    room_id: &'a str,
    name: &'a str,
}

/// `groups` of entries, split by separators, as a room's menus show them.
fn group_items(
    mut menu: ContextMenu,
    groups: &[&[RoomEntry]],
    target: MenuTarget<'_>,
    switcher_open: bool,
    toggle_switcher: Dismiss,
    dismiss: Dismiss,
    cx: &App,
) -> ContextMenu {
    let MenuTarget {
        view,
        dialogs,
        room_id,
        name,
    } = target;
    let facts = room_facts(view, room_id, cx);
    // The header's menu on a phone says what one comes for on large buttons above its rows.
    let tiles = crate::state::on_phone(cx) && groups == RoomEntry::HEADER_GROUPS;
    for (ix, group) in groups.iter().enumerate() {
        if ix > 0 {
            menu = menu.separator();
        }
        let entries = group.iter().map(|entry| entry.for_room(&facts));
        for entry in entries.filter(|entry| !entry.hidden(&facts)) {
            let handler_view = view.clone();
            let dialogs = dialogs.clone();
            let handler_room = room_id.to_owned();
            let name = name.to_owned();
            let toggle_switcher = toggle_switcher.clone();
            let is_favourite = facts.is_favourite;
            let tile = tiles && entry.tile_label().is_some();
            if tile && entry.disabled(&facts) {
                continue;
            }
            let press = move |_: &ClickEvent, window: &mut Window, cx: &mut App| match entry {
                RoomEntry::SearchMessages => {
                    let scope = SearchScope::Room(handler_room.clone());
                    let page = Page::MessageSearch(scope);
                    AppState::global(cx).update(cx, |state, cx| state.open_page(page, cx));
                }
                RoomEntry::Favourite => handler_view.update(cx, |view, cx| {
                    view.set_favourite(handler_room.clone(), !is_favourite, cx)
                }),
                RoomEntry::MarkAsRead => {
                    handler_view.update(cx, |view, cx| view.mark_read(handler_room.clone(), cx))
                }
                RoomEntry::Notifications => toggle_switcher(window, cx),
                RoomEntry::Invite => dialogs.update(cx, |dialogs, cx| {
                    dialogs.open_invite(handler_room.clone(), window, cx)
                }),
                RoomEntry::CopyLink => {
                    handler_view.update(cx, |view, cx| view.copy_link(handler_room.clone(), cx))
                }
                RoomEntry::Settings => handler_view.update(cx, |view, cx| {
                    view.open_settings(handler_room.clone(), window, cx)
                }),
                RoomEntry::MediaFiles => handler_view.update(cx, |view, cx| {
                    view.open_media(handler_room.clone(), window, cx)
                }),
                RoomEntry::JumpToTime => handler_view.update(cx, |view, cx| {
                    view.open_jump_to_time(handler_room.clone(), cx)
                }),
                RoomEntry::Leave => dialogs.update(cx, |dialogs, cx| {
                    dialogs.open_leave(handler_room.clone(), name.clone(), cx)
                }),
                RoomEntry::CloseDm => {
                    handler_view.update(cx, |view, cx| view.close_dm(handler_room.clone(), cx))
                }
            };
            menu = match entry.tile_label().filter(|_| tiles) {
                Some(label) => {
                    let opens = entry == RoomEntry::Notifications;
                    menu.tile(
                        label,
                        entry.icon(&facts),
                        opens,
                        opens && switcher_open,
                        press,
                    )
                }
                None => menu
                    .item_with_icon(entry.label(&facts), entry.icon(&facts), press)
                    .disabled(entry.disabled(&facts)),
            };
            if tile {
                if entry == RoomEntry::Notifications && switcher_open {
                    menu = level_items(menu, view, room_id, facts.level);
                }
                continue;
            }
            menu = match entry {
                RoomEntry::Notifications => {
                    let menu = menu.keep_open().pressed(switcher_open);
                    if switcher_open && crate::state::on_phone(cx) {
                        level_items(menu, view, room_id, facts.level)
                    } else if switcher_open {
                        menu.submenu(notification_switcher(
                            view.clone(),
                            room_id.to_owned(),
                            facts.level,
                            dismiss.clone(),
                            cx,
                        ))
                    } else {
                        menu
                    }
                }
                // The key searches the open room.
                RoomEntry::SearchMessages if key_searches(room_id, cx) => {
                    menu.shortcut(find_label(cfg!(target_os = "macos")))
                }
                RoomEntry::Favourite => menu.filled(facts.is_favourite),
                RoomEntry::Invite => menu.accent(),
                RoomEntry::Leave => menu.danger(),
                _ => menu,
            };
        }
    }
    menu
}

/// Whether the shortcut for the message search is about `room_id`.
fn key_searches(room_id: &str, cx: &App) -> bool {
    let state = AppState::global(cx).read(cx);
    !state.phone && state.page.is_none() && state.selected_room.as_deref() == Some(room_id)
}

/// The modes as rows under "Notifications": a phone has no room beside a menu.
fn level_items(
    menu: ContextMenu,
    view: &Entity<RoomMenu>,
    room_id: &str,
    current: NotificationLevel,
) -> ContextMenu {
    NotificationLevel::ALL
        .into_iter()
        .fold(menu, |menu, level| {
            let (view, room_id) = (view.clone(), room_id.to_owned());
            menu.item_with_icon(mode_label(level), mode_icon(level), move |_, _, cx| {
                view.update(cx, |view, cx| view.set_level(room_id.clone(), level, cx));
            })
            .filled(level == current)
            .checked(level == current)
            .nested()
        })
}

fn notification_switcher(
    view: Entity<RoomMenu>,
    room_id: String,
    current: NotificationLevel,
    dismiss: Dismiss,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let rows = NotificationLevel::ALL.into_iter().map(|level| {
        let selected = level == current;
        let (view, room_id, dismiss) = (view.clone(), room_id.clone(), dismiss.clone());
        let (accent, on_accent) = (theme.primary, theme.primary_foreground);
        h_flex()
            .id(SharedString::from(format!(
                "room-mode-{}",
                mode_label(level)
            )))
            .min_h(px(30.))
            .flex_none()
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected, |el| el.bg(theme.primary.opacity(0.18)))
            .hover(move |el| el.bg(accent).text_color(on_accent))
            .child(icon(mode_icon(level), px(18.)).filled(selected))
            .child(
                div()
                    .when(selected, |el| el.font_weight(FontWeight::BOLD))
                    .child(mode_label(level)),
            )
            // The room menu closes on any press outside it, this menu
            // included, so the mode is taken on the press.
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                view.update(cx, |view, cx| view.set_level(room_id.clone(), level, cx));
                dismiss(window, cx);
            })
    });
    v_flex()
        .id("room-mode-switcher")
        .occlude()
        .p(px(4.))
        .gap(px(4.))
        .rounded(radius::ROW)
        .border_1()
        .border_color(theme.rim)
        .bg(theme.menu)
        .text_color(theme.foreground)
        .text_size(fs(font_size::BODY))
        .shadow(theme.shadow_2())
        .children(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_menu_has_the_old_entries_in_the_old_order() {
        let labels = |facts: &RoomFacts| -> Vec<Vec<&str>> {
            RoomEntry::HEADER_GROUPS
                .iter()
                .map(|group| {
                    group
                        .iter()
                        .filter(|entry| !entry.hidden(facts))
                        .map(|entry| entry.label(facts))
                        .collect()
                })
                .collect()
        };
        assert_eq!(
            labels(&RoomFacts::default()),
            [
                vec!["Search Messages", "Mark as Read", "Notifications"],
                vec![
                    "Invite",
                    "Copy Link",
                    "Room Settings",
                    "Media & Files",
                    "Jump to Time"
                ],
                vec!["Leave Room"],
            ]
        );
        assert_eq!(
            RoomEntry::JumpToTime.icon(&RoomFacts::default()),
            Icon::RecentClock
        );
        // The server cannot search encrypted rooms.
        let encrypted = RoomFacts {
            is_encrypted: true,
            ..RoomFacts::default()
        };
        assert_eq!(labels(&encrypted)[0], ["Mark as Read", "Notifications"]);
        assert_eq!(RoomEntry::SearchMessages.icon(&encrypted), Icon::Search);
        // The room list's menu never searches or jumps.
        assert!(RoomEntry::GROUPS.iter().all(|group| {
            !group.contains(&RoomEntry::SearchMessages) && !group.contains(&RoomEntry::JumpToTime)
        }));
    }

    #[test]
    fn mark_as_read_and_invite_are_disabled_when_they_do_nothing() {
        let idle = RoomFacts::default();
        assert!(RoomEntry::MarkAsRead.disabled(&idle));
        assert!(RoomEntry::Invite.disabled(&idle));
        let busy = RoomFacts {
            has_unread: true,
            can_invite: true,
            ..idle
        };
        assert!(!RoomEntry::MarkAsRead.disabled(&busy));
        assert!(!RoomEntry::Invite.disabled(&busy));
        for group in RoomEntry::GROUPS {
            for entry in group {
                if !matches!(entry, RoomEntry::MarkAsRead | RoomEntry::Invite) {
                    assert!(!entry.disabled(&idle), "{entry:?}");
                }
            }
        }
    }

    #[test]
    fn notifications_show_the_bell_of_the_current_mode() {
        let icons: Vec<Icon> = NotificationLevel::ALL
            .into_iter()
            .map(|level| {
                RoomEntry::Notifications.icon(&RoomFacts {
                    level,
                    ..RoomFacts::default()
                })
            })
            .collect();
        assert_eq!(
            icons,
            [Icon::Bell, Icon::BellRing, Icon::BellPing, Icon::BellMute]
        );
    }

    #[test]
    fn the_button_menu_hangs_below_the_button() {
        let button = Bounds::new(point(px(200.), px(100.)), gpui::size(px(24.), px(24.)));
        assert_eq!(corner_below(button), point(px(224.), px(130.)));
    }

    #[test]
    fn direct_chats_are_closed_instead_of_left() {
        let direct = RoomFacts {
            is_direct: true,
            ..RoomFacts::default()
        };
        for groups in [&RoomEntry::GROUPS, &RoomEntry::HEADER_GROUPS] {
            let last = |facts: &RoomFacts| -> Vec<&'static str> {
                groups[2]
                    .iter()
                    .map(|entry| entry.for_room(facts).label(facts))
                    .collect()
            };
            assert_eq!(last(&direct), ["Close DM"]);
            assert_eq!(last(&RoomFacts::default()), ["Leave Room"]);
        }
        assert_eq!(RoomEntry::CloseDm.icon(&direct), Icon::Cross);
        // Every other entry stays as it is in a direct chat.
        for entry in RoomEntry::HEADER_GROUPS.concat() {
            if entry != RoomEntry::Leave {
                assert_eq!(entry.for_room(&direct), entry);
            }
        }
        assert!(!RoomEntry::CloseDm.disabled(&direct));
    }

    #[test]
    fn favourite_toggle_says_what_it_will_do() {
        assert_eq!(favourite_label(false), "Add to Favourites");
        assert_eq!(favourite_label(true), "Remove from Favourites");
    }
}
