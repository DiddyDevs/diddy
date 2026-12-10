//! Building blocks shared by the room timeline and the thread panel for
//! working with a message: the sender link, the hover bar, the context menu,
//! reaction chips, the quote of a replied-to message, the thread summary and
//! the emoji picker for reactions.

use std::path::PathBuf;
use std::rc::Rc;

use diddy_core::{EventItem, ReactionGroup, ReplyPreview, ReplyState, ThreadSummary, UserRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, ElementId, Entity, EventEmitter, FontWeight,
    Hsla, Pixels, Point, SharedString, Stateful, Subscription, Window, anchored, deferred, div, px,
};

use crate::components::{ContextMenu, Tooltip, h_flex, v_flex};
use crate::emoji::{EmojiPicker, EmojiPickerEvent};
use crate::message_model::{Available, QUICK_REACTIONS, reaction_tooltip, thread_reply_label};
use crate::profile_model::name_color;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme};

/// What the user asked for on one message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageAction {
    /// Toggle this reaction.
    React(String),
    /// Open the emoji picker to choose a reaction.
    OpenPicker,
    Reply,
    ReplyInThread,
    Edit,
    Delete,
    Copy,
    /// Scroll to the replied-to message with this event id, if it is loaded.
    ScrollTo(String),
    /// Open the thread that this message started.
    OpenThread,
}

pub type ActionHandler = Rc<dyn Fn(MessageAction, &mut Window, &mut App)>;

/// Requests that need the workspace: it owns the composer and the dialogs.
#[derive(Clone, Debug)]
pub enum MessageIntent {
    Reply(Box<EventItem>),
    Edit(Box<EventItem>),
    Delete {
        event: Box<EventItem>,
        /// Set if the message is in the thread panel.
        thread_root: Option<String>,
    },
    OpenThread {
        root_event_id: String,
    },
    /// A sender's name or avatar was clicked.
    OpenProfile(UserRef),
}

/// Something that stands for a sender (their avatar or name): clicking it
/// opens their profile card.
pub fn sender_link<V: EventEmitter<MessageIntent>>(
    id: ElementId,
    sender: &UserRef,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let sender = sender.clone();
    div()
        .id(id)
        .cursor_pointer()
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(MessageIntent::OpenProfile(sender.clone()));
        }))
}

/// The sender's name above their messages, in the colour of their profile.
pub fn sender_name<V: EventEmitter<MessageIntent>>(
    id: ElementId,
    sender: &UserRef,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let state = AppState::global(cx);
    state.update(cx, |state, cx| state.ensure_profile(&sender.id, cx));
    let color = name_color(&sender.id, state.read(cx).profile(&sender.id), cx.theme());
    sender_link(id, sender, cx)
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .hover(|style| style.underline())
        .child(sender.name.clone())
}

pub fn copy_text(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

fn bar_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tip: &'static str,
    theme: &Theme,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let hover = theme.list_hover;
    div()
        .id(id)
        .px_1p5()
        .py_0p5()
        .rounded_sm()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .tooltip(move |_, cx| Tooltip::text(tip, cx))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(label.into())
        .into_any_element()
}

/// The floating toolbar over a hovered message. `row` makes ids unique.
pub fn hover_bar(
    row: usize,
    available: Available,
    handler: &ActionHandler,
    theme: &Theme,
) -> AnyElement {
    let button = |name: &'static str,
                  label: &'static str,
                  tip: &'static str,
                  action: MessageAction|
     -> AnyElement {
        let handler = handler.clone();
        bar_button(
            ElementId::NamedInteger(name.into(), row as u64),
            label,
            tip,
            theme,
            move |window, cx| handler(action.clone(), window, cx),
        )
    };
    let mut bar = h_flex()
        .gap_0p5()
        .p_0p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_sm()
        .text_sm();
    if available.react {
        for (ix, emoji) in QUICK_REACTIONS.iter().enumerate() {
            let handler = handler.clone();
            let emoji = (*emoji).to_owned();
            bar = bar.child(bar_button(
                ElementId::NamedInteger("quick-reaction".into(), (row * 10 + ix) as u64),
                emoji.clone(),
                "React",
                theme,
                move |window, cx| handler(MessageAction::React(emoji.clone()), window, cx),
            ));
        }
        bar = bar.child(button(
            "more-reactions",
            "＋",
            "More reactions",
            MessageAction::OpenPicker,
        ));
    }
    if available.reply {
        bar = bar.child(button("reply", "↩", "Reply", MessageAction::Reply));
    }
    if available.thread {
        bar = bar.child(button(
            "reply-in-thread",
            "🧵",
            "Reply in thread",
            MessageAction::ReplyInThread,
        ));
    }
    if available.edit {
        bar = bar.child(button("edit", "✎", "Edit", MessageAction::Edit));
    }
    if available.copy {
        bar = bar.child(button("copy", "⧉", "Copy text", MessageAction::Copy));
    }
    if available.delete {
        bar = bar.child(button("delete", "🗑", "Delete", MessageAction::Delete));
    }
    bar.into_any_element()
}

/// The right-click menu of a message at `position`.
pub fn context_menu(
    position: Point<Pixels>,
    available: Available,
    handler: &ActionHandler,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> ContextMenu {
    let mut menu = ContextMenu::new(position, on_dismiss);
    let add = |menu: ContextMenu, label: &'static str, action: MessageAction| {
        let handler = handler.clone();
        menu.item(label, None, false, move |_, window, cx| {
            handler(action.clone(), window, cx)
        })
    };
    if available.react {
        menu = add(menu, "Add reaction…", MessageAction::OpenPicker);
    }
    if available.reply {
        menu = add(menu, "Reply", MessageAction::Reply);
    }
    if available.thread {
        menu = add(menu, "Reply in thread", MessageAction::ReplyInThread);
    }
    if available.edit {
        menu = add(menu, "Edit", MessageAction::Edit);
    }
    if available.copy {
        menu = add(menu, "Copy text", MessageAction::Copy);
    }
    if available.delete {
        menu = menu.separator();
        menu = add(menu, "Delete", MessageAction::Delete);
    }
    menu
}

/// Reaction chips under a message: emoji and count, highlighted if ours,
/// with the names in a tooltip. Clicking toggles our reaction.
pub fn reaction_chips(
    row: usize,
    reactions: &[ReactionGroup],
    handler: &ActionHandler,
    interactive: bool,
    theme: &Theme,
) -> Option<AnyElement> {
    if reactions.is_empty() {
        return None;
    }
    let chips = reactions.iter().enumerate().map(|(ix, group)| {
        let handler = handler.clone();
        let key = group.key.clone();
        let tip: SharedString = reaction_tooltip(group).into();
        let (hover, own_bg, border) = (
            theme.list_hover,
            theme.selection,
            if group.own {
                theme.primary
            } else {
                theme.border
            },
        );
        h_flex()
            .id(ElementId::NamedInteger(
                "reaction".into(),
                (row * 100 + ix) as u64,
            ))
            .gap_1()
            .px_1p5()
            .py_0p5()
            .rounded_full()
            .border_1()
            .border_color(border)
            .text_sm()
            .when(group.own, |el| el.bg(own_bg))
            .when(interactive, |el| {
                el.cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(move |_, window, cx| {
                        handler(MessageAction::React(key.clone()), window, cx)
                    })
            })
            .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
            .child(group.key.clone())
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(group.count.to_string()),
            )
            .into_any_element()
    });
    Some(
        h_flex()
            .flex_wrap()
            .gap_1()
            .pt_1()
            .children(chips)
            .into_any_element(),
    )
}

/// The quoted message above a reply. Clicking it scrolls to the original if
/// it is loaded.
pub fn reply_quote(
    row: usize,
    reply: &ReplyPreview,
    handler: &ActionHandler,
    theme: &Theme,
) -> AnyElement {
    let muted = theme.muted_foreground;
    let (who, text) = match &reply.state {
        ReplyState::Ready { sender, snippet } => (sender.clone(), snippet.clone()),
        ReplyState::Loading => (String::new(), "Loading…".to_owned()),
        ReplyState::Unavailable => (String::new(), "Original message not available".to_owned()),
    };
    let event_id = reply.event_id.clone();
    let handler = handler.clone();
    let hover = theme.list_hover;
    h_flex()
        .id(ElementId::NamedInteger("reply-quote".into(), row as u64))
        .gap_2()
        .mb_0p5()
        .pl_2()
        .border_l_2()
        .border_color(theme.border)
        .text_xs()
        .text_color(muted)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click(move |_, window, cx| {
            handler(MessageAction::ScrollTo(event_id.clone()), window, cx)
        })
        .when(!who.is_empty(), |el| {
            el.child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(who))
        })
        .child(div().min_w_0().overflow_hidden().child(text))
        .into_any_element()
}

/// The line under a thread's root message: reply count and latest reply.
pub fn thread_summary(
    row: usize,
    summary: &ThreadSummary,
    handler: &ActionHandler,
    theme: &Theme,
) -> AnyElement {
    let handler = handler.clone();
    let (primary, hover) = (theme.primary, theme.list_hover);
    h_flex()
        .id(ElementId::NamedInteger("thread-summary".into(), row as u64))
        .gap_2()
        .mt_1()
        .px_2()
        .py_0p5()
        .rounded_md()
        .text_xs()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click(move |_, window, cx| handler(MessageAction::OpenThread, window, cx))
        .child(
            div()
                .text_color(primary)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(format!("🧵 {}", thread_reply_label(summary))),
        )
        .children(summary.latest.as_ref().map(|latest| {
            div()
                .min_w_0()
                .overflow_hidden()
                .text_color(theme.muted_foreground)
                .child(format!("{}: {}", latest.sender, latest.snippet))
        }))
        .into_any_element()
}

/// An emoji picker floating at the click that opened it, to choose a reaction
/// for one message.
pub struct ReactionPicker {
    picker: Entity<EmojiPicker>,
    position: Point<Pixels>,
    _subscription: Subscription,
}

impl ReactionPicker {
    /// `on_event` is called with the message's event id and what the picker
    /// reported; it should close the picker by dropping `self`.
    pub fn open<V: 'static>(
        event_id: String,
        recents: PathBuf,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<V>,
        on_event: impl Fn(&mut V, &str, &EmojiPickerEvent, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let picker = cx.new(|cx| EmojiPicker::new(recents, window, cx));
        let target = event_id;
        let subscription = cx.subscribe_in(
            &picker,
            window,
            move |this, _, event: &EmojiPickerEvent, window, cx| {
                on_event(this, &target, event, window, cx)
            },
        );
        Self {
            picker,
            position,
            _subscription: subscription,
        }
    }

    /// `on_dismiss` runs on a click outside the picker.
    pub fn render(&self, on_dismiss: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
        deferred(
            anchored()
                .position(self.position)
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .id("reaction-picker")
                        .occlude()
                        .on_mouse_down_out(move |_, window, cx| on_dismiss(window, cx))
                        .child(self.picker.clone()),
                ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

/// A tinted banner line used for the quote bar above a composer.
pub fn composer_bar(
    label: String,
    detail: Option<String>,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let (muted, hover): (Hsla, Hsla) = (theme.muted_foreground, theme.list_hover);
    h_flex()
        .gap_2()
        .mx_3()
        .px_2()
        .py_1()
        .rounded_md()
        .border_l_2()
        .border_color(theme.primary)
        .bg(theme.list_hover)
        .text_sm()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(label))
                .children(detail.map(|detail| {
                    div()
                        .text_xs()
                        .text_color(muted)
                        .overflow_hidden()
                        .child(detail)
                })),
        )
        .child(
            div()
                .id("composer-bar-cancel")
                .px_1p5()
                .rounded_sm()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(|_, cx| Tooltip::text("Cancel (Esc)", cx))
                .on_click(move |_, window, cx| on_cancel(window, cx))
                .child("✕"),
        )
        .into_any_element()
}
