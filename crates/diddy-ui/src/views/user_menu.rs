//! The right-click menu of a person: Profile, Message, Copy Name, Copy User
//! ID (previous client's `CallUserMenu`). The member panel uses it, and call
//! tiles can.

use std::rc::Rc;

use diddy_core::UserRef;
use gpui::{App, ClipboardItem, Window};

use crate::components::ContextMenu;
use crate::rail::RailSelection;
use crate::state::AppState;

/// An entry of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserMenuItem {
    Profile,
    Message,
    CopyName,
    CopyUserId,
}

impl UserMenuItem {
    pub fn label(self) -> &'static str {
        match self {
            Self::Profile => "Profile",
            Self::Message => "Message",
            Self::CopyName => "Copy Name",
            Self::CopyUserId => "Copy User ID",
        }
    }
}

/// The items for a user, in order; `None` stands for a separator. Nobody can
/// message themselves.
pub fn user_menu_items(own: bool) -> Vec<Option<UserMenuItem>> {
    let mut items = vec![Some(UserMenuItem::Profile)];
    if !own {
        items.push(Some(UserMenuItem::Message));
    }
    items.extend([
        None,
        Some(UserMenuItem::CopyName),
        Some(UserMenuItem::CopyUserId),
    ]);
    items
}

/// Adds the user items to `menu`. "Profile" calls `on_profile`; "Message"
/// opens (or creates) the direct chat and reports a failure to `on_error`.
pub fn user_menu(
    mut menu: ContextMenu,
    user: &UserRef,
    cx: &App,
    on_profile: impl Fn(&UserRef, &mut Window, &mut App) + 'static,
    on_error: impl Fn(String, &mut App) + 'static,
) -> ContextMenu {
    let own = AppState::global(cx).read(cx).own_user_id() == Some(user.id.as_str());
    let on_profile = Rc::new(on_profile);
    let on_error = Rc::new(on_error);
    for item in user_menu_items(own) {
        let Some(item) = item else {
            menu = menu.separator();
            continue;
        };
        let user = user.clone();
        let on_profile = on_profile.clone();
        let on_error = on_error.clone();
        menu = menu.item(item.label(), None, false, move |_, window, cx| match item {
            UserMenuItem::Profile => on_profile(&user, window, cx),
            UserMenuItem::Message => {
                let on_error = on_error.clone();
                message_user(user.id.clone(), cx, move |error, cx| on_error(error, cx));
            }
            UserMenuItem::CopyName => {
                cx.write_to_clipboard(ClipboardItem::new_string(user.name.clone()))
            }
            UserMenuItem::CopyUserId => {
                cx.write_to_clipboard(ClipboardItem::new_string(user.id.clone()))
            }
        });
    }
    menu
}

/// Opens the direct chat with `user_id`, creating it if there is none, like
/// "Message" on the profile card.
pub fn message_user(
    user_id: String,
    cx: &mut App,
    on_error: impl FnOnce(String, &mut App) + 'static,
) {
    let state = AppState::global(cx);
    let start = state.read(cx).core().start_dm(user_id);
    cx.spawn(async move |cx| {
        let result = start.await;
        cx.update(|cx| match result {
            Ok(room_id) => state.update(cx, |state, cx| {
                state.select_rail(RailSelection::DirectMessages, cx);
                state.select_room_when_available(room_id, cx);
            }),
            Err(err) => on_error(format!("{err:#}"), cx),
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_messages_themselves() {
        let labels = |own| {
            user_menu_items(own)
                .into_iter()
                .map(|item| item.map_or("—", UserMenuItem::label))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(false),
            ["Profile", "Message", "—", "Copy Name", "Copy User ID"]
        );
        assert_eq!(labels(true), ["Profile", "—", "Copy Name", "Copy User ID"]);
    }
}
