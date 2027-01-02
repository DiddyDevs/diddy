//! Building blocks shared by the room timeline and the thread panel for
//! working with a message: the sender link, the hover bar, the context menu,
//! reaction chips, the quote of a replied-to message or of a thread, and the
//! emoji picker for reactions.

use std::rc::Rc;

use crate::theme::img;
use diddy_core::{
    Core, EventContent, EventItem, ReplyPreview, ReplyState, RoomLink, RoomSenders, ThreadUnread,
    TrustWarning, UserRef,
};
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, ClickEvent, ClipboardItem, Context, Div, ElementId, Entity, EntityId,
    EventEmitter, FontWeight, Hsla, MouseButton, Pixels, Point, SharedString, Stateful,
    Subscription, Window, anchored, deferred, div, px,
};

use super::timeline::sender;
use super::trust_mark;
use crate::components::sheet::PopoverSheet;
use crate::components::{
    Avatar, Button, IconButton, IconButtonSize, Tooltip, focus, h_flex, icon, unread_badge, v_flex,
};
use crate::copy_picture;
use crate::emoji::{
    BoardTab, EmojiBoard, EmojiBoardEvent, EmojiPicker, EmojiPickerEvent, PickedEmoji,
};
use crate::failed_action::FailedAction;
use crate::icons::Icon;
use crate::images;
use crate::media_cache;
use crate::message_model::{
    Available, ReactionChip, is_custom_reaction, not_sent_stacks, reaction_shortcode,
    reaction_tooltip, thread_reply_count_label, thread_unread_count_label,
};
use crate::theme::{ActiveTheme, Theme, font_size, fs, radius};
use crate::timeline_model::{ATTACHMENT_GAP, TEXT_MEASURE, ThreadLine, quote_geometry};
use crate::views::VerifySession;

/// What the user asked for on one message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageAction {
    /// Toggle this reaction.
    React(String),
    /// Open the emoji picker to choose a reaction.
    OpenPicker,
    Reply,
    ReplyInThread,
    /// Answer it in the direct chat with its sender.
    ReplyPrivately,
    /// Show the quoted message of another room (a private reply).
    OpenElsewhere {
        room_id: String,
        event_id: String,
    },
    Edit,
    Delete,
    Copy,
    /// Copy the part of the text that is selected.
    CopySelection,
    /// Copy the picture of the message.
    CopyPicture,
    /// Save the message's file.
    Download,
    /// Show the saved file in its folder.
    ShowInFolder,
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
    /// "Reply Privately" to a message of `room_id`, which `via` knows.
    ReplyPrivately {
        event: Box<EventItem>,
        room_id: String,
        via: Vec<String>,
    },
    /// A quote of a message of another room was clicked.
    OpenElsewhere {
        room_id: String,
        event_id: String,
    },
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
    /// A mention of a room, or a link to a message in it, was clicked.
    OpenRoom(RoomLink),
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

/// The standard emojis used most for reactions and in the picker, best first,
/// in the chosen skin tone.
pub fn recent_emojis(data_dir: &std::path::Path, cx: &mut App) -> Vec<String> {
    crate::emoji::standard_recents(data_dir.join("emoji-recents.json"), cx)
}

pub fn copy_text(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

/// "Copy Picture", "Download" and "Show in Folder" of a message's file.
pub fn file_action(event: &EventItem, action: &MessageAction, cx: &mut App) {
    let EventContent::Media(media) = &event.content else {
        return;
    };
    match action {
        MessageAction::CopyPicture => {
            let copying = copy_picture::copy(media, cx);
            cx.spawn(async move |cx| {
                if let Some(Err(error)) = copying.await {
                    cx.update(|cx| FailedAction::CopyPicture.tell(&error, cx));
                }
            })
            .detach();
        }
        MessageAction::Download => media_cache::save_from_menu(media, cx),
        MessageAction::ShowInFolder => media_cache::show_saved(&media.source, cx),
        _ => {}
    }
}

fn bar_button(
    id: impl Into<ElementId>,
    glyph: Icon,
    tip: &'static str,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    bar_cell(id, theme)
        .text_color(theme.foreground.opacity(0.8))
        .tooltip(move |_, cx| Tooltip::text(tip, cx))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx);
        })
        .child(icon(glyph, px(18.)))
        .into_any_element()
}

/// The box of one button of the action bar.
fn bar_cell(id: impl Into<ElementId>, theme: &Theme) -> Stateful<Div> {
    let (hover, pressed) = (
        theme.foreground.opacity(0.10),
        theme.foreground.opacity(0.16),
    );
    div()
        .id(id)
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::SMALL)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .active(move |style| style.bg(pressed))
}

/// Called with the click position when the "more" button of the hover bar is
/// pressed; the owner opens the message's menu there.
pub type MoreHandler = Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>;

/// The floating toolbar over a hovered message. `row` makes ids unique. Shows
/// the `quick` reactions, reaction, reply, thread and edit; the rest sits
/// behind the "more" button when the owner gives a handler for it, and next to
/// the others otherwise.
pub fn action_bar(
    row: usize,
    available: Available,
    quick: &[String],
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
        .gap(px(2.))
        .p(px(2.))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(theme.rim)
        .bg(theme.menu)
        .text_color(theme.foreground)
        .shadow(theme.shadow_1());
    if available.react && !quick.is_empty() {
        for (ix, emoji) in quick.iter().enumerate() {
            let handler = handler.clone();
            let key = emoji.clone();
            let tip = emoji.clone();
            bar = bar.child(
                bar_cell(
                    ElementId::NamedInteger("bar-reaction".into(), (row * 10 + ix) as u64),
                    theme,
                )
                .text_size(px(16.))
                .line_height(px(20.))
                .tooltip(move |_, cx| {
                    Tooltip::text(
                        diddy_i18n::t!("React with :{{code}}:", code = reaction_shortcode(&tip)),
                        cx,
                    )
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    handler(MessageAction::React(key.clone()), window, cx);
                })
                .child(emoji.clone()),
            );
        }
        bar = bar.child(
            div()
                .w(px(1.))
                .h(px(16.))
                .mx(px(2.))
                .bg(theme.foreground.opacity(0.12)),
        );
    }
    if available.react {
        bar = bar.child(button(
            "more-reactions",
            Icon::SmilePlus,
            diddy_i18n::t!("Add Reaction"),
            MessageAction::OpenPicker,
        ));
    }
    if available.reply {
        bar = bar.child(button(
            "reply",
            Icon::ReplyArrow,
            diddy_i18n::t!("Reply"),
            MessageAction::Reply,
        ));
    }
    if available.thread {
        bar = bar.child(button(
            "reply-in-thread",
            Icon::ThreadPlus,
            diddy_i18n::t!("Reply in Thread"),
            MessageAction::ReplyInThread,
        ));
    }
    if available.edit {
        bar = bar.child(button(
            "edit",
            Icon::Pencil,
            diddy_i18n::t!("Edit Message"),
            MessageAction::Edit,
        ));
    }
    match more {
        Some(more) if available.any() => {
            bar = bar.child(bar_button(
                ElementId::NamedInteger("more".into(), row as u64),
                Icon::VerticalDots,
                diddy_i18n::t!("More"),
                theme,
                move |event, window, cx| more(event.position(), window, cx),
            ));
        }
        _ => {
            if available.copy {
                bar = bar.child(button(
                    "copy",
                    Icon::File,
                    diddy_i18n::t!("Copy text"),
                    MessageAction::Copy,
                ));
            }
            if available.delete {
                bar = bar.child(button(
                    "delete",
                    Icon::Delete,
                    diddy_i18n::t!("Delete"),
                    MessageAction::Delete,
                ));
            }
        }
    }
    bar.into_any_element()
}

/// A reaction key as the chip shows it: the emoji, or the picture of a custom
/// emoji (an `mxc://` key) as tall as the text. `view` is redrawn once the
/// picture is there and when it moves ([`images::emoticon`]).
pub fn reaction_key_element(key: &str, view: Option<EntityId>, cx: &mut App) -> AnyElement {
    if !is_custom_reaction(key) {
        return div().child(key.to_owned()).into_any_element();
    }
    match images::emoticon(key, 20, view, cx) {
        Some(image) => img(image)
            .h(fs(font_size::CALLOUT))
            .max_w(px(150.))
            .object_fit(gpui::ObjectFit::Contain)
            .into_any_element(),
        // Loading, or not an image: keep the room for it.
        None => div().size(fs(font_size::CALLOUT)).into_any_element(),
    }
}

/// Reaction chips under a message: emoji and count, highlighted if ours,
/// with the names in a tooltip. Clicking toggles our reaction.
/// `add` comes after them, see [`add_reaction_room`].
#[allow(clippy::too_many_arguments)]
pub fn reaction_row(
    row: usize,
    event: &Rc<EventItem>,
    handler: &ActionHandler,
    interactive: bool,
    add: Option<AnyElement>,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<AnyElement> {
    if event.relations.reactions.is_empty() {
        return None;
    }
    let reactions = ReactionChip::for_event(event);
    let chips = reactions.enumerate().map(|(ix, chip)| {
        let group = chip.group();
        let handler = handler.clone();
        let toggle = chip.clone();
        let tip = chip.clone();
        let viewed = chip.clone();
        let viewer = handler.clone();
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
        chip_frame(ElementId::NamedInteger(
            "reaction".into(),
            (row * 100 + ix) as u64,
        ))
        .gap(px(6.))
        .border_color(border)
        .bg(fill)
        .text_color(text)
        .text_size(fs(font_size::CALLOUT))
        .when(interactive, |el| {
            focus::control(el, theme)
                .cursor_pointer()
                .hover(move |style| style.bg(fill_hover))
                .active(move |style| style.bg(fill_active))
                .on_click(move |_, window, cx| {
                    handler(MessageAction::React(toggle.group().key.clone()), window, cx)
                })
        })
        .tooltip(move |_, cx| Tooltip::text(SharedString::from(reaction_tooltip(tip.group())), cx))
        // Right-click opens the reaction viewer at this reaction.
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            cx.stop_propagation();
            viewer(
                MessageAction::ViewReactions(Some(viewed.group().key.clone())),
                window,
                cx,
            )
        })
        .child(reaction_key_element(&group.key, view, cx))
        .child(
            div()
                .text_size(fs(font_size::BODY))
                .font_weight(if group.own {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .child(group.count.to_string()),
        )
        .into_any_element()
    });
    Some(
        h_flex()
            .flex_wrap()
            .gap(px(4.))
            .pt(px(ATTACHMENT_GAP))
            .children(chips)
            .children(add.filter(|_| interactive))
            .into_any_element(),
    )
}

/// The button after the reactions of a message under the pointer.
pub fn add_reaction(row: usize, handler: &ActionHandler, theme: &Theme) -> AnyElement {
    let handler = handler.clone();
    let hover = theme.foreground.opacity(0.11);
    chip_frame(ElementId::NamedInteger("add-reaction".into(), row as u64))
        .border_color(theme.foreground.opacity(0.10))
        .bg(theme.foreground.opacity(0.06))
        .text_color(theme.foreground.opacity(0.8))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Add Reaction"), cx))
        .on_click(move |_, window, cx| handler(MessageAction::OpenPicker, window, cx))
        .child(icon(Icon::SmilePlus, px(ADD_ICON)))
        .into_any_element()
}

/// The room [`add_reaction`] takes, kept free for it. `place` notes where that is.
pub fn add_reaction_room(row: usize, place: AnyElement) -> AnyElement {
    let id = ElementId::NamedInteger("add-reaction-room".into(), row as u64);
    div()
        .relative()
        .flex_none()
        .child(chip_frame(id).child(div().size(px(ADD_ICON))).invisible())
        .child(place)
        .into_any_element()
}

const ADD_ICON: f32 = 16.;

/// The pill of a reaction: one size for all of them.
fn chip_frame(id: ElementId) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_none()
        .justify_center()
        .h(fs(28.))
        .min_w(fs(44.))
        .px(px(8.))
        .rounded_full()
        .border_1()
}

/// The line under a message that started a thread: who replied, how many
/// replies there are and when the last one came. Opens the thread.
pub fn thread_line(
    row: usize,
    line: &ThreadLine,
    last: Option<SharedString>,
    handler: &ActionHandler,
    theme: &Theme,
) -> AnyElement {
    let handler = handler.clone();
    let (hover, pressed) = (
        theme.foreground.opacity(0.09),
        theme.foreground.opacity(0.13),
    );
    let people = line.people.iter().enumerate().map(|(ix, user)| {
        div().when(ix > 0, |el| el.ml(px(-6.))).child(
            Avatar::new(user.name.clone())
                .seed(user.id.clone())
                .image(user.avatar_url.clone())
                .size(px(20.)),
        )
    });
    let content = h_flex()
        .id(ElementId::NamedInteger("thread-line".into(), row as u64))
        .min_w_0()
        .h(fs(32.))
        .pl(px(8.))
        .pr(px(6.))
        .gap(px(8.))
        .rounded(radius::SMALL)
        .bg(theme.foreground.opacity(0.05))
        .text_size(fs(font_size::BODY))
        .child(if line.people.is_empty() {
            icon(Icon::Thread, px(16.)).into_any_element()
        } else {
            h_flex().flex_none().children(people).into_any_element()
        })
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.primary)
                .child(thread_reply_count_label(line.replies)),
        )
        .children(last.map(|time| {
            div()
                .min_w_0()
                .truncate()
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::t!("Last reply {{time}}", time = time))
        }))
        .child(icon(Icon::ChevronRight, px(14.)).color(theme.muted_foreground));
    h_flex()
        .pt(px(ATTACHMENT_GAP))
        .child(
            focus::control(content, theme)
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .active(move |style| style.bg(pressed))
                .on_click(move |_, window, cx| handler(MessageAction::OpenThread, window, cx)),
        )
        .into_any_element()
}

type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Under a message that could not be sent: why, and what to do about it, in
/// `room` px at most.
#[allow(clippy::too_many_arguments)]
pub fn not_sent(
    row: usize,
    error: &str,
    verify: bool,
    on_retry: Option<Click>,
    on_remove: Option<Click>,
    room: f32,
    theme: &Theme,
) -> AnyElement {
    let stacked = not_sent_stacks(room);
    let id = |name: &'static str| ElementId::NamedInteger(name.into(), row as u64);
    let reason = SharedString::from(error.to_owned());
    let tip = reason.clone();
    let title = div()
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.danger)
        .child(diddy_i18n::t!("Not sent"));
    let why = div()
        .id(id("not-sent-why"))
        .min_w_0()
        .text_size(fs(font_size::CAPTION))
        .text_color(theme.muted_foreground)
        .child(reason);
    let buttons = [
        verify.then(|| {
            Button::new(id("verify"), diddy_i18n::t!("Verify"))
                .primary()
                .on_click(|_, window, cx| {
                    window.dispatch_action(VerifySession.boxed_clone(), cx);
                })
        }),
        on_retry.map(|click| {
            Button::new(id("retry"), diddy_i18n::t!("Retry"))
                .secondary()
                .on_click(click)
        }),
        on_remove.map(|click| Button::new(id("discard"), diddy_i18n::t!("Remove")).on_click(click)),
    ]
    .into_iter()
    .flatten();
    let sign = icon(Icon::Warning, px(16.)).color(theme.danger);
    let card = div()
        .min_w_0()
        .max_w(px(room.min(crate::views::file_card::CARD_WIDTH + 80.)))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(theme.danger.opacity(0.30))
        .bg(theme.danger.opacity(0.10))
        .text_size(fs(font_size::BODY))
        .line_height(fs(18.));
    let card = if stacked {
        // The whole reason, as a finger does not hover to read the rest of it.
        card.flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .child(
                h_flex()
                    .items_start()
                    .gap(px(8.))
                    .child(div().flex_none().pt(px(1.)).child(sign))
                    .child(v_flex().min_w_0().child(title).child(why)),
            )
            .child(h_flex().flex_wrap().gap(px(8.)).children(buttons))
    } else {
        card.flex()
            .items_center()
            .gap(px(8.))
            .pl(px(10.))
            .pr(px(4.))
            .py(px(4.))
            .child(sign)
            .child(title)
            .child(
                why.flex_1()
                    .truncate()
                    .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx)),
            )
            .children(buttons)
    };
    div()
        .max_w_full()
        .pt(px(ATTACHMENT_GAP))
        .child(card)
        .into_any_element()
}

/// Under a message that waits for the connection: nothing is wrong and nothing
/// to do, but one can take it back.
pub fn waiting(row: usize, on_remove: Option<Click>, theme: &Theme) -> AnyElement {
    let ink = theme.foreground;
    h_flex()
        .max_w_full()
        .flex_wrap()
        .gap_x(px(6.))
        .pt(px(3.))
        .text_size(fs(font_size::CAPTION))
        .line_height(fs(18.))
        .text_color(theme.muted_foreground)
        .child(diddy_i18n::t!("Not sent yet. Diddy keeps trying."))
        .children(on_remove.map(|click| {
            let remove = div()
                .id(ElementId::NamedInteger("discard".into(), row as u64))
                .cursor_pointer()
                .font_weight(FontWeight::MEDIUM)
                .hover(move |el| el.text_color(ink))
                .active(|el| el.opacity(0.6))
                .child(diddy_i18n::t!("Remove"));
            focus::control(remove, theme).on_click(click)
        }))
        .into_any_element()
}

/// What a quote row above a message stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuoteKind {
    /// The message it replies to; a click scrolls there.
    Reply,
    Thread,
}

/// What a quote says: nobody is named until the message is loaded.
pub(super) struct Quoted {
    pub who: String,
    pub who_id: String,
    pub who_avatar: Option<String>,
    pub text: String,
}

/// The name of the room `reply` quotes from, if it is another one that the
/// user is in.
pub(super) fn quoted_room(reply: &ReplyPreview, cx: &App) -> Option<String> {
    let room_id = reply.elsewhere.as_deref()?;
    let state = crate::state::AppState::global(cx).read(cx);
    state.mentioned_room(room_id).map(|room| room.name.clone())
}

/// Split the row's owned preview between the label and its click handler
/// without copying the strings a second time.
pub(super) fn quoted(reply: ReplyPreview) -> (Quoted, MessageAction) {
    let event_id = reply.event_id;
    let click = match reply.elsewhere {
        Some(room_id) => MessageAction::OpenElsewhere { room_id, event_id },
        None => MessageAction::ScrollTo(event_id),
    };
    let nobody = |text: &str| Quoted {
        who: String::new(),
        who_id: String::new(),
        who_avatar: None,
        text: text.to_owned(),
    };
    let label = match reply.state {
        ReplyState::Ready {
            sender,
            sender_id,
            sender_avatar,
            snippet,
            ..
        } => Quoted {
            who: sender,
            who_id: sender_id,
            who_avatar: sender_avatar,
            text: snippet,
        },
        ReplyState::Loading => nobody(diddy_i18n::t!("Loading…")),
        ReplyState::Unavailable => nobody(diddy_i18n::t!("Original message not available")),
    };
    (label, click)
}

/// The height of the quote above a message at 100 % text size.
const QUOTE_HEIGHT: f32 = 22.;

#[allow(clippy::too_many_arguments)]
pub fn reply_quote(
    row: usize,
    reply: ReplyPreview,
    trust: Option<TrustWarning>,
    kind: QuoteKind,
    indent: Pixels,
    avatar: Pixels,
    senders: &RoomSenders,
    handler: &ActionHandler,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let room = quoted_room(&reply, cx);
    let (label, click) = quoted(reply);
    let Quoted {
        who,
        who_id,
        who_avatar,
        text,
    } = label;
    let handler = handler.clone();
    let color = sender::name_colour(&who_id, senders, cx, theme).unwrap_or(theme.foreground);
    let name_style = crate::views::styled_name::name_style_of(
        crate::state::AppState::global(cx).read(cx).profile(&who_id),
        cx,
    );
    let scale = f32::from(crate::theme::text_scale(cx)) / 100.;
    let geometry = quote_geometry(f32::from(indent), f32::from(avatar), QUOTE_HEIGHT * scale);
    h_flex()
        .id(ElementId::NamedInteger("reply-quote".into(), row as u64))
        .relative()
        .h(px(QUOTE_HEIGHT * scale))
        .min_w_0()
        .max_w(indent + px(TEXT_MEASURE * scale))
        .pl(indent)
        .gap(px(6.))
        .text_size(fs(font_size::CAPTION))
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
                    .text_color(theme.muted_foreground)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(Icon::Thread, px(12.)))
                    .child(diddy_i18n::t!("Thread")),
            )
        })
        .when(!who.is_empty(), |el| {
            el.child(
                h_flex()
                    .flex_none()
                    .max_w(px(200.))
                    .gap(px(6.))
                    .text_color(color)
                    .child(
                        Avatar::new(who.clone())
                            .seed(who_id)
                            .image(who_avatar)
                            .size(px(16.)),
                    )
                    .child(div().min_w_0().font_weight(FontWeight::SEMIBOLD).child(
                        crate::views::styled_name::styled_name(who, &name_style, None),
                    )),
            )
        })
        .children(room.map(|room| {
            div()
                .flex_none()
                .max_w(px(140.))
                .truncate()
                .text_color(theme.muted_foreground)
                .child(format!("· {room}"))
        }))
        .children(trust_mark::sign(
            ElementId::NamedInteger("reply-quote-trust".into(), row as u64),
            trust,
            theme,
        ))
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
                QuoteKind::Reply => click.clone(),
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
/// for one message or an emoji for a text.
pub struct ReactionPicker {
    picker: Entity<EmojiPicker>,
    position: Point<Pixels>,
    _subscription: Subscription,
}

impl ReactionPicker {
    /// Offers the standard emoji and the custom ones that `room_id` can use.
    /// `on_done` is called with the message's event id, what was chosen (`None`
    /// if nothing was) and whether more is to be chosen (Shift); if not, it
    /// should close the picker by dropping `self`.
    pub fn open<V: 'static>(
        event_id: String,
        core: &Core,
        room_id: String,
        window: &mut Window,
        cx: &mut Context<V>,
        on_done: impl Fn(&mut V, &str, Option<&PickedEmoji>, bool, &mut Window, &mut Context<V>)
        + 'static,
    ) -> Self {
        let recents = core.data_dir().join("emoji-recents.json");
        let picker = cx.new(|cx| EmojiPicker::new(recents, window, cx));
        picker.update(cx, |picker, cx| picker.focus_search(window, cx));
        let subscription = cx.subscribe_in(
            &picker,
            window,
            move |this, _, event: &EmojiPickerEvent, window, cx| {
                let (picked, more) = match event {
                    EmojiPickerEvent::Picked { emoji, more } => (Some(emoji), *more),
                    EmojiPickerEvent::Dismissed => (None, false),
                };
                on_done(this, &event_id, picked, more, window, cx)
            },
        );
        let packs = core.sticker_packs(Some(room_id));
        let weak = picker.downgrade();
        cx.spawn(async move |_, cx| match packs.await {
            Ok(packs) => {
                weak.update(cx, |picker, cx| picker.set_packs(&packs, cx))
                    .ok();
            }
            Err(err) => tracing::warn!("loading the custom emoji failed: {err:#}"),
        })
        .detach();
        Self {
            picker,
            position: window.mouse_position(),
            _subscription: subscription,
        }
    }

    /// For a place that takes one emoji: Shift does not keep the picker open.
    pub fn single(self, cx: &mut App) -> Self {
        self.picker.update(cx, |picker, _| picker.set_single());
        self
    }

    /// `on_dismiss` runs on a click outside the picker.
    pub fn render(
        &self,
        on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
        cx: &App,
    ) -> AnyElement {
        float(self.picker.clone().into(), self.position, on_dismiss, cx)
    }
}

/// The board of emoji and stickers floating at the click that opened it, for a
/// composer in a panel too narrow to hold it.
pub struct FloatingBoard {
    board: Entity<EmojiBoard>,
    position: Point<Pixels>,
    _subscription: Subscription,
}

impl FloatingBoard {
    /// Offers the emoji, and the custom ones and stickers that `room_id` can
    /// use. `on_done` is called with what was chosen or that nothing was; it
    /// should close the board by dropping `self`.
    pub fn open<V: 'static>(
        core: &Core,
        room_id: String,
        window: &mut Window,
        cx: &mut Context<V>,
        on_done: impl Fn(&mut V, &EmojiBoardEvent, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let recents = core.data_dir().join("emoji-recents.json");
        let board = cx.new(|cx| EmojiBoard::new(BoardTab::Emoji, recents, window, cx));
        let subscription = cx.subscribe_in(
            &board,
            window,
            move |this, _, event: &EmojiBoardEvent, window, cx| {
                if !matches!(event, EmojiBoardEvent::TabChanged(_)) {
                    on_done(this, event, window, cx);
                }
            },
        );
        let packs = core.sticker_packs(Some(room_id));
        let weak = board.downgrade();
        cx.spawn(async move |_, cx| {
            let packs = packs.await.unwrap_or_else(|err| {
                tracing::warn!("loading the custom emoji and stickers failed: {err:#}");
                Vec::new()
            });
            weak.update(cx, |board, cx| board.set_packs(packs, cx)).ok();
        })
        .detach();
        Self {
            board,
            position: window.mouse_position(),
            _subscription: subscription,
        }
    }

    /// `on_dismiss` runs on a click outside the board.
    pub fn render(
        &self,
        on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
        cx: &App,
    ) -> AnyElement {
        float(self.board.clone().into(), self.position, on_dismiss, cx)
    }
}

/// `picker` at `position`, or from the bottom on a phone.
fn float(
    picker: AnyView,
    position: Point<Pixels>,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    if crate::state::on_phone(cx) {
        return PopoverSheet::new("reaction-picker-sheet", picker, on_dismiss).into_any_element();
    }
    deferred(
        anchored()
            .position(position)
            .snap_to_window_with_margin(px(8.))
            .child(
                div()
                    .id("reaction-picker")
                    .occlude()
                    .on_mouse_down_out(move |_, window, cx| on_dismiss(window, cx))
                    .child(picker),
            ),
    )
    .with_priority(2)
    .into_any_element()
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

/// The corners of the bar over the field of a phone.
pub const PHONE_BAR_CORNER: f32 = 22.;

pub fn composer_bar(
    chip: ComposerChip,
    on_glass: bool,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let muted = theme.muted_foreground;
    if theme.cell.is_some() {
        return phone_composer_bar(chip, on_glass, on_cancel, theme);
    }
    let line = || {
        h_flex()
            .min_w_0()
            .gap(px(4.))
            .text_size(fs(font_size::CAPTION))
            .line_height(fs(17.))
    };
    let below = |text: String| {
        div()
            .truncate()
            .text_size(fs(font_size::CAPTION))
            .line_height(fs(17.))
            .text_color(muted)
            .child(text)
    };
    let (accent, first, second) = match chip {
        ComposerChip::Reply {
            name,
            color,
            text,
            in_thread,
        } => (
            color,
            line()
                .child(icon(Icon::ReplyArrow, px(14.)).color(muted))
                .child(div().flex_none().text_color(muted).child(if in_thread {
                    diddy_i18n::t!("Replying in thread to")
                } else {
                    diddy_i18n::t!("Replying to")
                }))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(name),
                ),
            below(text),
        ),
        ComposerChip::Edit => (
            theme.primary,
            line()
                .child(icon(Icon::Pencil, px(14.)).color(muted))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(diddy_i18n::t!("Editing message")),
                ),
            below(diddy_i18n::t!("Press Escape to cancel.").to_owned()),
        ),
    };
    h_flex()
        .mt(px(7.))
        .mx(px(7.))
        .pl(px(8.))
        .pr(px(4.))
        .py(px(4.))
        .gap(px(8.))
        .min_w_0()
        .items_stretch()
        .rounded(crate::theme::radius::SMALL)
        .bg(theme.foreground.opacity(0.05))
        .child(div().flex_none().w(px(3.)).rounded_full().bg(accent))
        .child(v_flex().flex_1().min_w_0().child(first).child(second))
        .child(
            div().flex().flex_none().items_center().child(
                IconButton::new(
                    "composer-bar-cancel",
                    Icon::Cross,
                    diddy_i18n::t!("Cancel (Esc)"),
                )
                .size(IconButtonSize::Small)
                .on_click(move |_, window, cx| on_cancel(window, cx)),
            ),
        )
        .into_any_element()
}

/// One quiet line over the field of a phone: what the next message is about, and the way out.
/// What is answered or changed, over the field of a phone and as round as it is. On the glass of
/// the system it needs no fill.
fn phone_composer_bar(
    chip: ComposerChip,
    on_glass: bool,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let muted = theme.muted_foreground;
    let (accent, what, name, text) = match chip {
        ComposerChip::Reply {
            name,
            color,
            text,
            in_thread,
        } => (
            color,
            if in_thread {
                diddy_i18n::t!("Replying in thread to")
            } else {
                diddy_i18n::t!("Replying to")
            },
            Some(name),
            Some(text).filter(|text| !text.is_empty()),
        ),
        ComposerChip::Edit => (theme.primary, diddy_i18n::t!("Editing message"), None, None),
    };
    let title = h_flex()
        .min_w_0()
        .gap(px(4.))
        .child(div().flex_none().child(what))
        .children(name.map(|name| {
            div()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(accent)
                .child(name)
        }));
    h_flex()
        .w_full()
        .min_h(px(PHONE_BAR_CORNER * 2.))
        .pl(px(16.))
        .pr(px(4.))
        .py(px(6.))
        .gap(px(10.))
        .when(!on_glass, |el| {
            el.rounded(px(PHONE_BAR_CORNER)).bg(theme.surface_variant)
        })
        .text_size(px(13.))
        .line_height(px(17.))
        .text_color(muted)
        .child(
            div()
                .flex_none()
                .w(px(3.))
                .h(px(if text.is_some() { 32. } else { 18. }))
                .rounded_full()
                .bg(accent),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(title)
                .children(text.map(|text| {
                    div()
                        .truncate()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(theme.foreground)
                        .child(text)
                })),
        )
        .child(
            IconButton::new("composer-bar-cancel", Icon::Cross, diddy_i18n::t!("Cancel"))
                .on_click(move |_, window, cx| on_cancel(window, cx)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_quote_reuses_the_preview_buffers_and_keeps_the_destination() {
        let snippet = String::from("edited answer");
        let event_id = String::from("$original");
        let text_ptr = snippet.as_ptr();
        let event_ptr = event_id.as_ptr();
        let reply = ReplyPreview {
            event_id,
            elsewhere: Some("!other:example.org".into()),
            state: ReplyState::Ready {
                sender: "Ada".into(),
                sender_id: "@ada:example.org".into(),
                sender_avatar: Some("mxc://example.org/avatar".into()),
                snippet,
                sent_ms: 10,
                trust: None,
            },
        };
        let (label, click) = quoted(reply);
        assert_eq!(label.text.as_ptr(), text_ptr);
        assert_eq!(label.who, "Ada");
        assert_eq!(label.who_id, "@ada:example.org");
        assert_eq!(
            label.who_avatar.as_deref(),
            Some("mxc://example.org/avatar")
        );
        let MessageAction::OpenElsewhere { room_id, event_id } = click else {
            panic!("a private reply must open the original room");
        };
        assert_eq!(room_id, "!other:example.org");
        assert_eq!(event_id.as_ptr(), event_ptr);
    }

    #[test]
    fn an_unavailable_quote_keeps_its_local_target_without_naming_a_sender() {
        let (label, click) = quoted(ReplyPreview {
            event_id: "$local".into(),
            elsewhere: None,
            state: ReplyState::Unavailable,
        });
        assert!(label.who.is_empty());
        assert!(label.who_id.is_empty());
        assert!(label.who_avatar.is_none());
        assert_eq!(click, MessageAction::ScrollTo("$local".into()));
    }
}
