use std::rc::Rc;

use diddy_core::{EventContent, EventItem, TrustWarning};
use gpui::prelude::*;
use gpui::{App, Pixels, Point, Window, div, px};

use super::message_actions::{ActionHandler, MessageAction};
use super::trust_mark;
use crate::components::press::rounded_press_mark;
use crate::components::{Avatar, ContextMenu, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::message_menu_model::{
    MenuItem, menu_groups, phone_groups, phone_reactions, quick_reactions,
};
use crate::message_model::{Available, ComposerMode};
use crate::native::{Haptic, haptic};
use crate::theme::{Theme, fs};

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

impl MenuItem {
    fn action(self) -> MessageAction {
        match self {
            Self::AddReaction => MessageAction::OpenPicker,
            Self::ViewReactions => MessageAction::ViewReactions(None),
            Self::Reply => MessageAction::Reply,
            Self::ReplyInThread => MessageAction::ReplyInThread,
            Self::ReplyPrivately => MessageAction::ReplyPrivately,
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

/// The message a phone lifts out of the others.
pub struct Lifted<'a> {
    pub event: &'a EventItem,
    /// Explained under it.
    pub trust: Option<TrustWarning>,
    pub time: String,
}

/// The menu on a phone: the message lifted out of the others with the reactions over it, and what
/// one can do with it on a sheet below.
pub fn phone_message_menu(
    message: Lifted,
    available: Available,
    recent_emojis: &[String],
    handler: &ActionHandler,
    theme: &Theme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> ContextMenu {
    let on_dismiss: Dismiss = Rc::new(on_dismiss);
    let dismiss = on_dismiss.clone();
    let has_reactions = !message.event.relations.reactions.is_empty();
    let mut menu = ContextMenu::new(Point::default(), move |window, cx| dismiss(window, cx));
    for (ix, group) in phone_groups(available, has_reactions)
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
    let reactions = available
        .react
        .then(|| reaction_bar(phone_reactions(recent_emojis), handler, &on_dismiss, theme));
    menu.above_sheet(
        v_flex()
            .items_center()
            .gap(px(10.))
            .px(px(4.))
            .children(reactions)
            .child(lifted(message, theme)),
    )
}

fn reaction_bar(
    emojis: Vec<String>,
    handler: &ActionHandler,
    dismiss: &Dismiss,
    theme: &Theme,
) -> impl IntoElement + use<> {
    let press = |action: MessageAction| {
        let (handler, dismiss) = (handler.clone(), dismiss.clone());
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            haptic(Haptic::Selection, cx);
            dismiss(window, cx);
            handler(action.clone(), window, cx);
        }
    };
    h_flex()
        .flex_none()
        .w_full()
        .max_w(px(336.))
        .px(px(6.))
        .py(px(4.))
        .gap(px(2.))
        .rounded_full()
        .bg(theme.menu)
        .shadow(theme.shadow_2())
        .occlude()
        .children(emojis.into_iter().enumerate().map(|(ix, emoji)| {
            h_flex()
                .id(("lifted-reaction", ix))
                .relative()
                .flex_1()
                .min_w_0()
                .h(px(44.))
                .justify_center()
                .text_size(px(26.))
                .line_height(px(32.))
                .child(rounded_press_mark(px(12.), theme.ghost_active))
                .child(emoji.clone())
                .on_click(press(MessageAction::React(emoji)))
        }))
        .child(
            h_flex()
                .id("lifted-more")
                .size(px(44.))
                .justify_center()
                .child(
                    h_flex()
                        .relative()
                        .size(px(36.))
                        .justify_center()
                        .rounded_full()
                        .bg(theme.foreground.opacity(0.1))
                        .child(icon(Icon::Plus, px(18.)).color(theme.muted_foreground))
                        .child(rounded_press_mark(px(18.), theme.ghost_active)),
                )
                .on_click(press(MessageAction::OpenPicker)),
        )
}

/// The message by itself, a few lines of it.
fn lifted(message: Lifted, theme: &Theme) -> impl IntoElement + use<> {
    let Lifted { event, trust, time } = message;
    const LINES: usize = 6;
    let text = match &event.content {
        EventContent::Message { body, .. } => body.clone(),
        _ => match ComposerMode::reply_to(event) {
            Some(ComposerMode::Reply { snippet, .. }) => snippet,
            _ => String::new(),
        },
    };
    h_flex()
        .w_full()
        .items_start()
        .gap(px(10.))
        .p(px(12.))
        .rounded(px(22.))
        .bg(theme.menu)
        .shadow(theme.shadow_2())
        .child(
            Avatar::new(event.sender.name.clone())
                .seed(event.sender.id.clone())
                .image(event.sender.avatar_url.clone())
                .size(px(36.)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(fs(15.))
                                .line_height(fs(20.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(event.sender.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(fs(11.))
                                .text_color(crate::phone_theme::faint(theme))
                                .child(time),
                        ),
                )
                .child(
                    div()
                        .line_clamp(LINES)
                        .text_size(fs(15.))
                        .line_height(fs(20.))
                        .child(text),
                )
                .children(trust.map(|warning| trust_mark::menu_note(warning, theme))),
        )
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
