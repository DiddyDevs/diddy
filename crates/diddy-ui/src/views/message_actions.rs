//! Building blocks shared by the room timeline and the thread panel for
//! working with a message: the sender link, the hover bar, the context menu,
//! reaction chips, the quote of a replied-to message or of a thread, and the
//! emoji picker for reactions.

use std::path::PathBuf;
use std::rc::Rc;

use crate::theme::img;
use diddy_core::{
    EventItem, ReactionGroup, ReplyPreview, ReplyState, RoomSenders, ThreadUnread, UserRef,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, ElementId, Entity, EntityId,
    EventEmitter, FontWeight, Hsla, MouseButton, Pixels, Point, SharedString, Stateful,
    Subscription, Window, anchored, deferred, div, px,
};

use super::timeline::sender;
use crate::components::{Avatar, Tooltip, h_flex, icon, unread_badge};
use crate::emoji::{EmojiPicker, EmojiPickerEvent};
use crate::icons::Icon;
use crate::images;
use crate::message_model::{
    Available, is_custom_reaction, reaction_tooltip, thread_unread_count_label,
};
use crate::theme::{ActiveTheme, Theme, font_size};
use crate::timeline_model::quote_geometry;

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
    /// Copy the part of the text that is selected.
    CopySelection,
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
    /// Copy the `matrix.to` link of the message.
    CopyLink,
    /// Show who reacted with what, starting at this reaction if given.
    ViewReactions(Option<String>),
    /// Save the message, or remove it from the saved ones.
    ToggleSaved,
    /// Show who has read up to this message.
    ViewReaders,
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
    /// A sender's name or avatar, or a mention of a user, was clicked.
    OpenProfile(UserRef),
    /// A mention of a room (its id or address) was clicked.
    OpenRoom(String),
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
    /// "Save message" or "Remove from saved".
    ToggleSaved {
        room_id: String,
        event_id: String,
    },
    /// The room's pinned messages changed from the message menu: `pinned`
    /// are its pins now, oldest first.
    PinsChanged {
        room_id: String,
        pinned: Vec<String>,
    },
    /// "Read Receipts": the people who have read up to a message.
    ViewReaders(Vec<UserRef>),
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

/// The emojis used most for reactions and in the picker, best first.
pub fn recent_emojis(data_dir: &std::path::Path) -> Vec<String> {
    crate::emoji::EmojiRecents::new(data_dir.join("emoji-recents.json"))
        .ranked()
        .map(str::to_owned)
        .collect()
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
    let hover = theme.foreground.opacity(0.10);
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
        .child(icon(glyph, px(16.)))
        .into_any_element()
}

/// Called with the click position when the "more" button of the hover bar is
/// pressed; the owner opens the message's menu there.
pub type MoreHandler = Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>;

/// The floating toolbar over a hovered message. `row` makes ids unique. Shows
/// reaction, reply, thread and edit; the rest sits behind the "more" button
/// when the owner gives a handler for it, and next to the others otherwise.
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
    // The previous client's `MessageOptionsBar`: a capsule of material with a
    // 10 % hairline and the layered shadow, 3 px around round 28 px buttons.
    let mut bar = h_flex()
        .gap(px(4.))
        .p(px(3.))
        .rounded_full()
        .border_1()
        .border_color(theme.foreground.opacity(0.10))
        .bg(theme.menu)
        .shadow(theme.shadow_2());
    if available.react {
        bar = bar.child(button(
            "more-reactions",
            Icon::SmilePlus,
            "Add Reaction",
            MessageAction::OpenPicker,
        ));
    }
    if available.reply {
        bar = bar.child(button(
            "reply",
            Icon::ReplyArrow,
            "Reply",
            MessageAction::Reply,
        ));
    }
    if available.thread {
        bar = bar.child(button(
            "reply-in-thread",
            Icon::ThreadPlus,
            "Reply in Thread",
            MessageAction::ReplyInThread,
        ));
    }
    if available.edit {
        bar = bar.child(button(
            "edit",
            Icon::Pencil,
            "Edit Message",
            MessageAction::Edit,
        ));
    }
    match more {
        Some(more) if available.any() => {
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

/// A reaction key as the chip shows it: the emoji, or the picture of a custom
/// emoji (an `mxc://` key) as tall as the text. `view` is redrawn once the
/// picture is there ([`images::thumbnail`]).
pub fn reaction_key_element(key: &str, view: Option<EntityId>, cx: &mut App) -> AnyElement {
    if !is_custom_reaction(key) {
        return div().child(key.to_owned()).into_any_element();
    }
    match images::thumbnail(key, 20, view, cx) {
        Some(image) => img(image)
            .h(px(font_size::BODY))
            .max_w(px(150.))
            .object_fit(gpui::ObjectFit::Contain)
            .into_any_element(),
        // Loading, or not an image: keep the room for it.
        None => div().size(px(font_size::BODY)).into_any_element(),
    }
}

/// Reaction chips under a message: emoji and count, highlighted if ours,
/// with the names in a tooltip. Clicking toggles our reaction.
pub fn reaction_chips(
    row: usize,
    reactions: &[ReactionGroup],
    handler: &ActionHandler,
    interactive: bool,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<AnyElement> {
    if reactions.is_empty() {
        return None;
    }
    let chips = reactions.iter().enumerate().map(|(ix, group)| {
        let handler = handler.clone();
        let key = group.key.clone();
        let tip: SharedString = reaction_tooltip(group).into();
        let viewer_key = group.key.clone();
        let viewer = handler.clone();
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
            // Right-click opens the reaction viewer at this reaction.
            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                cx.stop_propagation();
                viewer(
                    MessageAction::ViewReactions(Some(viewer_key.clone())),
                    window,
                    cx,
                )
            })
            .child(reaction_key_element(&group.key, view, cx))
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

/// What a quote row above a message stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuoteKind {
    /// The message it replies to; a click scrolls there.
    Reply,
    /// The thread it belongs to, quoting the thread's first message after the
    /// previous client's `ThreadIndicator` (Thread icon and "Thread"); a click
    /// opens the thread.
    Thread,
}

/// The quoted message above a reply, in the previous client's Modern layout
/// (`ReplyModernWrap`): a 20 px row above the avatar row, indented by `indent`
/// (the avatar column), with a bend that runs from the avatar up into it. It
/// shows a small avatar, the sender's name in their colour and the snippet.
/// Clicking it scrolls to the original if it is loaded, or for
/// [`QuoteKind::Thread`] opens the thread.
#[allow(clippy::too_many_arguments)]
pub fn reply_quote(
    row: usize,
    reply: &ReplyPreview,
    kind: QuoteKind,
    indent: Pixels,
    avatar: Pixels,
    senders: &RoomSenders,
    handler: &ActionHandler,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (who, who_id, who_avatar, text) = match &reply.state {
        ReplyState::Ready {
            sender,
            sender_id,
            sender_avatar,
            snippet,
        } => (
            sender.clone(),
            sender_id.clone(),
            sender_avatar.clone(),
            snippet.clone(),
        ),
        ReplyState::Loading => (String::new(), String::new(), None, "Loading…".to_owned()),
        ReplyState::Unavailable => (
            String::new(),
            String::new(),
            None,
            "Original message not available".to_owned(),
        ),
    };
    let event_id = reply.event_id.clone();
    let handler = handler.clone();
    let color = sender::name_colour(&who_id, senders, cx, theme).unwrap_or(theme.foreground);
    let name_style = crate::views::styled_name::name_style_of(
        crate::state::AppState::global(cx).read(cx).profile(&who_id),
        cx,
    );
    let geometry = quote_geometry(f32::from(indent), f32::from(avatar));
    h_flex()
        .id(ElementId::NamedInteger("reply-quote".into(), row as u64))
        .relative()
        .h(px(20.))
        .min_w_0()
        .pl(indent)
        .gap(px(8.))
        .text_size(px(font_size::CAPTION))
        .cursor_pointer()
        // The bend: from the reply's avatar up and over to the quote.
        .child(
            div()
                .absolute()
                .left(px(geometry.bend_left))
                .top(px(geometry.bend_top))
                .w(px(geometry.bend_width))
                .h(px(geometry.bend_height))
                .border_l(px(1.5))
                .border_t(px(1.5))
                .border_color(theme.foreground.opacity(0.18))
                .rounded_tl(px(8.)),
        )
        .when(kind == QuoteKind::Thread, |el| {
            el.child(
                h_flex()
                    .id(ElementId::NamedInteger(
                        "thread-indicator".into(),
                        row as u64,
                    ))
                    .flex_none()
                    .gap(px(4.))
                    .opacity(0.3)
                    .hover(|style| style.opacity(0.5))
                    .text_size(px(font_size::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .child(icon(Icon::Thread, px(12.)))
                    .child("Thread"),
            )
        })
        .when(!who.is_empty(), |el| {
            el.child(
                h_flex()
                    .flex_none()
                    .max_w(px(200.))
                    .gap(px(4.))
                    .text_color(color)
                    .child(
                        Avatar::new(who.clone())
                            .seed(who_id)
                            .image(who_avatar)
                            .size(px(16.)),
                    )
                    .child(div().min_w_0().font_weight(FontWeight::BOLD).child(
                        crate::views::styled_name::styled_name(who, &name_style, None),
                    )),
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
            let action = match kind {
                QuoteKind::Reply => MessageAction::ScrollTo(event_id.clone()),
                QuoteKind::Thread => MessageAction::OpenThread,
            };
            handler(action, window, cx)
        })
        .into_any_element()
}

/// The marker of a thread with unread replies: the number of them, or a dot if
/// it is not known.
pub fn thread_unread_badge(unread: ThreadUnread, theme: &Theme) -> AnyElement {
    let label = thread_unread_count_label(unread.count).map(SharedString::from);
    unread_badge(label, unread.highlight, theme).into_any_element()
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
