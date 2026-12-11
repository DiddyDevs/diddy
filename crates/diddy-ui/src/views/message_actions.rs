//! Building blocks shared by the room timeline and the thread panel for
//! working with a message: the sender link, the hover bar, the context menu,
//! reaction chips, the quote of a replied-to message, the thread summary and
//! the emoji picker for reactions.

use std::path::PathBuf;
use std::rc::Rc;

use diddy_core::{
    EventItem, ReactionGroup, ReplyPreview, ReplyState, ThreadSummary, ThreadUnread, UserRef,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, ElementId, Entity, EventEmitter,
    FontWeight, Hsla, Pixels, Point, SharedString, Stateful, Subscription, Window, anchored,
    deferred, div, px,
};

use crate::components::{Avatar, ContextMenu, Tooltip, h_flex, icon, unread_badge};
use crate::emoji::{EmojiPicker, EmojiPickerEvent};
use crate::icons::Icon;
use crate::message_model::{
    Available, reaction_tooltip, thread_reply_label, thread_unread_count_label,
};
use crate::profile_model::name_color;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size};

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
    /// Pin the message (`true`) or unpin it (`false`).
    Pin(bool),
    /// Scroll to the replied-to message with this event id, if it is loaded.
    ScrollTo(String),
    /// Open the thread that this message started.
    OpenThread,
    /// Show the event's JSON (Developer Tools).
    ViewSource,
    /// Report the message to the server.
    Report,
    /// Vote for these answers of the poll; an empty list withdraws the vote.
    Vote(Vec<String>),
    /// End the poll.
    EndPoll,
}

pub type ActionHandler = Rc<dyn Fn(MessageAction, &mut Window, &mut App)>;

/// Requests that need the workspace: it owns the composer and the dialogs.
#[derive(Clone, Debug)]
pub enum MessageIntent {
    Reply(Box<EventItem>),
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
    /// "Invite Member" in the room intro.
    InviteToRoom(String),
    /// The JSON of an event; `thread_root` if it is in the thread panel.
    ViewSource {
        event_id: String,
        thread_root: Option<String>,
    },
    /// Report a message; the reason is asked for in the dialog.
    Report {
        event_id: String,
    },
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
    glyph: Icon,
    tip: &'static str,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let hover = theme.list_hover;
    div()
        .id(id)
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .tooltip(move |_, cx| Tooltip::text(tip, cx))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx);
        })
        .child(icon(glyph, px(18.)))
        .into_any_element()
}

/// Called with the click position when the "more" button of the hover bar is
/// pressed; the owner opens the message's menu there.
pub type MoreHandler = Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>;

/// The floating toolbar over a hovered message. `row` makes ids unique. Shows
/// reaction, reply, thread and edit; the rest (copy, delete) sits behind the
/// "more" button when the owner gives a handler for it, and next to the others
/// otherwise.
pub fn hover_bar(
    row: usize,
    available: Available,
    handler: &ActionHandler,
    theme: &Theme,
) -> AnyElement {
    hover_bar_with_more(row, available, handler, None, theme)
}

pub fn hover_bar_with_more(
    row: usize,
    available: Available,
    handler: &ActionHandler,
    more: Option<MoreHandler>,
    theme: &Theme,
) -> AnyElement {
    let button =
        |name: &'static str, glyph: Icon, tip: &'static str, action: MessageAction| -> AnyElement {
            let handler = handler.clone();
            bar_button(
                ElementId::NamedInteger(name.into(), row as u64),
                glyph,
                tip,
                theme,
                move |_, window, cx| handler(action.clone(), window, cx),
            )
        };
    let mut bar = h_flex()
        .gap_0p5()
        .px(px(4.))
        .h(px(36.))
        .rounded_full()
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow(vec![gpui::BoxShadow {
            color: theme.shadow,
            offset: gpui::point(px(0.), px(4.)),
            blur_radius: px(12.),
            spread_radius: px(0.),
            inset: false,
        }]);
    if available.react {
        bar = bar.child(button(
            "more-reactions",
            Icon::Smile,
            "Add reaction",
            MessageAction::OpenPicker,
        ));
    }
    if available.reply {
        bar = bar.child(button(
            "reply",
            Icon::ArrowGoLeft,
            "Reply",
            MessageAction::Reply,
        ));
    }
    if available.thread {
        bar = bar.child(button(
            "reply-in-thread",
            Icon::Message,
            "Reply in thread",
            MessageAction::ReplyInThread,
        ));
    }
    if available.edit {
        bar = bar.child(button("edit", Icon::Pencil, "Edit", MessageAction::Edit));
    }
    match more {
        Some(more) if available.has_more() => {
            bar = bar.child(bar_button(
                ElementId::NamedInteger("more".into(), row as u64),
                Icon::VerticalDots,
                "More",
                theme,
                move |event, window, cx| more(event.position(), window, cx),
            ));
        }
        _ => {
            if available.copy {
                bar = bar.child(button("copy", Icon::File, "Copy text", MessageAction::Copy));
            }
            if available.delete {
                bar = bar.child(button(
                    "delete",
                    Icon::Delete,
                    "Delete",
                    MessageAction::Delete,
                ));
            }
        }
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
    if available.source {
        menu = add(menu, "View Source", MessageAction::ViewSource);
    }
    if available.copy {
        menu = add(menu, "Copy text", MessageAction::Copy);
    }
    if available.end_poll {
        menu = add(menu, "End Poll", MessageAction::EndPoll);
    }
    if available.pin {
        menu = if available.pinned {
            add(menu, "Unpin Message", MessageAction::Pin(false))
        } else {
            add(menu, "Pin Message", MessageAction::Pin(true))
        };
    }
    if available.delete {
        menu = menu.separator();
        menu = add(menu, "Delete", MessageAction::Delete);
    }
    if available.report {
        if !available.delete {
            menu = menu.separator();
        }
        menu = add(menu, "Report", MessageAction::Report);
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
        // Quiet grey chips; ours in the primary container (previous client).
        let (fill, fill_hover, fill_active, border, text) = if group.own {
            (
                theme.primary_container,
                theme.primary_container.opacity(0.85),
                theme.primary_container.opacity(0.75),
                theme.primary.opacity(0.45),
                theme.primary_on_container,
            )
        } else {
            (
                theme.foreground.opacity(0.06),
                theme.foreground.opacity(0.11),
                theme.foreground.opacity(0.15),
                theme.foreground.opacity(0.10),
                theme.foreground,
            )
        };
        h_flex()
            .id(ElementId::NamedInteger(
                "reaction".into(),
                (row * 100 + ix) as u64,
            ))
            // 8 px between the emoji and its count, the count one size smaller.
            .gap(px(8.))
            .min_h(px(26.))
            .pl(px(8.))
            .pr(px(10.))
            .py(px(2.))
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(fill)
            .text_color(text)
            .text_size(px(font_size::CALLOUT))
            .when(interactive, |el| {
                el.cursor_pointer()
                    .hover(move |style| style.bg(fill_hover))
                    // The previous client also shrinks the chip to 96 % while
                    // pressed; GPUI elements have no scale transform.
                    .active(move |style| style.bg(fill_active))
                    .on_click(move |_, window, cx| {
                        handler(MessageAction::React(key.clone()), window, cx)
                    })
            })
            .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
            .child(group.key.clone())
            .child(
                div()
                    .text_size(px(font_size::BODY))
                    .child(group.count.to_string()),
            )
            .into_any_element()
    });
    // 8 px between chips and 8 px above the row, as the previous client.
    Some(
        h_flex()
            .flex_wrap()
            .gap_2()
            .pt_2()
            .children(chips)
            .into_any_element(),
    )
}

/// The quoted message above a reply: a small avatar, the sender's name in
/// their colour and the snippet, with the bend that joins it to the avatar of
/// the reply below. Clicking it scrolls to the original if it is loaded.
pub fn reply_quote(
    row: usize,
    reply: &ReplyPreview,
    handler: &ActionHandler,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let (who, who_id, text) = match &reply.state {
        ReplyState::Ready {
            sender,
            sender_id,
            snippet,
        } => (sender.clone(), sender_id.clone(), snippet.clone()),
        ReplyState::Loading => (String::new(), String::new(), "Loading…".to_owned()),
        ReplyState::Unavailable => (
            String::new(),
            String::new(),
            "Original message not available".to_owned(),
        ),
    };
    let event_id = reply.event_id.clone();
    let handler = handler.clone();
    let profile = AppState::global(cx).read(cx).profile(&who_id);
    let color = name_color(&who_id, profile, theme);
    h_flex()
        .id(ElementId::NamedInteger("reply-quote".into(), row as u64))
        .relative()
        .gap(px(4.))
        .mb(px(1.))
        .min_h(px(16.))
        .text_size(px(font_size::CAPTION))
        .cursor_pointer()
        // The bend: from the reply's avatar up and over to the quote.
        .child(
            div()
                .absolute()
                .left(px(-33.))
                .top(px(8.))
                .w(px(30.))
                .h(px(12.))
                .border_l_1()
                .border_t_1()
                .border_color(theme.foreground.opacity(0.25))
                .rounded_tl(px(6.)),
        )
        .when(!who.is_empty(), |el| {
            el.child(Avatar::new(who.clone()).seed(who_id).size(px(16.)))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(who),
                )
        })
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .truncate()
                .text_color(theme.foreground.opacity(0.65))
                .hover(|s| s.text_color(theme.foreground))
                .child(text),
        )
        .on_click(move |_, window, cx| {
            handler(MessageAction::ScrollTo(event_id.clone()), window, cx)
        })
        .into_any_element()
}

/// The marker of a thread with unread replies: the number of them, or a dot if
/// it is not known.
pub fn thread_unread_badge(unread: ThreadUnread, theme: &Theme) -> AnyElement {
    let label = thread_unread_count_label(unread.count).map(SharedString::from);
    unread_badge(label, unread.highlight, theme).into_any_element()
}

/// The line under a thread's root message: reply count and latest reply.
pub fn thread_summary(
    row: usize,
    summary: &ThreadSummary,
    unread: Option<ThreadUnread>,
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
        .children(unread.map(|unread| thread_unread_badge(unread, theme)))
        .children(summary.latest.as_ref().map(|latest| {
            div()
                .min_w_0()
                .overflow_hidden()
                .when(unread.is_none(), |el| el.text_color(theme.muted_foreground))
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

/// What the chip above a composer says.
pub enum ComposerChip {
    /// Answering a message: the sender in their colour and what they wrote.
    Reply {
        name: String,
        color: Hsla,
        text: String,
        /// Answering inside a thread: the chip says so.
        in_thread: bool,
    },
    /// Changing a message the user wrote.
    Edit,
}

/// The reply/edit preview of the previous client: an inset row with a cancel
/// button, the sender in bold and the quoted text, no accent bar.
pub fn composer_bar(
    chip: ComposerChip,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let hover = theme.list_hover;
    let muted = theme.foreground.opacity(0.65);
    let content = match chip {
        ComposerChip::Reply {
            name,
            color,
            text,
            in_thread,
        } => h_flex()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .when(in_thread, |el| {
                el.child(
                    h_flex()
                        .flex_none()
                        .gap(px(4.))
                        .text_color(theme.foreground.opacity(0.65))
                        .child(icon(Icon::Thread, px(12.)))
                        .child(
                            div()
                                .text_size(px(font_size::CAPTION))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Thread"),
                        ),
                )
            })
            .child(
                h_flex()
                    .flex_none()
                    .max_w(px(200.))
                    .gap(px(2.))
                    .text_color(color)
                    .child(icon(Icon::ReplyArrow, px(16.)))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(font_size::BODY))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(name),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(font_size::BODY))
                    .text_color(muted)
                    .child(text),
            ),
        ComposerChip::Edit => h_flex()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(icon(Icon::Pencil, px(16.)))
            .child(
                div()
                    .text_size(px(font_size::BODY))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Editing message"),
            ),
    };
    h_flex()
        .mt(px(8.))
        .mx(px(8.))
        .px(px(8.))
        .py(px(4.))
        .gap(px(12.))
        .min_w_0()
        .rounded(crate::theme::radius::ROW)
        .bg(theme.foreground.opacity(0.05))
        .border_1()
        .border_color(theme.foreground.opacity(0.08))
        .child(
            div()
                .id("composer-bar-cancel")
                .size(px(24.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(|_, cx| Tooltip::text("Cancel (Esc)", cx))
                .on_click(move |_, window, cx| on_cancel(window, cx))
                .child(icon(Icon::Cross, px(12.))),
        )
        .child(content)
        .into_any_element()
}
