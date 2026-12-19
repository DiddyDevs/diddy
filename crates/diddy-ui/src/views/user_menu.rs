//! The right-click menu of a person, as the previous client draws it
//! (`components/CallUserMenu.tsx`): their name, then Profile and Message,
//! then Copy Name and Copy User ID. Opened from the member panel and the call
//! tiles, where the name is followed by the person's volume (#88).

use diddy_core::UserRef;
use gpui::prelude::*;
use gpui::{AnyElement, App, ClipboardItem, Pixels, Point, Window, div, px};

use crate::components::{ContextMenu, v_flex};
use crate::rail::RailSelection;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size};

/// The previous client's menu is at least this wide (`minWidth: 232`).
const MIN_WIDTH: Pixels = px(232.);

/// One row of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserMenuItem {
    Profile,
    Message,
    /// The hairline between the two groups.
    Separator,
    CopyName,
    CopyUserId,
}

impl UserMenuItem {
    fn label(self) -> &'static str {
        match self {
            Self::Profile => "Profile",
            Self::Message => "Message",
            Self::Separator => "",
            Self::CopyName => "Copy Name",
            Self::CopyUserId => "Copy User ID",
        }
    }
}

/// The rows for a person; nobody can message themselves.
pub fn user_menu_items(is_me: bool) -> Vec<UserMenuItem> {
    let mut items = vec![UserMenuItem::Profile];
    if !is_me {
        items.push(UserMenuItem::Message);
    }
    items.extend([
        UserMenuItem::Separator,
        UserMenuItem::CopyName,
        UserMenuItem::CopyUserId,
    ]);
    items
}

/// The menu for `user` at `position`. `volume` goes under their name, split
/// from it by a hairline (the call's volume slider). `on_profile` opens their
/// profile card wherever the caller shows it; Message opens the direct chat
/// with them.
pub fn user_menu(
    position: Point<Pixels>,
    user: UserRef,
    volume: Option<AnyElement>,
    cx: &App,
    on_profile: impl Fn(&mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> ContextMenu {
    let theme = cx.theme();
    let is_me = AppState::global(cx).read(cx).own_user_id() == Some(user.id.as_str());
    let header = div()
        .min_w(MIN_WIDTH)
        .max_w(px(320.))
        .px(px(8.))
        .py(px(4.))
        .truncate()
        .text_size(px(font_size::BODY))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.foreground)
        .child(user.name.clone());
    let header = v_flex().child(header).children(volume.map(|volume| {
        v_flex()
            .child(div().my(px(4.)).h(px(1.)).bg(theme.border))
            .child(volume)
    }));
    let on_profile = std::rc::Rc::new(on_profile);
    let mut menu = ContextMenu::new(position, on_dismiss).header(header);
    for item in user_menu_items(is_me) {
        let label = item.label();
        menu = match item {
            UserMenuItem::Separator => menu.separator(),
            UserMenuItem::Profile => {
                let on_profile = on_profile.clone();
                menu.item(label, None, false, move |_, window, cx| {
                    on_profile(window, cx)
                })
            }
            UserMenuItem::Message => {
                let user_id = user.id.clone();
                menu.item(label, None, false, move |_, _, cx| {
                    message_user(user_id.clone(), cx)
                })
            }
            UserMenuItem::CopyName => {
                let name = user.name.clone();
                menu.item(label, None, false, move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
                })
            }
            UserMenuItem::CopyUserId => {
                let user_id = user.id.clone();
                menu.item(label, None, false, move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(user_id.clone()))
                })
            }
        };
    }
    menu
}

/// Opens the direct chat with `user_id`, creating it if there is none yet,
/// like the profile card's Message button.
fn message_user(user_id: String, cx: &mut App) {
    let state = AppState::global(cx);
    let start = state.read(cx).core().start_dm(user_id);
    cx.spawn(async move |cx| match start.await {
        Ok(room_id) => state.update(cx, |state, cx| {
            state.select_rail(RailSelection::Home, cx);
            state.select_room_when_available(room_id, cx);
        }),
        Err(err) => tracing::warn!("opening the direct chat failed: {err:#}"),
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_rows_match_the_previous_client() {
        use UserMenuItem::*;
        assert_eq!(
            user_menu_items(false),
            [Profile, Message, Separator, CopyName, CopyUserId]
        );
        // Nobody messages themselves.
        assert_eq!(
            user_menu_items(true),
            [Profile, Separator, CopyName, CopyUserId]
        );
    }
}
