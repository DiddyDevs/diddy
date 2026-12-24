use std::rc::Rc;

use diddy_core::TrustWarning;
use gpui::prelude::*;
use gpui::{App, Pixels, Point, Window, div, px};

use super::message_actions::{ActionHandler, MessageAction};
use super::trust_mark;
use crate::components::{ContextMenu, Tooltip, h_flex, v_flex};
use crate::message_menu_model::{MenuItem, menu_groups, quick_reactions};
use crate::message_model::Available;
use crate::theme::{Theme, fs};

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

impl MenuItem {
    fn action(self) -> MessageAction {
        match self {
            Self::AddReaction => MessageAction::OpenPicker,
            Self::ViewReactions => MessageAction::ViewReactions(None),
            Self::Reply => MessageAction::Reply,
            Self::ReplyInThread => MessageAction::ReplyInThread,
            Self::EndPoll => MessageAction::EndPoll,
            Self::Edit => MessageAction::Edit,
            Self::ReadReceipts => MessageAction::ViewReaders,
            Self::ViewSource => MessageAction::ViewSource,
            Self::CopySelection => MessageAction::CopySelection,
            Self::CopyText => MessageAction::Copy,
            Self::CopyLink => MessageAction::CopyLink,
            Self::Save | Self::Unsave => MessageAction::ToggleSaved,
            Self::Pin => MessageAction::Pin(true),
            Self::Unpin => MessageAction::Pin(false),
            Self::Delete => MessageAction::Delete,
            Self::Report => MessageAction::Report,
        }
    }
}

/// What the menu is about, besides what may be done.
pub struct MenuSubject {
    pub has_reactions: bool,
    /// Explained at the top.
    pub trust: Option<TrustWarning>,
}

/// The menu of a message at `position`. `recent_emojis` are the most used
/// emojis, best first, of which the first few become the quick reactions.
pub fn message_menu(
    position: Point<Pixels>,
    available: Available,
    subject: MenuSubject,
    recent_emojis: &[String],
    handler: &ActionHandler,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> ContextMenu {
    let on_dismiss: Dismiss = Rc::new(on_dismiss);
    let dismiss = on_dismiss.clone();
    let mut menu = ContextMenu::new(position, move |window, cx| dismiss(window, cx));

    let quick = quick_reactions(recent_emojis, available.react);
    let quick = (!quick.is_empty())
        .then(|| quick_reaction_row(quick, handler.clone(), on_dismiss.clone(), theme));
    let note = subject
        .trust
        .map(|warning| trust_mark::menu_note(warning, theme));
    if quick.is_some() || note.is_some() {
        menu = menu.header(v_flex().children(note).children(quick));
    }

    for (ix, group) in menu_groups(available, subject.has_reactions)
        .into_iter()
        .enumerate()
    {
        if ix > 0 {
            menu = menu.separator();
        }
        for item in group {
            let handler = handler.clone();
            let on_click = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                handler(item.action(), window, cx)
            };
            menu = match item.icon() {
                Some(icon) => menu.item_with_icon(item.label(), icon, on_click),
                None => menu.item(item.label(), None, false, on_click),
            };
            if item.is_danger() {
                menu = menu.danger();
            }
        }
    }
    menu
}

/// Round buttons with one emoji each.
fn quick_reaction_row(
    emojis: Vec<String>,
    handler: ActionHandler,
    dismiss: Dismiss,
    theme: &Theme,
) -> impl IntoElement {
    let hover = theme.list_hover;
    h_flex()
        .justify_center()
        .gap(px(8.))
        .p(px(4.))
        .children(emojis.into_iter().enumerate().map(|(ix, emoji)| {
            let handler = handler.clone();
            let dismiss = dismiss.clone();
            let key = emoji.clone();
            div()
                .id(("quick-reaction", ix))
                .size(fs(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .text_size(fs(20.))
                .line_height(fs(24.))
                .hover(move |style| style.bg(hover))
                .tooltip({
                    let emoji = emoji.clone();
                    move |_, cx| Tooltip::text(emoji.clone(), cx)
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    handler(MessageAction::React(key.clone()), window, cx);
                    dismiss(window, cx);
                })
                .child(emoji)
        }))
}
