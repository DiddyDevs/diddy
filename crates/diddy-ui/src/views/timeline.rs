//! The message list of the selected room: a virtual list that renders only the
//! visible rows, sticks to the bottom, loads history when scrolled to the top
//! and keeps the room's read receipt up to date.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use web_time::Instant;

use diddy_core::{
    CoreEvent, EventContent, EventItem, ItemKind, PAGINATION_BATCH, RoomPermissions, RoomSenders,
    SendState, TimelineFilter, TimelineItem, TimelineUpdate, is_pinned,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Corners, ElementId, Entity, EventEmitter, Focusable, FollowMode,
    FontWeight, ListAlignment, ListScrollEvent, ListState, MouseButton, MouseDownEvent, Pixels,
    Point, SharedString, Subscription, Task, Window, canvas, div, list, px,
};

pub(super) mod dividers;
pub(super) mod floats;
pub(super) mod sender;

use super::link_cards;
use super::media_message::{self, CaptionPlace, covers_the_edge, render_media};
use super::message_actions::{
    self as actions, ActionHandler, MessageAction, MessageIntent, ReactionPicker,
};
use super::message_cards::{self, card_key};
use super::message_fallback::{fallback_line, location_content};
use super::message_menu::{Lifted, MenuSubject, message_menu, phone_message_menu};
use super::messenger;
use super::phone;
use super::poll_card::PollCard;
use super::reaction_viewer::{self, ReactionViewer};
use super::trust_mark;
use crate::failed_action::FailedAction;
use crate::message_hover_model::{MessageHover, Part, Spot};
use crate::message_menu_model::{bar_reactions, event_permalink};
use crate::message_model::{
    Available, edit_outgoing, is_for_me, last_editable, message_text, outgoing_text, quote_warning,
    thread_root_quote_from_event,
};
use crate::messenger_model::{self, BarPlace};
use crate::moving_layer_model::Depth;
use crate::phone_model::let_go::Way;
use crate::phone_model::swipe::Swipe;

use crate::unread_line_model::{self, Goal, UnreadLine};
use crate::unsaved_edit_model::{EditPlace, UnsavedEdit, UnsavedEdits};
use crate::unseen_model::{Unseen, latest_label};

use super::message_body::{
    Bodies, CachedBody, JUMBO_EMOJI_SIZE, TextLook, mention_context, message_body,
};
use crate::components::bounce::{Scrolls, bounce, list_room};
use crate::components::{
    Avatar, Button, EmptyState, IconButton, Spinner, Tooltip, h_flex, icon, v_flex,
};
use crate::drawn_rows_model::DrawnRows;
use crate::emoji;
use crate::icons::Icon;
use crate::rich_text::{MentionContext, RichText};
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::timeline_model::{
    self as model, IndexBatch, LoadFailure, RowChange, TimeContext, TimeLabelCache, TimelineIndex,
    diff_groups, is_group_start, wants_newer_page,
};

mod cover;
mod edit_field;
mod edit_save;
mod layers;
mod left_rooms;
mod moving;
mod opening;
pub(super) mod retention;
pub(super) mod reveal;
mod rows;
mod state_rows;
mod typing;
mod unsaved;
mod warm;

use crate::read_request_model::{ReadRequests, Ticket};
use crate::room_loading_model::{Again, Body, FULL_ROWS, Loading, MissedJump, Visit};
use crate::warm_rooms_model::WarmRooms;
use edit_field::{EditField, EditFieldEvent};
use edit_save::Submission;
pub use layers::with_layers;
use layers::{BarSide, Floats, HoverLayer, HoverRow, HoverRows, SENDING, TINT};
use left_rooms::LeftRooms;
pub(super) use moving::{Lift, Moves};
use moving::{MovingLayer, MovingRows};
use opening::Opening;
use reveal::{hold_at_end, reveal_row, shows_end, start_at_row};
pub use typing::TypingPill;

/// Back-pagination starts when this many rows or fewer are above the viewport.
const PAGINATE_WITHIN_ROWS: usize = 6;

const HIGHLIGHT_FOR: Duration = Duration::from_secs(2);

/// How long the rows of the last page of newer messages may take to come after the answer that it
/// is the last one.
const LAST_ROWS_WITHIN: Duration = Duration::from_secs(1);

/// Rows rendered beyond the viewport so scrolling does not show blanks.
const OVERDRAW: Pixels = px(600.);

struct InlineEdit {
    event_id: String,
    /// What the message said and whom it linked to, to skip sending an
    /// unchanged edit.
    original: String,
    named: Vec<diddy_core::Mention>,
    field: Entity<EditField>,
    /// Only one save can be in flight per field.
    saving: bool,
    /// Why the last save failed; the text stays in the editor.
    error: Option<SharedString>,
    /// The revision of the field that came back with the room.
    returned: Option<u64>,
    _subscription: Subscription,
}

struct CachedReaders {
    own_id: Option<String>,
    readers: Option<Rc<super::workspace::Readers>>,
}

pub struct TimelineView {
    state: Entity<AppState>,
    /// The room whose items are shown; follows `AppState::selected_room`.
    room_id: Option<String>,
    items: Vec<TimelineItem>,
    /// Shared handles to event items, populated lazily per rendered row so
    /// frames clone an `Rc` instead of deep-cloning `EventItem`.
    event_rcs: Vec<Option<Rc<EventItem>>>,
    /// O(1) lookups for events and sender names.
    index: TimelineIndex,
    /// Formatted header and day labels cached for the active date/clock format.
    time_labels: TimeLabelCache<SharedString>,
    /// Cached readers of our newest sent message, invalidated when `items`
    /// changes so typing and cursor blinks in the workspace never rescan.
    readers_cache: RefCell<Option<CachedReaders>>,
    /// Has a row for each item that draws something, see `rows`.
    list: ListState,
    /// Which items those are.
    rows: DrawnRows,
    /// How much of the top and of the bottom lies under something that floats over it, as the bars
    /// of glass on a phone. What is there shows through, but the ends of the messages keep clear.
    under: (Pixels, Pixels),
    /// How far the messages of the room have come.
    load: Loading,
    /// The rooms left last, to show at once when they are opened again.
    left_rooms: LeftRooms,
    /// Which rooms' newest messages are read ahead into `left_rooms`.
    warm: WarmRooms,
    /// When it goes off, and the timer.
    warm_timer: Option<(web_time::Instant, Task<()>)>,
    /// What [`Self::follow_core`] has seen last.
    rooms_revision: Option<u64>,
    online: bool,
    /// Where the "New Messages" line is.
    unread_line: UnreadLine,
    /// Whether the server counted unread messages in the room when last looked.
    had_unread: bool,
    /// How long the room took to show, for the log.
    opening: Opening,
    /// The event to scroll to once the core has sent the messages with it, or to
    /// stay at while it brings what is new in a room that was opened there.
    jump_target: Option<String>,
    /// The rows are still those around an event, and the reader has got to their end: the live
    /// ones that replace them are to show where these do.
    from_around: bool,
    /// The message that was jumped to, highlighted for [`HIGHLIGHT_FOR`].
    highlight: Option<String>,
    /// Tells the timer of an older highlight apart from the current one.
    highlight_seq: u64,
    /// The newest [`crate::state::EventTarget`] already handled.
    handled_target: u64,
    at_bottom: bool,
    /// A row was brought on screen: whether the end still shows is known once
    /// the list was laid out.
    revealed: bool,
    /// Event the room was last marked as read up to.
    reads: ReadRequests,
    /// Who is typing, drawn over the messages by the workspace.
    typing: Entity<TypingPill>,
    /// The message under the pointer.
    hover: MessageHover,
    /// What shows at the rows on screen while the pointer is on them.
    hover_rows: HoverRows,
    /// Draws that over the messages, see [`layers`].
    hover_layer: Entity<HoverLayer>,
    /// The chips, notices and placeholders over the messages.
    floats: Entity<Floats>,
    /// What moves under the messages, and the view that paints it there.
    moving: MovingRows,
    moving_layer: Entity<MovingLayer>,
    /// The message a finger drags aside to reply.
    swipe: Swipe,
    /// The room whose composer is replaced by a bar: nothing is answered there.
    read_only: Option<String>,
    /// The messages that came in below what is on screen.
    unseen: Unseen,
    /// The columns of the rows at the current text size.
    columns: model::Columns,
    /// How wide the rows are.
    width: f32,
    /// Parsed message bodies by item id, with the source they were parsed
    /// from so edits are re-parsed. Also keeps revealed spoilers across frames.
    rich: Bodies,
    /// What we may do in the open room; decides which message actions show.
    permissions: RoomPermissions,
    /// Power tags, bots and via servers of the open room.
    senders: RoomSenders,
    /// The room's pinned event ids, for "Pin" or "Unpin" in the message menu.
    pinned: Vec<String>,
    /// The right-click menu: where it opened and for which message.
    menu: Option<(Point<Pixels>, Rc<EventItem>)>,
    /// The text that was selected when the menu opened: clicking the menu
    /// already deselects it, but "Copy" still copies it.
    menu_selection: Option<String>,
    /// The most used emojis, read when the menu opened, for its quick reactions.
    menu_recents: Vec<String>,
    /// The reaction viewer, while open.
    viewer: Option<ReactionViewer>,
    picker: Option<ReactionPicker>,
    /// Polls whose last vote could not be sent.
    failed_votes: std::collections::HashSet<String>,
    editing: Option<InlineEdit>,
    /// What is typed there, for when something else takes its place before it is saved.
    edits: Entity<UnsavedEdits>,
    /// Whether a page hides the room.
    covered: bool,
    /// Runs of room updates folded into one row, and the ones shown open.
    runs: Rc<Vec<crate::state_rows_model::UpdateRun>>,
    open_runs: HashSet<String>,
    /// Creator, predecessor and invite permission, for the room intro.
    intro: Option<diddy_core::RoomIntroInfo>,
    /// Whether that was asked for since the room was opened.
    intro_asked: bool,
    joining_old_room: bool,
    /// Which events the timeline settings hide, and the room's retention time.
    filter: TimelineFilter,
    /// The age at which the room's messages are hidden.
    hide_after: Option<u64>,
    /// Wakes when the next message is that old.
    expiry_timer: Option<Task<()>>,
    /// The "Message Spacing" setting.
    spacing: diddy_core::settings::MessageSpacing,
    /// The "Message Layout" setting.
    layout: diddy_core::settings::MessageLayout,
    /// The room is a direct chat: in Messenger, nobody has to be named there.
    direct: bool,
    /// The newest item somebody else has read up to, for the ticks of Messenger.
    read_up_to: messenger_model::ReadPosition,
}

impl EventEmitter<MessageIntent> for TimelineView {}

impl TimelineView {
    pub(super) fn loaded_messages(&self, room: &str) -> (&[TimelineItem], &TimelineFilter) {
        if self.room_id() == Some(room) {
            (&self.items, &self.filter)
        } else {
            (&[], &self.filter)
        }
    }

    pub fn room_id(&self) -> Option<&str> {
        self.room_id.as_deref()
    }

    /// The files of the messages shown, for the viewers' names, dates and
    /// arrows.
    pub fn viewer_entries(&self) -> Vec<super::image_viewer::ViewerEntry> {
        super::image_viewer::viewer_entries(&self.items, &self.filter, self.permissions())
    }

    /// Begins a reply to one of the messages, as its menu does.
    pub fn reply_to(&mut self, event_id: &str, cx: &mut Context<Self>) {
        let event = self.items.iter().find_map(|item| match &item.kind {
            ItemKind::Event(event) if event.event_id.as_deref() == Some(event_id) => Some(event),
            _ => None,
        });
        if let Some(event) = event {
            cx.emit(MessageIntent::Reply(Box::new(EventItem::clone(event))));
        }
    }

    pub fn new(edits: Entity<UnsavedEdits>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::memory_report::count_messages(cx, Self::message_counts);
        let state = AppState::global(cx);
        cx.observe_in(&state, window, |this, state, window, cx| {
            this.sync_room(window, cx);
            this.follow_event_target(cx);
            this.follow_core(window.is_window_active(), cx);
            // Messages that arrived behind a page count as read once it closes.
            let covered = state.read(cx).page.is_some();
            if std::mem::replace(&mut this.covered, covered) && !covered {
                this.mark_read(window.is_window_active(), cx);
            }
            // The workspace draws the timeline as a cached view (#533), so it
            // redraws only when notified: the rows read the app state
            // (profiles, own ID, permissions).
            cx.notify();
        })
        .detach();
        redraw_on(&state, cx, |this: &Self, change, _| match change {
            StateChange::Profile(id) => this.index.shows_sender(id) || this.rich.mention(id),
            _ => false,
        });
        cx.subscribe(&state, |this, _, change: &StateChange, cx| {
            if *change == StateChange::RoomActivity {
                this.warm_soon(cx);
                this.follow_unread(cx);
            }
        })
        .detach();
        // The message menu reads whether a message is saved.
        let saved = crate::saved_store::store(cx);
        cx.observe(&saved, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&state, window, |this, _, event: &CoreEvent, window, cx| {
            this.on_core_event(event, window, cx)
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            // The computer may have slept.
            this.expire(cx);
            this.mark_read(window.is_window_active(), cx)
        })
        .detach();

        let handled_target = state.read(cx).shown_target;
        cx.observe(&crate::settings::store(cx), |this, _, cx| {
            let filter = TimelineFilter {
                expired_before_ms: this.filter.expired_before_ms,
                ..TimelineFilter::from_settings(&crate::settings::current(cx))
            };
            let settings = crate::settings::current(cx);
            let spacing_changed = std::mem::replace(&mut this.spacing, settings.message_spacing)
                != settings.message_spacing;
            let layout_changed = std::mem::replace(&mut this.layout, settings.message_layout)
                != settings.message_layout;
            if std::mem::replace(&mut this.filter, filter) != filter {
                this.reset_rows();
                this.refresh_runs();
                cx.notify();
            } else if spacing_changed || layout_changed {
                this.list.remeasure();
                cx.notify();
            }
        })
        .detach();

        let list = ListState::new(0, ListAlignment::Bottom, OVERDRAW);
        list.set_follow_mode(FollowMode::Tail);
        let view = cx.weak_entity();
        list.set_scroll_handler(move |event, window, cx| {
            let active = window.is_window_active();
            view.update(cx, |this, cx| this.on_scroll(event, active, cx))
                .ok();
        });
        let view = cx.weak_entity();
        let hover_layer = cx.new(|_| HoverLayer(view.clone()));
        let floats = cx.new(|_| Floats(view.clone()));
        let moving = MovingRows::default();
        let moving_layer = cx.new(|_| MovingLayer {
            rows: moving.clone(),
            timeline: view,
        });

        Self {
            state,
            room_id: None,
            items: Vec::new(),
            event_rcs: Vec::new(),
            index: TimelineIndex::default(),
            time_labels: TimeLabelCache::default(),
            readers_cache: RefCell::new(None),
            list,
            rows: DrawnRows::default(),
            load: Loading::default(),
            left_rooms: LeftRooms::default(),
            warm: WarmRooms::default(),
            warm_timer: None,
            rooms_revision: None,
            online: false,
            unread_line: UnreadLine::default(),
            had_unread: false,
            opening: Opening::default(),
            jump_target: None,
            from_around: false,
            highlight: None,
            highlight_seq: 0,
            handled_target,
            at_bottom: true,
            revealed: false,
            reads: ReadRequests::default(),
            typing: cx.new(|_| TypingPill::default()),
            under: Default::default(),
            hover: MessageHover::default(),
            hover_rows: HoverRows::default(),
            hover_layer,
            floats,
            moving,
            moving_layer,
            swipe: Swipe::default(),
            read_only: None,
            unseen: Unseen::default(),
            columns: model::columns(1., false),
            width: 0.,
            rich: Bodies::default(),
            permissions: RoomPermissions::default(),
            senders: RoomSenders::default(),
            pinned: Vec::new(),
            menu: None,
            menu_selection: None,
            menu_recents: Vec::new(),
            viewer: None,
            picker: None,
            failed_votes: Default::default(),
            editing: None,
            edits,
            covered: false,
            runs: Rc::default(),
            open_runs: HashSet::new(),
            intro: None,
            intro_asked: false,
            joining_old_room: false,
            filter: TimelineFilter::from_settings(&crate::settings::current(cx)),
            hide_after: None,
            expiry_timer: None,
            spacing: crate::settings::get(cx).message_spacing,
            layout: crate::settings::get(cx).message_layout,
            direct: false,
            read_up_to: messenger_model::ReadPosition::default(),
        }
    }

    /// The power tags and bots of the open room, for names outside the
    /// timeline (the reply chip of the composer).
    pub fn senders(&self) -> &RoomSenders {
        &self.senders
    }

    /// Sets what floats over the `top` and the `bottom` of the messages.
    pub fn lie_under(&mut self, top: Pixels, bottom: Pixels, cx: &mut Context<Self>) {
        let before = std::mem::replace(&mut self.under, (top, bottom));
        if before.0 != top {
            // The first row keeps clear of it.
            self.remeasure_first();
        }
        if before != self.under {
            cx.notify();
        }
    }

    /// "Ava is typing…", to draw over the messages.
    pub fn typing_pill(&self) -> Entity<TypingPill> {
        self.typing.clone()
    }

    /// Who has read our last message, for the "Seen by" row under the composer.
    pub fn readers(&self, own_id: Option<&str>) -> Option<Rc<super::workspace::Readers>> {
        if let Some(cached) = self.readers_cache.borrow().as_ref()
            && cached.own_id.as_deref() == own_id
        {
            return cached.readers.clone();
        }
        let readers = super::workspace::latest_readers(&self.items, own_id).map(Rc::new);
        *self.readers_cache.borrow_mut() = Some(CachedReaders {
            own_id: own_id.map(str::to_owned),
            readers: readers.clone(),
        });
        readers
    }

    pub(super) fn invalidate_readers(&mut self) {
        self.read_up_to.invalidate();
        *self.readers_cache.borrow_mut() = None;
    }

    /// Our newest message that can still be edited (for the Up key).
    pub fn last_own_editable(&self) -> Option<EventItem> {
        last_editable(&self.items, self.filter.expired_before_ms).cloned()
    }

    /// What the room accepts from us. One that was replaced has no composer to
    /// answer in, whatever its power levels say.
    fn permissions(&self) -> RoomPermissions {
        let read_only = self.read_only.is_some() && self.read_only == self.room_id;
        RoomPermissions {
            can_send_message: self.permissions.can_send_message && !read_only,
            ..self.permissions
        }
    }

    fn load_permissions(&self, room_id: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().room_permissions(room_id.clone());
        cx.spawn(async move |this, cx| match request.await {
            Ok(permissions) => {
                this.update(cx, |this, cx| {
                    if this.is_current(&room_id) && this.permissions != permissions {
                        this.permissions = permissions;
                        cx.notify();
                    }
                })
                .ok();
            }
            Err(err) => tracing::warn!("loading the room permissions failed: {err:#}"),
        })
        .detach();
    }

    fn set_pinned(&self, event_id: String, pin: bool, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let request = self
            .state
            .read(cx)
            .core()
            .set_pinned(room_id, event_id, pin);
        // The pins after that come as `CoreEvent::Pins`.
        cx.spawn(async move |_, cx| {
            if let Err(err) = request.await {
                cx.update(|cx| FailedAction::pinning(pin).tell(&err, cx));
            }
        })
        .detach();
    }

    /// Whether the composer of `room_id` is there to answer in.
    pub fn set_writable(&mut self, room_id: &str, writable: bool, cx: &mut Context<Self>) {
        let read_only = (!writable).then(|| room_id.to_owned());
        if self.is_current(room_id) && self.read_only != read_only {
            self.read_only = read_only;
            cx.notify();
        }
    }

    /// Whether swiping `event` answers it: as its menu offers, where there is a composer.
    fn can_swipe(&self, event: &EventItem) -> bool {
        let edited = self
            .editing
            .as_ref()
            .is_some_and(|edit| event.event_id.as_deref() == Some(edit.event_id.as_str()));
        !edited && self.available(event).reply
    }

    /// What the hover bar and the menu offer for `event`.
    fn available(&self, event: &EventItem) -> Available {
        let mut available = Available::for_event(event, self.permissions(), false);
        available.pinned = is_pinned(event.event_id.as_deref(), &self.pinned);
        available.in_direct_chat(self.direct);
        available
    }

    fn toggle_reaction(
        &self,
        event_id: String,
        (key, shortcode): (String, Option<String>),
        cx: &mut Context<Self>,
    ) {
        if let Some(room_id) = self.room_id.clone() {
            let request = self
                .state
                .read(cx)
                .core()
                .toggle_reaction(room_id, None, event_id, key, shortcode);
            // Only taking one back fails here: a new one is queued, and a
            // refusal of that is told when it comes.
            cx.spawn(async move |_, cx| {
                if let Err(err) = request.await {
                    cx.update(|cx| FailedAction::React.tell(&err, cx));
                }
            })
            .detach();
        }
    }

    fn vote(&mut self, event_id: String, answers: Vec<String>, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        self.failed_votes.remove(&event_id);
        let request =
            self.state
                .read(cx)
                .core()
                .vote_poll(room_id, None, event_id.clone(), answers);
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                tracing::warn!("voting failed: {err:#}");
                this.update(cx, |this, cx| {
                    this.failed_votes.insert(event_id);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    fn end_poll(&self, event_id: String, cx: &mut Context<Self>) {
        if let Some(room_id) = self.room_id.clone() {
            let request = self.state.read(cx).core().end_poll(room_id, None, event_id);
            cx.spawn(async move |_, cx| {
                if let Err(err) = request.await {
                    cx.update(|cx| FailedAction::EndPoll.tell(&err, cx));
                }
            })
            .detach();
        }
    }

    /// Scrolls to `event_id` and highlights it. If it is not loaded, shows
    /// the messages around it instead of the live timeline.
    fn scroll_to_event(&mut self, event_id: &str, cx: &mut Context<Self>) {
        self.unread_line.elsewhere();
        if self.load.is_kept() {
            self.start_at_event(event_id, cx);
        } else if let Some(ix) = self.index.event_at(event_id) {
            self.load.dismiss_missed();
            if self.load.is_open() {
                self.jump_target = None;
            }
            self.open_run_at(ix);
            self.reveal(ix);
            self.highlight(event_id.to_owned(), cx);
            cx.notify();
        } else {
            self.load_around(event_id.to_owned(), cx);
        }
    }

    /// Has the live timeline of a room that was just opened start at `event_id`,
    /// where one around it would. It stays there while it is highlighted, see
    /// [`Self::stay_at_target`].
    fn start_at_event(&mut self, event_id: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.index.event_at(event_id) else {
            self.load_around(event_id.to_owned(), cx);
            return;
        };
        self.load.dismiss_missed();
        self.jump_target = Some(event_id.to_owned());
        self.open_run_at(ix);
        self.start_at(ix);
        self.highlight(event_id.to_owned(), cx);
        cx.notify();
    }

    fn start_at(&mut self, ix: usize) {
        // Whether the end shows is known once the rows are laid out, and the
        // core's next messages may come before that.
        self.at_bottom = false;
        start_at_row(&self.list, self.rows.row_at(ix));
        self.revealed = true;
    }

    /// Opening a room has the sync bring what is new there: many messages at once,
    /// or so many that the room starts again without the older ones. The message it
    /// was opened at stays on screen all the same, as in a timeline around it.
    /// `moved`: rows came at the end, or some went.
    fn stay_at_target(&mut self, moved: bool, cx: &mut Context<Self>) {
        let Some(target) = self.jump_target.clone().filter(|_| self.load.is_open()) else {
            return;
        };
        match self.index.event_at(&target) {
            Some(ix) if moved => self.start_at(ix),
            Some(_) => {}
            None => self.load_around(target, cx),
        }
    }

    /// Brings item `ix` on screen, also from the end of the room.
    fn reveal(&mut self, ix: usize) {
        // The settings may hide it, and all after it.
        let last = self.rows.len().saturating_sub(1);
        reveal_row(&self.list, self.rows.row_at(ix).min(last));
        self.revealed = true;
    }

    /// The list was laid out with a revealed row: this is no scrolling by
    /// hand, which [`Self::on_scroll`] hears of.
    fn after_reveal(&mut self, window_active: bool, cx: &mut Context<Self>) {
        // A list that has ended up at its end follows again before it is anchored there.
        let at_bottom =
            !self.load.is_around() && (shows_end(&self.list) || self.list.is_following_tail());
        if std::mem::replace(&mut self.at_bottom, at_bottom) != at_bottom {
            self.look_below();
            self.mark_read(window_active, cx);
            cx.notify();
        }
    }

    /// Handles a new [`AppState::open_event`] request for the open room. One
    /// for a room that was just selected is handled by [`Self::sync_room`].
    fn follow_event_target(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.state.read(cx).event_target.clone() else {
            return;
        };
        if target.seq <= self.handled_target || !self.is_current(&target.room_id) {
            return;
        }
        self.mark_target_shown(target.seq, cx);
        self.scroll_to_event(&target.event_id, cx);
    }

    /// No timeline has to follow the request `seq` any more.
    fn mark_target_shown(&mut self, seq: u64, cx: &mut Context<Self>) {
        self.handled_target = seq;
        self.state.update(cx, |state, _| state.shown_target = seq);
    }

    fn highlight(&mut self, event_id: String, cx: &mut Context<Self>) {
        self.highlight = Some(event_id);
        self.highlight_seq += 1;
        let seq = self.highlight_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HIGHLIGHT_FOR).await;
            this.update(cx, |this, cx| {
                if this.highlight_seq == seq {
                    this.highlight = None;
                    if this.load.is_open() {
                        this.jump_target = None;
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Replaces the live timeline with the messages around `event_id`, which
    /// the core loads from the server unless the room has it among its newest
    /// ones; scrolls there once they arrive.
    fn load_around(&mut self, event_id: String, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let visit = self.load.open_around();
        self.at_bottom = false;
        self.from_around = false;
        self.jump_target = Some(event_id.clone());
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .open_room_at(room_id.clone(), event_id.clone());
        cx.spawn(async move |this, cx| {
            let Err(err) = request.await else {
                return;
            };
            tracing::warn!("loading the messages around {event_id} failed: {err:#}");
            let why = format!("{err:#}");
            this.update(cx, |this, cx| {
                // The room keeps showing what it showed before, if it did. A
                // notice tells about the message.
                let jump = MissedJump { event_id, why };
                let again = this.load.around_failed(visit, jump);
                if again == Again::Open || this.load.is_open() {
                    this.jump_target = None;
                    this.unread_line.elsewhere();
                }
                if this.load.is_open() && !this.load.is_around() {
                    // New messages are read again as they come.
                    this.at_bottom = this.list.is_following_tail();
                    this.look_below();
                }
                this.load_again(again, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Leaves a focused timeline for the live one.
    fn back_to_live(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        self.jump_target = None;
        self.open_live(room_id, false, cx);
    }

    /// Goes over to the live timeline, which gets new messages, if the reader of the messages
    /// around an event is at their end and that is the newest one. The rows on screen stay there.
    fn go_live_at_end(&mut self, cx: &mut Context<Self>) {
        if !self.load.goes_live(shows_end(&self.list)) {
            return;
        }
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        hold_at_end(&self.list, self.under.1);
        // All of it was read through, whatever shows of it once the live rows are there.
        self.unread_line.saw(model::latest_event_id(&self.items));
        self.jump_target = None;
        self.from_around = true;
        self.open_live(room_id, true, cx);
        cx.notify();
    }

    /// [`Self::go_live_at_end`] for a last page that brought no rows: nothing would be scrolled
    /// to then. Not at once, as the rows of the page may still be on their way.
    fn go_live_soon(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LAST_ROWS_WITHIN).await;
            this.update(cx, |this, cx| this.go_live_at_end(cx)).ok();
        })
        .detach();
    }

    /// Opens the live timeline of `room_id`; a failure shows with Retry.
    /// `kept`: what shows stays until the core has sent it.
    fn open_live(&mut self, room_id: String, kept: bool, cx: &mut Context<Self>) {
        let visit = self.load.open(kept);
        let request = self.state.read(cx).core().open_room(room_id);
        cx.spawn(async move |this, cx| {
            let Err(err) = request.await else {
                return;
            };
            tracing::warn!("opening the room failed: {err:#}");
            this.update(cx, |this, cx| {
                if this.load.open_failed(visit, format!("{err:#}")) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Retry on a failed load: opens the room again, or asks for older
    /// messages again.
    fn retry_load(&mut self, cx: &mut Context<Self>) {
        let again = self.load.again();
        self.load_again(again, cx);
    }

    fn load_again(&mut self, again: Again, cx: &mut Context<Self>) {
        match again {
            Again::Nothing => {}
            Again::Open => {
                if let Some(room_id) = self.room_id.clone() {
                    self.open_live(room_id, false, cx);
                }
            }
            Again::Older => self.paginate(cx),
            Again::Newer => self.paginate_forwards(cx),
        }
        cx.notify();
    }

    fn on_message_action(
        &mut self,
        event: &EventItem,
        action: MessageAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(event_id) = event.event_id.clone() else {
            return;
        };
        match action {
            MessageAction::React(key) => self.toggle_reaction(event_id, (key, None), cx),
            MessageAction::OpenPicker => {
                let Some(room_id) = self.room_id.clone() else {
                    return;
                };
                let core = self.state.read(cx).core().clone();
                self.picker = Some(ReactionPicker::open(
                    event_id,
                    &core,
                    room_id,
                    window,
                    cx,
                    |this: &mut Self, event_id, picked, more, _, cx| {
                        if let Some(emoji) = picked {
                            this.toggle_reaction(event_id.to_owned(), emoji.reaction(), cx);
                        }
                        if !more {
                            this.picker = None;
                        }
                        cx.notify();
                    },
                ));
                cx.notify();
            }
            MessageAction::Reply => cx.emit(MessageIntent::Reply(Box::new(event.clone()))),
            MessageAction::ReplyPrivately => {
                if let Some(room_id) = self.room_id.clone() {
                    cx.emit(MessageIntent::ReplyPrivately {
                        event: Box::new(event.clone()),
                        room_id,
                        via: self.senders.via.clone(),
                    });
                }
            }
            MessageAction::OpenElsewhere { room_id, event_id } => {
                cx.emit(MessageIntent::OpenElsewhere { room_id, event_id });
            }
            MessageAction::ReplyInThread | MessageAction::OpenThread => {
                let root_event_id = event.relations.thread_root.clone().unwrap_or(event_id);
                cx.emit(MessageIntent::OpenThread { root_event_id });
            }
            MessageAction::Edit => self.begin_edit(event, window, cx),
            MessageAction::Delete => cx.emit(MessageIntent::Delete {
                event: Box::new(event.clone()),
                thread_root: None,
            }),
            MessageAction::Copy => {
                if let Some(text) = message_text(event) {
                    actions::copy_text(text, cx);
                }
            }
            MessageAction::CopySelection => {
                if let Some(text) = self.menu_selection.clone() {
                    actions::copy_text(text, cx);
                }
            }
            MessageAction::Pin(pin) => self.set_pinned(event_id, pin, cx),
            MessageAction::ToggleSaved => {
                if let Some(room_id) = self.room_id.clone() {
                    cx.emit(MessageIntent::ToggleSaved { room_id, event_id });
                }
            }
            MessageAction::ScrollTo(target) => self.scroll_to_event(&target, cx),
            MessageAction::ViewSource => {
                cx.emit(MessageIntent::ViewSource {
                    event_id,
                    thread_root: None,
                });
            }
            MessageAction::Report => {
                cx.emit(MessageIntent::Report { event_id });
            }
            MessageAction::Vote(answers) => self.vote(event_id, answers, cx),
            MessageAction::EndPoll => self.end_poll(event_id, cx),
            action @ (MessageAction::CopyPicture
            | MessageAction::Download
            | MessageAction::ShowInFolder) => actions::file_action(event, &action, cx),
            MessageAction::CopyLink => {
                if let Some(room_id) = &self.room_id {
                    let link = event_permalink(room_id, &event_id, &self.senders.via);
                    actions::copy_text(link, cx);
                }
            }
            // The reaction viewer (#202) opens from here.
            MessageAction::ViewReactions(key) => {
                self.viewer =
                    ReactionViewer::open(event.relations.reactions.clone(), key.as_deref());
                cx.notify();
            }
            MessageAction::ViewReaders => cx.emit(MessageIntent::ViewReaders(
                super::workspace::event_readers(&self.items, &event_id),
            )),
        }
    }

    /// Turns `event` into an editor in place. Does nothing for a message that
    /// cannot be edited.
    pub fn begin_edit(&mut self, event: &EventItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = UnsavedEdit::of(event) else {
            return;
        };
        if self
            .editing
            .as_ref()
            .is_some_and(|edit| edit.event_id == message.event_id)
        {
            if let Some(edit) = &self.editing {
                edit.field.focus_handle(cx).focus(window, cx);
            }
            return;
        }
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        // The text of another edit stays for when its message is edited again.
        self.keep_edit(cx);
        let previous = self.editing.take().map(|edit| edit.event_id);
        let event_id = message.event_id.clone();
        let edit = self.edits.update(cx, |edits, cx| {
            cx.notify();
            edits.begin(&EditPlace::room(&room_id), message)
        });
        self.open_editor(room_id, edit, window, cx);
        if let Some(edit) = &self.editing {
            edit.field.focus_handle(cx).focus(window, cx);
        }
        self.menu = None;
        self.menu_selection = None;
        self.remeasure_event(previous.as_deref());
        self.remeasure_event(Some(&event_id));
        if let Some(ix) = self.index.event_at(&event_id) {
            self.reveal(ix);
        }
        cx.notify();
    }

    /// Puts the editor with `edit` in the place of its message in `room_id`.
    fn open_editor(
        &mut self,
        room_id: String,
        edit: UnsavedEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let UnsavedEdit {
            event_id,
            text,
            mentions,
            original,
            named,
        } = edit;
        let field = cx.new(|cx| EditField::new(room_id, &text, mentions, window, cx));
        let subscription = cx.subscribe_in(
            &field,
            window,
            |this, _, event: &EditFieldEvent, window, cx| match event {
                EditFieldEvent::Save => this.save_edit(window, cx),
                EditFieldEvent::Cancel => this.cancel_edit(cx),
                EditFieldEvent::Changed => {
                    if let Some(edit) = this.editing.as_mut() {
                        edit.error = None;
                    }
                    this.keep_edit(cx);
                    this.remeasure_edited(cx)
                }
            },
        );
        self.editing = Some(InlineEdit {
            event_id,
            original,
            named,
            field,
            saving: false,
            error: None,
            returned: None,
            _subscription: subscription,
        });
    }

    /// Closes the editor for good and shows the message as it was.
    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.editing.take() {
            self.forget_edit(&edit.event_id, cx);
            self.remeasure_event(Some(&edit.event_id));
            cx.notify();
        }
    }

    fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let Some(edit) = &mut self.editing else {
            return;
        };
        if edit.saving {
            return;
        }
        let (value, mentions) = edit.field.read(cx).written(cx);
        let event_id = edit.event_id.clone();
        let started = Some((edit.original.as_str(), edit.named.as_slice()));
        let Some(text) = outgoing_text(&value, &mentions, started) else {
            if value.trim().is_empty() {
                let event =
                    self.index
                        .event_at(&event_id)
                        .and_then(|ix| match &self.items[ix].kind {
                            ItemKind::Event(event) => Some(event.clone()),
                            _ => None,
                        });
                if let Some(event) = event
                    .filter(|event| Available::for_event(event, self.permissions(), false).delete)
                {
                    cx.emit(MessageIntent::Delete {
                        event: Box::new(event),
                        thread_root: None,
                    });
                }
            } else {
                self.cancel_edit(cx);
            }
            return;
        };
        let submitted = Submission {
            field: edit.field.entity_id(),
            revision: edit.field.read(cx).revision(cx),
        };
        edit.saving = true;
        edit.error = None;
        let place = EditPlace::room(&room_id);
        let sent = UnsavedEdit {
            event_id: event_id.clone(),
            text: value,
            mentions: mentions.clone(),
            original: edit.original.clone(),
            named: edit.named.clone(),
        };
        let markdown = crate::settings::get(cx).markdown_formatting;
        let request = self.state.read(cx).core().edit_message(
            room_id,
            None,
            event_id,
            edit_outgoing(
                emoji::replace_shortcodes(&text, &mentions, emoji::tone(cx)),
                mentions,
                markdown,
            ),
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.edit_answered(&place, sent, submitted, result, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn remeasure_edited(&mut self, cx: &mut Context<Self>) {
        let event_id = self.editing.as_ref().map(|edit| edit.event_id.clone());
        self.remeasure_event(event_id.as_deref());
        cx.notify();
    }

    fn remeasure_event(&self, event_id: Option<&str>) {
        if let Some(ix) = event_id.and_then(|id| self.index.event_at(id)) {
            self.remeasure_item(ix);
        }
    }

    fn open_edit_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(event_id), Some(room_id)) = (
            self.editing.as_ref().map(|edit| edit.event_id.clone()),
            self.room_id.clone(),
        ) else {
            return;
        };
        let core = self.state.read(cx).core().clone();
        self.picker = Some(ReactionPicker::open(
            event_id,
            &core,
            room_id,
            window,
            cx,
            |this: &mut Self, event_id, picked, more, window, cx| {
                if let Some(edit) = this
                    .editing
                    .as_ref()
                    .filter(|edit| edit.event_id == event_id)
                {
                    (edit.field.clone()).update(cx, |field, cx| {
                        if let Some(emoji) = picked {
                            field.insert_emoji(emoji, window, cx);
                        }
                        // With more to come the picker keeps the keyboard.
                        if !more {
                            field.focus(window, cx);
                        }
                    });
                }
                if !more {
                    this.picker = None;
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn render_editor(&self, edit: &InlineEdit, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let save = Button::new("edit-save", diddy_i18n::t!("Save"))
            .primary()
            .loading(edit.saving)
            .on_click(cx.listener(|this, _, window, cx| this.save_edit(window, cx)));
        let cancel = Button::new("edit-cancel", diddy_i18n::t!("Cancel"))
            .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx)));
        let emoji_button = IconButton::new("edit-emoji", Icon::Smile, diddy_i18n::t!("Emoji"))
            .on_click(cx.listener(|this, _, window, cx| this.open_edit_emoji(window, cx)));
        v_flex()
            .mt(px(4.))
            .max_w(fs(model::TEXT_MEASURE))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(theme.surface_variant_line)
            .bg(theme.surface_variant)
            .child(div().px(px(12.)).pt(px(8.)).child(edit.field.clone()))
            .children(edit.error.clone().map(|error| {
                div()
                    .px(px(12.))
                    .pt(px(4.))
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.danger)
                    .child(error)
            }))
            .child(
                h_flex()
                    .p(px(8.))
                    .pt(px(4.))
                    .justify_between()
                    .child(h_flex().gap(px(4.)).child(save).child(cancel))
                    .child(emoji_button),
            )
            .into_any_element()
    }

    fn hover_listener(
        &self,
        ix: usize,
        part: Part,
        cx: &Context<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + use<> {
        let view = cx.weak_entity();
        move |over, window, cx| {
            // A finger points at nothing once it is lifted; a long press opens the menu.
            let touch = window.last_input_was_touch() || crate::state::on_phone(cx);
            let over = *over && !touch;
            view.update(cx, |this, cx| {
                if this.hover.on(ix, part, over) {
                    // Not the messages: none of them looks different.
                    this.hover_layer.update(cx, |_, cx| cx.notify());
                }
            })
            .ok();
        }
    }

    /// The action bar of row `ix`, for whoever places it.
    fn action_bar(
        &self,
        ix: usize,
        event: &Rc<EventItem>,
        available: Available,
        reactions: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let handler = self.action_handler(event.clone(), cx);
        let more: actions::MoreHandler = {
            let view = cx.weak_entity();
            let event = event.clone();
            Rc::new(move |position, _, cx| {
                view.update(cx, |this, cx| this.open_menu(position, event.clone(), cx))
                    .ok();
            })
        };
        let quick = if available.react && reactions {
            let data_dir = self.state.read(cx).core().data_dir();
            bar_reactions(&actions::recent_emojis(&data_dir, cx), emoji::tone(cx))
        } else {
            Vec::new()
        };
        div()
            .id(ElementId::named_usize("action-bar", ix))
            // The row under it is not the one under the pointer.
            .block_mouse_except_scroll()
            .on_hover(self.hover_listener(ix, Part::Bar, cx))
            .child(actions::action_bar(
                ix,
                available,
                &quick,
                &handler,
                Some(more),
                &theme,
            ))
            .into_any_element()
    }

    fn action_handler(&self, event: Rc<EventItem>, cx: &mut Context<Self>) -> ActionHandler {
        let view = cx.weak_entity();
        Rc::new(move |action, window, cx| {
            view.update(cx, |this, cx| {
                this.on_message_action(&event, action, window, cx)
            })
            .ok();
        })
    }

    fn open_menu(&mut self, position: Point<Pixels>, event: Rc<EventItem>, cx: &mut Context<Self>) {
        let data_dir = self.state.read(cx).core().data_dir();
        crate::native::haptic(crate::native::Haptic::Lift, cx);
        self.menu_recents = actions::recent_emojis(&data_dir, cx);
        self.menu = Some((position, event));
        self.menu_selection = crate::rich_text::active_text(cx.entity_id(), cx);
        // Read what we may do again, so the menu never offers Delete (or
        // Pin) on rights we have lost since the room opened.
        if let Some(room_id) = self.room_id.clone() {
            self.load_permissions(room_id, cx);
        }
        crate::saved_store::prepare(cx);
        cx.notify();
    }

    /// Scrolls to the newest message and follows new ones again, e.g. after the
    /// user sent something while reading history.
    pub fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.unread_line.elsewhere();
        self.load.dismiss_missed();
        self.jump_target = None;
        self.from_around = false;
        if self.load.is_around() {
            self.back_to_live(cx);
        }
        self.list.set_follow_mode(FollowMode::Tail);
        self.at_bottom = true;
        self.look_below();
        cx.notify();
    }

    /// How much there is below what is on screen.
    fn left_below(&self) -> f32 {
        list_room(&self.list, self.under.1).down
    }

    /// Whether the newest message is so far down that one would want a button for it.
    fn is_far_from_latest(&self) -> bool {
        self.load.is_around() || self.left_below() > FAR_FROM_LATEST
    }

    /// Counts the messages below what is on screen again.
    fn look_below(&mut self) {
        self.unseen.look(&self.items, self.at_bottom, &self.filter);
    }

    /// Scrolls to the "New Messages" line, loading the messages around it if
    /// it is not there.
    fn jump_to_unread(&mut self, cx: &mut Context<Self>) {
        match (self.unread_line).jump(&self.items, &self.index, &self.filter) {
            Some(Goal::Row(ix)) => {
                if !self.load.is_around() {
                    self.jump_target = None;
                }
                self.open_run_at(ix);
                self.reveal(ix);
                cx.notify();
            }
            Some(Goal::Load(event_id)) => self.load_around(event_id, cx),
            None => {}
        }
    }

    /// Marks the room as read up to its newest message, from the chip.
    fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let ticket = self.reads.ask(model::latest_event_id(&self.items));
        let request = self.state.read(cx).core().mark_room_read(room_id);
        self.track_read(ticket, request, cx);
        self.forget_unread_line();
        cx.notify();
    }

    fn line_row(&self) -> Option<usize> {
        (self.unread_line).row(&self.items, &self.index, &self.filter)
    }

    /// Everything is read: the line goes.
    fn forget_unread_line(&mut self) {
        let line = self.unread_line.line().map(str::to_owned);
        if (self.unread_line).read_all(model::latest_event_id(&self.items)) {
            self.remeasure_event(line.as_deref());
            self.refresh_runs();
        }
    }

    /// Finds out where the line is after the messages changed. Whether it moved.
    fn look_for_unread(&mut self, window_active: bool, cx: &App) -> bool {
        let watching = self.is_watching(window_active, cx);
        let before = self.unread_line.line().map(str::to_owned);
        let moved = (self.unread_line).look(&self.items, &self.index, &self.filter, watching);
        if moved {
            // The row with the line is higher than without it.
            self.remeasure_event(before.as_deref());
            self.remeasure_event(self.unread_line.line());
        }
        moved
    }

    /// The count of unread messages is gone: by our own read receipt, or
    /// because the room was read elsewhere or with Escape.
    fn follow_unread(&mut self, cx: &mut Context<Self>) {
        let unread = self.has_unread(cx);
        if !std::mem::replace(&mut self.had_unread, unread) || unread {
            return;
        }
        let line = self.unread_line.line().map(str::to_owned);
        let latest = model::latest_event_id(&self.items);
        if self.unread_line.none_unread(&self.index, latest) {
            self.remeasure_event(line.as_deref());
            self.refresh_runs();
            cx.notify();
        }
    }

    fn has_unread(&self, cx: &App) -> bool {
        let state = self.state.read(cx);
        state
            .rooms
            .iter()
            .find(|room| Some(&room.id) == self.room_id.as_ref())
            .is_some_and(|room| room.unread_notifications > 0)
    }

    /// Follows the selected room: closes the old timeline, opens the new one.
    fn sync_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_room.clone();
        if selected == self.room_id {
            return;
        }
        // What is typed in the editor is there again when the room is opened again.
        self.keep_edit(cx);
        crate::rich_text::forget_selection(cx.entity_id(), cx);
        let state = self.state.read(cx);
        let core = state.core().clone();
        let account = state.own_user_id().map(str::to_owned);
        if let Some(old) = self.room_id.take() {
            if self.left_rooms.are_of(account.as_deref()) {
                self.warm.visited(&old, &state.rooms);
                self.keep_left_room(old.clone());
            }
            crate::media_budget::leave_room(cx);
            detach_logged(cx, core.close_room(old), "closing the room");
        }
        if !self.left_rooms.are_of(account.as_deref()) {
            self.left_rooms.belong_to(account.as_deref());
            self.warm.clear();
        }
        if let Some(new) = &selected {
            self.warm.visited(new, &self.state.read(cx).rooms);
        }
        self.items.clear();
        self.items.shrink_to_fit();
        self.event_rcs.clear();
        self.event_rcs.shrink_to_fit();
        self.index.clear();
        self.time_labels.clear();
        self.invalidate_readers();
        self.rich.clear();
        self.reset_rows();
        self.list.set_follow_mode(FollowMode::Tail);
        self.load.close();
        self.jump_target = None;
        self.from_around = false;
        self.highlight = None;
        self.at_bottom = true;
        self.reads.forget();
        self.typing.update(cx, |typing, cx| typing.clear(cx));
        self.hover.clear();
        self.unseen.clear();
        self.unread_line.leave();
        self.had_unread = false;
        self.menu = None;
        self.menu_selection = None;
        self.viewer = None;
        self.picker = None;
        self.editing = None;
        self.permissions = RoomPermissions::default();
        self.senders = RoomSenders::default();
        self.runs = Rc::default();
        self.open_runs.clear();
        self.intro = None;
        self.intro_asked = false;
        self.joining_old_room = false;
        self.pinned.clear();
        self.hide_after = None;
        self.expiry_timer = None;
        self.filter.expired_before_ms = None;
        self.room_id = selected.clone();
        if let Some(new) = selected {
            self.opening.start();
            // Opened to show an event (a search result, a notification…):
            // start at that event rather than at the newest messages.
            let target = self
                .state
                .read(cx)
                .event_target
                .clone()
                .filter(|target| target.seq > self.handled_target && target.room_id == new);
            match target {
                Some(target) => {
                    self.mark_target_shown(target.seq, cx);
                    if self.left_room_has(&new, &target.event_id) {
                        let kept = self.show_left_room(&new);
                        self.open_live(new.clone(), kept, cx);
                        self.expire(cx);
                        self.scroll_to_event(&target.event_id, cx);
                    } else {
                        self.load_around(target.event_id, cx);
                    }
                }
                None => {
                    let kept = self.show_left_room(&new);
                    self.open_live(new.clone(), kept, cx);
                    self.expire(cx);
                }
            }
            self.want_intro(cx);
            self.load_permissions(new, cx);
            self.return_to_edit(window, cx);
        }
        cx.notify();
    }

    /// Follows the room list, and the connection: once it is back, what did
    /// not come is asked for again without a click, and what the user has seen
    /// meanwhile is read.
    fn follow_core(&mut self, window_active: bool, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let rooms = state.rooms_spaces_revision;
        let online = state.sync == diddy_core::SyncState::Running;
        if self.rooms_revision.replace(rooms) != Some(rooms) {
            self.warm_soon(cx);
        }
        self.follow_unread(cx);
        if online && !std::mem::replace(&mut self.online, online) && self.room_id.is_some() {
            self.retry_load(cx);
            self.mark_read(window_active, cx);
        }
        self.online = online;
    }

    fn on_core_event(&mut self, event: &CoreEvent, window: &Window, cx: &mut Context<Self>) {
        match event {
            CoreEvent::Timeline { room_id, update } if self.is_current(room_id) => {
                self.apply_update(update, window.is_window_active(), cx);
                self.mark_read(window.is_window_active(), cx);
            }
            CoreEvent::RoomSenders { room_id, senders } if self.is_current(room_id) => {
                if self.senders != *senders {
                    self.senders = senders.clone();
                    cx.notify();
                }
            }
            CoreEvent::Pins { room_id, ids } if self.is_current(room_id) => {
                if self.pinned != *ids {
                    self.pinned = ids.clone();
                    cx.notify();
                }
            }
            CoreEvent::Typing { room_id, users, .. } if self.is_current(room_id) => {
                self.typing
                    .update(cx, |typing, cx| typing.set(users.clone(), cx));
            }
            _ => {}
        }
    }

    fn is_current(&self, room_id: &str) -> bool {
        self.room_id.as_deref() == Some(room_id)
    }

    fn apply_update(
        &mut self,
        update: &TimelineUpdate,
        window_active: bool,
        cx: &mut Context<Self>,
    ) {
        let load = self.load.clone();
        let mut refresh_runs = matches!(update, TimelineUpdate::Snapshot { .. }) && !load.is_kept();
        // Whether what is drawn did; messages kept from an earlier visit are mostly still the same.
        let mut changed = true;
        match update {
            TimelineUpdate::Retention(hide_after) => {
                if self.hide_after == *hide_after {
                    return;
                }
                self.hide_after = *hide_after;
            }
            // Of the stream that ended when the room was left, or when the user
            // went back to its newest messages.
            TimelineUpdate::Snapshot { around: true, .. } if !self.load.is_around() => return,
            TimelineUpdate::Diffs(_) if !self.load.takes_changes() => return,
            TimelineUpdate::Snapshot { items, .. } if self.load.is_kept() => {
                changed = self.take_over(items, cx);
            }
            TimelineUpdate::Snapshot { items, around, .. } => {
                self.items = items.clone();
                self.event_rcs = vec![None; self.items.len()];
                self.index.rebuild(&self.items);
                self.invalidate_readers();
                self.reset_rows();
                self.hover.clear();
                self.load.snapshot(*around);
                self.from_around = false;
                let target = self.jump_target.take();
                let around = self.load.is_around();
                if around {
                    self.list.set_follow_mode(FollowMode::Normal);
                    self.at_bottom = false;
                } else {
                    self.list.set_follow_mode(FollowMode::Tail);
                    self.at_bottom = true;
                }
                // "Jump to Unread" had the last message read loaded, for the line below it.
                let line = self.unread_line.arrived().then(|| {
                    self.look_for_unread(false, cx);
                    self.line_row()
                });
                if let Some(ix) = line.flatten() {
                    self.open_run_at(ix);
                    self.start_at(ix);
                } else if let Some(target) = target {
                    if !around {
                        self.start_at_event(&target, cx);
                    } else if let Some(ix) = self.index.event_at(&target) {
                        self.open_run_at(ix);
                        start_at_row(&self.list, self.rows.row_at(ix));
                        self.highlight(target, cx);
                    }
                }
            }
            TimelineUpdate::Diffs(diffs) => {
                if let Some(room_id) = self.room_id.clone()
                    && model::diffs_bring_new_state(&self.items, diffs)
                {
                    // A power level change can take away (or give) the right
                    // to delete other people's messages.
                    self.load_permissions(room_id, cx);
                }
                // A phone has no button for the little that is left below, so nothing would tell
                // of a message that came in there.
                let near = self.state.read(cx).phone
                    && !self.at_bottom
                    && self.jump_target.is_none()
                    && !self.is_far_from_latest();
                // Newer messages do not take a reader of the ones around an event along.
                let held = self.load.shows_around() && hold_at_end(&self.list, self.under.1);
                let mut appended = false;
                let mut moved = false;
                let mut answered = false;
                let mut batch = IndexBatch::default();
                // Looked up in the index, so remeasured once it is up to date.
                let mut thread_roots = HashSet::new();
                for group in diff_groups(diffs) {
                    // Every prepend and insert affects runs, so the first diff suffices.
                    if !refresh_runs {
                        refresh_runs = crate::state_rows_model::affects_runs(
                            &self.items,
                            &group[0],
                            &self.filter,
                        );
                    }
                    if let Some(change) = batch.apply(&mut self.items, group) {
                        sync_event_rcs(&mut self.event_rcs, &change);
                        let at_end = model::adds_at_end(&change, self.items.len());
                        appended |= at_end;
                        moved |= at_end || model::replaces_rows(&change);
                        if at_end && let RowChange::Splice { range, count } = &change {
                            let new = &self.items[range.start..range.start + count];
                            answered |= unread_line_model::answers(new);
                        }
                        self.invalidate_readers();
                        self.update_rows(&change, &mut thread_roots);
                    }
                }
                self.index.update(&self.items, batch);
                // What follows looks for rows.
                if std::mem::take(&mut refresh_runs) {
                    self.refresh_runs();
                } else {
                    self.sync_rows();
                }
                if held && !appended {
                    // Nothing came below: still at the end.
                    self.list.scroll_to_end();
                }
                for root in &thread_roots {
                    self.remeasure_event(Some(root));
                }
                if answered {
                    self.forget_unread_line();
                }
                if near && appended {
                    self.jump_to_latest(cx);
                }
                self.stay_at_target(moved, cx);
            }
        }
        let before_expired = self.filter.expired_before_ms;
        self.expire(cx);
        changed |= self.filter.expired_before_ms != before_expired;
        self.follow_edited(cx);
        if let TimelineUpdate::Snapshot { read_up_to, .. } = update
            && self.load.is_open()
        {
            // Nothing is marked read before this, so the count is still the one from before.
            self.had_unread = self.has_unread(cx);
            let there = (self.unread_line).open(
                read_up_to.as_deref(),
                self.had_unread,
                &self.items,
                &self.index,
                &self.filter,
            );
            if there {
                // Folded updates end at the line, and its row is higher than without it.
                refresh_runs = true;
                self.remeasure_event(self.unread_line.line());
            }
        }
        let unread_moved = self.look_for_unread(window_active, cx);
        refresh_runs |= unread_moved;
        if refresh_runs {
            self.refresh_runs();
            changed = true;
        }
        self.look_below();
        if self.shows_start() {
            self.load.saw_start();
            self.want_intro(cx);
        }
        self.fill(cx);
        if changed || !self.load.looks_as(&load) {
            cx.notify();
        }
    }

    /// Takes note of which rows moved or must be measured again. The list hears of
    /// new ones and of those that went with [`Self::sync_rows`].
    fn update_rows(&mut self, change: &RowChange, thread_roots: &mut HashSet<String>) {
        self.hover.rows_changed(change);
        self.rows.follow(change);
        if let RowChange::Update(ix) = change {
            self.remeasure_rows(self.rows.around(*ix));
        }
        // A reply in a thread changes the line under the thread's root.
        let changed = match change {
            RowChange::Splice { range, count } => range.start..range.start + count,
            RowChange::Update(ix) => *ix..*ix + 1,
        };
        for item in &self.items[changed] {
            if let ItemKind::Event(event) = &item.kind
                && let Some(root) = &event.relations.thread_root
            {
                thread_roots.insert(root.clone());
            }
        }
    }

    fn on_scroll(&mut self, event: &ListScrollEvent, window_active: bool, cx: &mut Context<Self>) {
        // Must not touch `self.list` here: the list is borrowed while calling us.
        // A focused timeline's last row is not the newest message.
        self.at_bottom = !self.load.is_around() && (!event.is_scrolled || event.is_following_tail);
        self.look_below();
        self.load.scrolled();
        if !self.load.is_around() {
            // The user goes on from the message the room was opened for.
            self.jump_target = None;
        }
        let older = event.visible_range.start <= PAGINATE_WITHIN_ROWS;
        let newer = self.load.is_around()
            && wants_newer_page(
                event.visible_range.end,
                self.rows.len(),
                PAGINATE_WITHIN_ROWS,
            );
        // The very end: the list lets go of its rows there. `visible_range` is from before the
        // scroll, and does not tell.
        let live = !event.is_scrolled && self.load.goes_live(true);
        if older || newer || live {
            // Pagination remeasures `self.list`, so it waits until the list is done with us.
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                view.update(cx, |this, cx| {
                    if older {
                        this.paginate(cx);
                    }
                    if newer {
                        this.paginate_forwards(cx);
                    }
                    if live {
                        this.go_live_at_end(cx);
                    }
                })
                .ok();
            });
        }
        self.mark_read(window_active, cx);
    }

    /// How many rows the messages take, up to `limit`.
    fn rows_up_to(&self, limit: usize) -> usize {
        crate::state_rows_model::rows_up_to(&self.items, &self.filter, &self.runs, limit)
    }

    /// Asks for older messages while those there do not fill the window: a
    /// list that cannot be scrolled never gets to its top.
    fn fill(&mut self, cx: &mut Context<Self>) {
        let visit = self.load.fill(self.rows_up_to(FULL_ROWS));
        self.request_older(visit, cx);
    }

    fn paginate(&mut self, cx: &mut Context<Self>) {
        let visit = self.load.start_older();
        self.request_older(visit, cx);
    }

    fn request_older(&mut self, visit: Option<Visit>, cx: &mut Context<Self>) {
        let (Some(visit), Some(room_id)) = (visit, self.room_id.clone()) else {
            return;
        };
        self.remeasure_first();
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .paginate_backwards(room_id.clone(), self.load.page_size());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| this.pagination_done(visit, result, cx))
                .ok();
        })
        .detach();
    }

    /// Loads newer messages into a focused timeline. Once the newest is loaded, the live timeline
    /// takes over when the reader gets to it, see [`Self::go_live_at_end`].
    fn paginate_forwards(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let Some(visit) = self.load.start_newer() else {
            return;
        };
        let request = self
            .state
            .read(cx)
            .core()
            .paginate_forwards(room_id, PAGINATION_BATCH);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let outcome = result.as_ref().map(|end| *end).map_err(|_| ());
                if !this.load.newer_done(visit, outcome) {
                    return;
                }
                match result {
                    Ok(true) => this.go_live_soon(cx),
                    Ok(false) => {}
                    Err(err) => tracing::warn!("loading newer messages failed: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn pagination_done(
        &mut self,
        visit: Visit,
        result: anyhow::Result<bool>,
        cx: &mut Context<Self>,
    ) {
        let outcome = result.as_ref().map(|start| *start).map_err(|_| ());
        if !self.load.older_done(visit, outcome) {
            return;
        }
        self.remeasure_first();
        if let Err(err) = result {
            tracing::warn!("loading older messages failed: {err:#}");
        } else {
            self.want_intro(cx);
        }
        self.fill(cx);
        cx.notify();
    }

    /// See [`model::is_watching`].
    fn is_watching(&self, engaged: bool, cx: &App) -> bool {
        let state = self.state.read(cx);
        let covered = state.page.is_some() || state.calls.screen().is_some();
        let at_live_end = self.load.is_open() && self.at_bottom && !self.load.is_around();
        model::is_watching(at_live_end, covered, engaged)
    }

    /// A click on the messages also counts as engagement: some window
    /// managers deliver clicks without reporting keyboard focus to GPUI.
    fn mark_read(&mut self, engaged: bool, cx: &mut Context<Self>) {
        if !self.is_watching(engaged, cx) {
            return;
        }
        // Also where no request is due.
        self.unread_line.saw(model::latest_event_id(&self.items));
        let Some(latest) = model::read_target(&self.items, self.reads.target()) else {
            return;
        };
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let ticket = self.reads.ask(Some(latest));
        let request = self
            .state
            .read(cx)
            .core()
            .mark_room_read_through(room_id, latest.to_owned());
        self.track_read(ticket, request, cx);
    }

    fn track_read(
        &self,
        ticket: Ticket,
        request: diddy_core::CoreFuture<()>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                tracing::warn!("marking the room as read failed: {err:#}");
                this.update(cx, |this, _| this.reads.failed(ticket)).ok();
            }
        })
        .detach();
    }

    fn retry(&mut self, transaction_id: String, cx: &mut Context<Self>) {
        if let Some(room_id) = self.room_id.clone() {
            let request = self
                .state
                .read(cx)
                .core()
                .retry_send(room_id, None, transaction_id);
            detach_logged(cx, request, "retrying to send");
        }
    }

    fn discard(&mut self, transaction_id: String, cx: &mut Context<Self>) {
        if let Some(room_id) = self.room_id.clone() {
            let request = self
                .state
                .read(cx)
                .core()
                .abort_send(room_id, None, transaction_id);
            detach_logged(cx, request, "removing the unsent message");
        }
    }

    fn render_item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.items.get(ix) else {
            return gpui::Empty.into_any_element();
        };
        if !model::is_shown(&self.items, ix, &self.filter) {
            return gpui::Empty.into_any_element();
        }
        let theme = cx.theme().clone();
        match &item.kind {
            ItemKind::Event(event) => {
                // A message below the line introduces itself again.
                let group_start =
                    is_group_start(&self.items, ix, &self.filter) || self.line_row() == Some(ix);
                let event = event_rc(event, self.event_rcs.get_mut(ix));
                let body = self.rich.get_cached(&self.items[ix].id, &event);
                self.render_event(ix, event, group_start, body, cx)
            }
            ItemKind::DateDivider { timestamp_ms } => {
                let label = self.time_labels.day_label(*timestamp_ms);
                if messenger_model::is_on(self.layout) {
                    dividers::day_pill(label, &theme)
                } else {
                    dividers::day_divider(label, &theme)
                }
            }
            ItemKind::ReadMarker => gpui::Empty.into_any_element(),
            ItemKind::TimelineStart => self.render_intro(cx),
        }
    }

    fn render_event(
        &mut self,
        ix: usize,
        event: Rc<EventItem>,
        group_start: bool,
        body: Option<CachedBody>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        if let EventContent::State(content) = &event.content {
            let content = content.clone();
            return self.render_state_event(ix, event, &content, cx);
        }
        let phone = self.state.read(cx).phone;
        let sending = matches!(event.send_state, SendState::Sending | SendState::Waiting);
        let layout = model::fitting_layout(self.layout, phone);
        let edited = (self.editing.as_ref())
            .is_some_and(|edit| event.event_id.as_deref() == Some(edit.event_id.as_str()));
        let place = messenger_model::is_on(layout).then(|| {
            let emoji = body.as_ref().map_or(0, |body| body.rich.lone_emoji());
            let room = messenger::Room {
                direct: self.direct,
                width: self.width,
                columns: self.columns,
                narrow: phone,
            };
            messenger::Place::new(&event, group_start, emoji, edited, room)
        });
        let mut shape = model::row_layout(layout, group_start);
        shape.bubble &= model::in_bubble(&event);
        let mark = {
            let event = event.clone();
            trust_mark::mark(
                ElementId::named_usize("trust-mark", ix),
                self.index.warning_at(&self.items, ix),
                phone,
                &theme,
                cx.listener(move |this, click: &ClickEvent, _, cx| {
                    this.open_menu(click.position(), event.clone(), cx)
                }),
            )
        };
        let widest = match &place {
            Some(place) => place.widest_content(mark.is_some()),
            None => {
                let room = model::message_width(self.width, layout, self.columns, phone);
                model::widest_media(room, shape.bubble, mark.is_some())
            }
        };
        // The date does not fit into Compact's column; the dividers say it.
        let time_label = if shape.header_above && !phone {
            self.time_labels.header_label(event.timestamp_ms)
        } else {
            self.time_labels.clock_label(event.timestamp_ms)
        };
        let line_height = fs(model::line_height(phone));
        let columns = self.columns;
        let header_time = || {
            let timestamp_ms = event.timestamp_ms;
            div()
                .id(ElementId::named_usize("header-time", ix))
                .flex_none()
                .relative()
                .top(fs(model::baseline_drop(NAME_SIZE, font_size::CAPTION)))
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .tooltip(move |_, cx| full_time_tooltip(timestamp_ms, cx))
                .child(time_label.clone())
        };
        // The place for the time of a follow-up message, beside its first line.
        // It shows while the pointer is on the row, see `layers`.
        let gutter_time = || {
            div()
                .flex_none()
                .relative()
                .top(fs(model::baseline_drop(NAME_SIZE, font_size::CAPTION2)))
                .whitespace_nowrap()
                .text_size(fs(font_size::CAPTION2))
                .invisible()
                .child(time_label.clone())
                .child(self.hover_rows.place(ix, Spot::Time))
        };

        let gutter = if !shape.avatar_column {
            // Compact: the time and the name in a column before the text;
            // follow-up messages show their time there while hovered.
            let column = div()
                .w(px(columns.compact))
                .flex_none()
                .mr(px(8.))
                .h(line_height);
            if group_start {
                column.child(
                    h_flex()
                        .size_full()
                        .gap(px(8.))
                        .justify_between()
                        .child(header_time())
                        .child(div().min_w_0().truncate().child(sender::sender_name(
                            ElementId::named_usize("sender", ix),
                            &event.sender,
                            &self.senders,
                            cx,
                        ))),
                )
            } else {
                column.child(h_flex().child(gutter_time()))
            }
        } else if group_start {
            div().w(px(columns.gutter)).flex_none().pt(px(2.)).child(
                actions::sender_link(
                    ElementId::named_usize("sender-avatar", ix),
                    &event.sender,
                    cx,
                )
                .size(px(columns.avatar))
                .child(
                    Avatar::new(event.sender.name.clone())
                        .seed(event.sender.id.clone())
                        .place(crate::avatar_motion_model::AvatarPlace::Chat)
                        .image(event.sender.avatar_url.clone())
                        .size(px(columns.avatar)),
                ),
            )
        } else {
            div()
                .w(px(columns.gutter))
                .flex_none()
                .when(shape.bubble, |gutter| gutter.pt(px(BUBBLE_PADDING)))
                .child(h_flex().child(gutter_time()))
        };

        let header = shape.header_above.then(|| {
            h_flex()
                .gap(px(8.))
                .h(line_height)
                .child(
                    div()
                        .min_w_0()
                        .text_size(fs(NAME_SIZE))
                        .child(sender::sender_name(
                            ElementId::named_usize("sender", ix),
                            &event.sender,
                            &self.senders,
                            cx,
                        )),
                )
                .child(header_time())
        });

        let remove = |cx: &mut Context<Self>| {
            event.transaction_id.clone().map(|id| {
                Box::new(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.discard(id.clone(), cx)),
                ) as Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>
            })
        };
        let not_sent = match &event.send_state {
            SendState::Sent | SendState::Sending => None,
            SendState::Waiting => Some(actions::waiting(ix, remove(cx), &theme)),
            SendState::Failed { error, verify } => {
                let retry = event.transaction_id.clone().map(|id| {
                    Box::new(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.retry(id.clone(), cx)),
                    ) as Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>
                });
                let room = place.map_or_else(
                    || model::message_width(self.width, layout, self.columns, phone),
                    |place| place.most,
                );
                let remove = remove(cx);
                Some(actions::not_sent(
                    ix, error, *verify, retry, remove, room, &theme,
                ))
            }
        };

        // A card replaces the text, links and all.
        let link_cards = match (&event.card, &body) {
            (None, Some(cached)) => link_cards::for_urls(&event, &cached.card_urls, widest, cx),
            _ => None,
        };
        let rich = body.map(|cached| cached.rich);

        let editor = self
            .editing
            .as_ref()
            .filter(|edit| event.event_id.as_deref() == Some(edit.event_id.as_str()))
            .map(|edit| self.render_editor(edit, cx));
        let mut available = self.available(&event);
        if editor.is_some() {
            // The hover bar and the menu would act on what the editor replaces.
            available = Available::default();
        }
        let handler = self.action_handler(event.clone(), cx);
        // What moves by itself is painted under the messages, see `moving`. A
        // message on its way is faded as a whole, which it would not be there.
        let lift = match &event.content {
            EventContent::Media(media)
                if editor.is_none()
                    && event.card.is_none()
                    && matches!(event.send_state, SendState::Sent) =>
            {
                media_message::moves(&event, media, cx).map(|moves| self.moving.lift(ix, moves))
            }
            _ => None,
        };
        let inside = place.map(|place| {
            let own = place.shape.own;
            let ground = messenger_model::fill(&theme, own);
            (messenger_model::inside(&theme, own), ground)
        });
        // The quote sits above a message that starts a group.
        let quoted = match &event.relations.thread_root {
            _ if !group_start => None,
            Some(root) => {
                let loaded = self.index.event_at(root).and_then(|root_ix| {
                    match self.items.get(root_ix).map(|item| &item.kind) {
                        Some(ItemKind::Event(root_event)) => Some(root_event),
                        _ => None,
                    }
                });
                Some((
                    thread_root_quote_from_event(
                        loaded,
                        root,
                        event.relations.in_reply_to.as_ref(),
                    ),
                    actions::QuoteKind::Thread,
                ))
            }
            None => event
                .relations
                .in_reply_to
                .clone()
                .map(|reply| (reply, actions::QuoteKind::Reply)),
        };
        let quote = quoted.map(|(reply, kind)| {
            let reply = reply.without_expired(self.filter.expired_before_ms);
            let original = self.index.event_at(&reply.event_id);
            let trust = quote_warning(&self.items, &self.index, original, &reply);
            if let Some((inside, ground)) = &inside {
                return messenger::quote(
                    ix,
                    reply,
                    trust,
                    kind,
                    &self.senders,
                    &handler,
                    *ground,
                    inside,
                    cx,
                );
            }
            let indent = px(model::body_indent(layout, columns));
            let avatar = if shape.avatar_column {
                px(columns.avatar)
            } else {
                px(0.)
            };
            actions::reply_quote(
                ix,
                reply,
                trust,
                kind,
                indent,
                avatar,
                &self.senders,
                &handler,
                cx,
            )
        });
        let chips = actions::reaction_row(
            ix,
            &event,
            &handler,
            available.react,
            (!phone).then(|| {
                actions::add_reaction_room(ix, self.hover_rows.place(ix, Spot::AddReaction))
            }),
            &theme,
            Some(cx.entity_id()),
            cx,
        );
        let thread = self.index.thread_line(&event).map(|line| {
            let last = line.last_ms.map(|ts| self.time_labels.header_label(ts));
            actions::thread_line(ix, &line, last, &handler, &theme)
        });
        let highlighted = event.event_id.is_some() && event.event_id == self.highlight;
        let mentions = rich.as_ref().map(|rich| {
            mention_context(
                rich,
                |id| self.index.sender_name(id),
                self.room_id.as_deref(),
                cx,
            )
        });
        let pills_me = match (&rich, &mentions) {
            (Some(rich), Some(mentions)) => rich.mentions().iter().any(|m| mentions.is_own(m)),
            _ => false,
        };
        let for_me = is_for_me(&event, self.state.read(cx).own_user_id(), pills_me);
        // Only the place of the action bar, see `layers`.
        let bar = (!phone && available.any()).then(|| match place {
            None => self.bar_corner(ix, group_start),
            Some(_) => self.hover_rows.place(ix, Spot::Bar),
        });
        let stamp = place.map(|place| {
            let stamp = messenger::Stamp {
                id: ElementId::named_usize("stamp", ix),
                label: self.time_labels.clock_label(event.timestamp_ms),
                timestamp_ms: event.timestamp_ms,
                delivery: messenger_model::delivery(&event, ix, self.read_up_to.index()),
            };
            // The cards of its links come after the text.
            let text = rich.as_deref().filter(|_| link_cards.is_none());
            (place.stamp_place(&event, text, widest, cx), stamp)
        });
        let caption = place
            .map(|_| messenger::caption(stamp.as_ref()))
            .unwrap_or_default();
        let content = match (editor, &event.card, &event.content) {
            (Some(editor), _, _) => editor,
            (None, Some(card), _) => message_cards::render(
                &card_key(ix, &event),
                card,
                self.room_id.as_deref(),
                widest,
                Some(cx.entity_id()),
                cx,
            ),
            (None, None, EventContent::Poll(poll)) => PollCard {
                id: ElementId::named_usize("poll", ix),
                poll,
                me: self.state.read(cx).own_user_id(),
                can_vote: available.vote,
                failed: event
                    .event_id
                    .as_ref()
                    .is_some_and(|id| self.failed_votes.contains(id)),
            }
            .render(&theme, handler.clone()),
            (None, _, _) => {
                let theme = inside.as_ref().map_or(&theme, |(inside, _)| inside);
                let jumbo = place.map_or(JUMBO_EMOJI_SIZE, |place| place.jumbo);
                render_content(
                    &event,
                    rich.zip(mentions),
                    widest,
                    caption,
                    jumbo,
                    theme,
                    lift.as_ref(),
                    cx,
                )
            }
        };
        // In Messenger a line around the bubble marks what is for us, and the
        // bar beside it what is under the pointer.
        let tinted = for_me && place.is_none();
        let opacity = if sending && place.is_none() {
            SENDING
        } else {
            1.
        };
        if !phone {
            let own = place.is_some_and(|place| place.shape.own);
            self.hover_rows.built(
                ix,
                HoverRow {
                    event: event.clone(),
                    available,
                    ground: place
                        .is_none()
                        .then(|| layers::ground(&theme, tinted, highlighted, opacity))
                        .flatten(),
                    opacity,
                    time: (!group_start && place.is_none()).then(|| time_label.clone()),
                    bar: if place.is_none() || own {
                        BarSide::Right
                    } else {
                        BarSide::Left
                    },
                    reactions: place
                        .is_none_or(|place| place.bar() == BarPlace::Beside { reactions: true }),
                },
            );
        }
        let (above, below) = model::row_padding(group_start, tinted, phone);
        let (inner, bar) = match place {
            Some(place) => {
                let introduces = place.shape.introduces;
                let id = |name| ElementId::named_usize(name, ix);
                let parts = messenger::Parts {
                    place,
                    picture: introduces.then(|| {
                        messenger::picture(id("sender-avatar"), &event.sender, columns, cx)
                    }),
                    name: introduces.then(|| {
                        sender::sender_name(id("sender"), &event.sender, &self.senders, cx)
                    }),
                    quote,
                    body: content,
                    cards: link_cards,
                    stamp: stamp.filter(|_| !edited && !covers_the_edge(&event, cx)),
                    mark,
                    bar,
                    below: [chips, thread, not_sent].into_iter().flatten().collect(),
                    for_me: for_me && !self.direct,
                    lift: lift.clone(),
                };
                (messenger::message(parts, &theme), None)
            }
            None => {
                let inner = v_flex()
                    .w_full()
                    // A reply's quote sits above the avatar row, joined to the avatar.
                    .children(quote)
                    .child(
                        h_flex().items_start().w_full().child(gutter).child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .children(header)
                                .child(trust_mark::beside(
                                    bubble(shape, &theme, content, link_cards, lift.as_ref()),
                                    mark,
                                ))
                                .children(chips)
                                .children(thread)
                                .children(not_sent),
                        ),
                    );
                (inner.into_any_element(), bar)
            }
        };
        let (left, right) = match place {
            Some(_) => {
                let side = messenger_model::sides(phone);
                (side, side)
            }
            None => model::row_sides(phone),
        };
        let row = v_flex()
            .id(ElementId::named_usize("event", ix))
            .relative()
            .w_full()
            .flex_none()
            .pl(px(left))
            .pr(px(right))
            .pt(px(above))
            .pb(px(below))
            .when(!phone, |row| row.rounded(radius::ROW))
            .text_size(fs(NAME_SIZE))
            .line_height(line_height)
            .on_hover(self.hover_listener(ix, Part::Row, cx))
            // The colour of a message for us or of the one jumped to, which would
            // cover a picture that moves under the messages.
            .when_some(
                highlighted
                    .then_some(theme.primary_container)
                    .or_else(|| tinted.then(|| theme.primary.opacity(TINT))),
                |row, color| match &lift {
                    Some(lift) => {
                        let corners = Corners::all(if phone { px(0.) } else { radius::ROW });
                        row.child(lift.fill(Depth::Row, color, corners, px(0.)))
                    }
                    None => row.bg(color),
                },
            )
            // Mentions of me and replies to me.
            .when(tinted, |row| {
                row.child(
                    div()
                        .absolute()
                        .left(px(2.))
                        .top(px(4.))
                        .bottom(px(4.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(theme.primary),
                )
            })
            .when(opacity < 1., |row| row.opacity(opacity))
            .when(available.any(), |row| {
                let context_event = event.clone();
                row.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, down: &MouseDownEvent, _, cx| {
                        this.open_menu(down.position, context_event.clone(), cx)
                    }),
                )
            })
            .child(inner)
            .children(bar)
            .when(!phone, |row| {
                row.child(self.hover_rows.place(ix, Spot::Row))
            });
        let row = match event.event_id.clone().filter(|_| self.can_swipe(&event)) {
            Some(id) => {
                let pose = self.swipe.pose(&id, cx.reduce_motion());
                phone::swipeable(id, pose, &theme, row).into_any_element()
            }
            None => row.into_any_element(),
        };
        div()
            .w_full()
            // A phone's rows go from edge to edge.
            .when(!phone && place.is_none(), |el| el.px(px(model::ROW_MARGIN)))
            .pt(if group_start {
                px(model::group_gap(
                    if phone { 10. } else { 12. },
                    self.spacing,
                ))
            } else {
                px(0.)
            })
            .child(row)
            .into_any_element()
    }
}

impl phone::Swipes for TimelineView {
    fn swipe(&mut self) -> &mut Swipe {
        &mut self.swipe
    }

    fn may_swipe(&self, id: &str) -> bool {
        self.index
            .event_at(id)
            .and_then(|ix| match &self.items.get(ix)?.kind {
                ItemKind::Event(event) => Some(self.can_swipe(event)),
                _ => None,
            })
            .unwrap_or(false)
    }

    fn swiped_reply(&mut self, id: String, _: &mut Window, cx: &mut Context<Self>) {
        // With less motion the row did not move; it says so this way.
        if cx.reduce_motion() {
            self.highlight(id.clone(), cx);
        }
        self.reply_to(&id, cx);
    }
}

/// The columns of the rows at the text size of `window`.
fn columns_now(phone: bool, window: &Window) -> model::Columns {
    model::columns(window.rem_size() / fs(16.).to_pixels(px(16.)), phone)
}

/// The size of the names and texts of messages.
const NAME_SIZE: f32 = 15.;

/// How far a phone scrolls before it offers the way back to the newest message.
const FAR_FROM_LATEST: f32 = 160.;

/// The space above and below the text in a bubble.
const BUBBLE_PADDING: f32 = 6.;

/// The full date and time of a message.
pub(super) fn full_time_tooltip(timestamp_ms: u64, cx: &mut App) -> gpui::AnyView {
    Tooltip::text(
        SharedString::from(model::local_full_time_label(timestamp_ms)),
        cx,
    )
}

fn bubble(
    shape: model::RowLayout,
    theme: &crate::theme::Theme,
    body: AnyElement,
    link_cards: Option<AnyElement>,
    lift: Option<&Lift>,
) -> AnyElement {
    if !shape.bubble {
        return v_flex().child(body).children(link_cards).into_any_element();
    }
    h_flex()
        .w_full()
        .child(
            v_flex()
                .min_w_0()
                .px(px(model::BUBBLE_SIDE))
                .py(px(BUBBLE_PADDING))
                .rounded(radius::PANEL)
                .when(shape.bubble_points, |bubble| bubble.rounded_tl(px(4.)))
                // Shows on the timeline and on a row under the pointer.
                .map(|bubble| {
                    let fill = theme.foreground.opacity(0.07);
                    let Some(lift) = lift else {
                        return bubble.bg(fill);
                    };
                    // It would cover the picture that moves under the messages.
                    let mut corners = Corners::all(radius::PANEL);
                    if shape.bubble_points {
                        corners.top_left = px(4.);
                    }
                    bubble
                        .relative()
                        .child(lift.fill(Depth::Bubble, fill, corners, px(0.)))
                })
                .child(body)
                .children(link_cards),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_content(
    event: &EventItem,
    text: Option<(Rc<RichText>, MentionContext)>,
    widest: f32,
    caption: CaptionPlace,
    jumbo: f32,
    theme: &crate::theme::Theme,
    lift: Option<&Lift>,
    cx: &mut Context<TimelineView>,
) -> AnyElement {
    let muted = theme.muted_foreground;
    match &event.content {
        EventContent::Message { body, .. } => match text {
            Some((rich, mentions)) => {
                let look = TextLook {
                    end: caption.end,
                    jumbo,
                };
                message_body(event, &rich, mentions, look, theme, cx)
            }
            None => body.clone().into_any_element(),
        },
        EventContent::Media(media) => render_media(event, media, widest, caption, theme, lift, cx),
        EventContent::Placeholder(text) => italic_line(text.clone(), muted),
        // Drawn by the row, which knows who may vote.
        EventContent::Poll(poll) => italic_line(format!("📊 {}", poll.question), muted),
        EventContent::Location { geo_uri, .. } => location_content(geo_uri, theme),
        content @ (EventContent::Redacted { .. }
        | EventContent::UnableToDecrypt { .. }
        | EventContent::Unsupported) => {
            fallback_line(content, theme).unwrap_or_else(|| div().into_any_element())
        }
        EventContent::State(content) => italic_line(content.to_plain(), muted),
    }
}

fn italic_line(text: String, color: gpui::Hsla) -> AnyElement {
    div()
        .italic()
        .text_color(color)
        .child(SharedString::from(text))
        .into_any_element()
}

type NoticeHandler = Box<dyn Fn(&mut Window, &mut App)>;

/// "Could not load …" with the reason and Retry, floating at the top of a
/// timeline (the room's or a thread's) where loading failed. It can be closed
/// if there is an `on_close`.
pub(super) fn load_failure_notice(
    id: &'static str,
    text: &'static str,
    detail: Option<String>,
    on_retry: impl Fn(&mut Window, &mut App) + 'static,
    on_close: Option<NoticeHandler>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .absolute()
        .top_2()
        .left_0()
        .right_0()
        .px(px(12.))
        .justify_center()
        .child(
            h_flex()
                .max_w_full()
                .gap(px(10.))
                .py(px(6.))
                .pl(px(14.))
                .pr(px(6.))
                .rounded(radius::ROW)
                .bg(theme.menu)
                .border_1()
                .border_color(theme.rim)
                .shadow(theme.shadow_1())
                .child(icon(Icon::Warning, px(16.)).color(theme.danger))
                .child(
                    v_flex()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(fs(font_size::BODY))
                                .font_weight(FontWeight::MEDIUM)
                                .child(text),
                        )
                        .children(detail.map(|detail| {
                            div()
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .line_clamp(2)
                                .child(detail)
                        })),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("{id}-retry")),
                        diddy_i18n::t!("Retry"),
                    )
                    .secondary()
                    .on_click(move |_, window, cx| on_retry(window, cx)),
                )
                .children(on_close.map(|on_close| {
                    IconButton::new(
                        SharedString::from(format!("{id}-close")),
                        Icon::Cross,
                        diddy_i18n::t!("Close"),
                    )
                    .on_click(move |_, window, cx| on_close(window, cx))
                })),
        )
        .into_any_element()
}

/// Runs a core command to completion and logs a failure.
pub(super) fn detach_logged<V: 'static, T: Send + 'static>(
    cx: &mut Context<V>,
    request: impl Future<Output = anyhow::Result<T>> + crate::SendOutsideWasm + 'static,
    what: &'static str,
) {
    crate::spawn_request(cx, async move {
        if let Err(err) = request.await {
            tracing::warn!("{what} failed: {err:#}");
        }
    })
    .detach();
}

pub(super) fn loading_spinner(theme: &crate::theme::Theme) -> impl IntoElement {
    h_flex()
        .absolute()
        .top_2()
        .left_0()
        .right_0()
        .justify_center()
        .child(
            div()
                .p_1p5()
                .rounded_full()
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .child(Spinner::new().size(px(16.))),
        )
}

/// The event with this ID, if it is loaded.
pub(super) fn event_of<'a>(
    items: &'a [TimelineItem],
    index: &TimelineIndex,
    event_id: &str,
) -> Option<&'a EventItem> {
    match &items.get(index.event_at(event_id)?)?.kind {
        ItemKind::Event(event) => Some(event),
        _ => None,
    }
}

pub(super) fn event_rc(
    event: &EventItem,
    slot: Option<&mut Option<Rc<EventItem>>>,
) -> Rc<EventItem> {
    let make = || Rc::new(event.clone());
    match slot {
        Some(slot) => slot.get_or_insert_with(make).clone(),
        None => make(),
    }
}

pub(super) fn sync_event_rcs(rcs: &mut Vec<Option<Rc<EventItem>>>, change: &RowChange) {
    match change {
        RowChange::Splice { range, count } => {
            rcs.splice(range.clone(), std::iter::repeat_n(None, *count));
        }
        RowChange::Update(ix) => {
            if let Some(slot) = rcs.get_mut(*ix) {
                *slot = None;
            }
        }
    }
}

impl TimelineView {
    /// Instead of the messages when the room could not be opened.
    fn render_not_opened(&self, cx: &mut Context<Self>) -> AnyElement {
        let why = self.load.failure().and_then(|(_, why)| why);
        let detail = why.unwrap_or_default().to_owned();
        v_flex()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .justify_center()
            .child(
                EmptyState::new(
                    Icon::Warning,
                    model::load_failure_text(LoadFailure::Open, false),
                )
                .text(detail)
                .action(
                    Button::new("timeline-open-retry", diddy_i18n::t!("Retry"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.retry_load(cx))),
                ),
            )
            .into_any_element()
    }
}

impl TimelineView {
    /// Tells that the message the user jumped to did not come, with Retry.
    fn render_missed_jump(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let jump = self.load.missed()?;
        let event_id = jump.event_id.clone();
        let (retry, close) = (cx.weak_entity(), cx.weak_entity());
        Some(load_failure_notice(
            "timeline-jump-failed",
            model::load_failure_text(LoadFailure::Message, false),
            Some(jump.why.clone()),
            move |_, cx| {
                retry
                    .update(cx, |this, cx| this.scroll_to_event(&event_id, cx))
                    .ok();
            },
            Some(Box::new(move |_, cx| {
                close
                    .update(cx, |this, cx| {
                        this.load.dismiss_missed();
                        cx.notify();
                    })
                    .ok();
            })),
            cx,
        ))
    }
}

impl TimelineView {
    /// What floats over the messages and their action bar: the chips to jump,
    /// the notices, and the placeholders while there are no messages.
    fn render_floats(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let phone = self.state.read(cx).phone;
        // The messages take these over only once they are drawn.
        let columns = columns_now(phone, window);
        let theme = cx.theme().clone();
        // The last row is nearly always one that shows.
        let visible = self.rows_up_to(1) > 0;
        let body = self.load.body(visible);
        let failure = self.load.failure().map(|(failure, _)| failure);
        // Older history shows its own placeholders above the first message.
        let busy = visible && failure.is_none() && !self.load.is_open() && !self.load.is_kept();
        let opening = (body == Body::Placeholders).then(|| self.render_opening(columns, cx));
        let not_opened = match body {
            Body::Failed => Some(self.render_not_opened(cx)),
            Body::Rows | Body::Placeholders => None,
        };
        let missed = (body != Body::Failed)
            .then(|| self.render_missed_jump(cx))
            .flatten();
        let failure = failure
            .filter(|_| visible && missed.is_none())
            .map(|failure| {
                let view = cx.weak_entity();
                load_failure_notice(
                    "timeline-load-failed",
                    model::load_failure_text(failure, false),
                    self.load
                        .failure()
                        .and_then(|(_, why)| why.map(str::to_owned)),
                    move |_, cx| {
                        view.update(cx, |this, cx| this.retry_load(cx)).ok();
                    },
                    None,
                    cx,
                )
            })
            .or(missed);
        // At the end there is no row, and all items are above.
        let top = self.rows.item_at(self.list.logical_scroll_top().item_ix);
        let top = top.unwrap_or(self.items.len());
        let unread_chips = visible
            && self.load.is_open()
            && (self.unread_line).chip(&self.items, &self.index, &self.filter, top);
        let latest_chip = visible && !self.at_bottom && (!phone || self.is_far_from_latest());
        let new_below = if self.load.is_around() {
            0
        } else {
            self.unseen.count()
        };

        div()
            .absolute()
            .top(self.under.0)
            .bottom(self.under.1)
            .left_0()
            .right_0()
            .children(opening)
            .children(not_opened)
            .when(busy, |el| el.child(loading_spinner(&theme)))
            .children(failure)
            .when(unread_chips, |el| {
                el.child(
                    h_flex()
                        .absolute()
                        .top(px(16.))
                        .left_0()
                        .right_0()
                        .justify_center()
                        .gap(px(8.))
                        .child(floats::float_chip(
                            "jump-to-unread",
                            Icon::MessageUnread,
                            diddy_i18n::t!("Jump to Unread"),
                            true,
                            cx.listener(|this, _, _, cx| this.jump_to_unread(cx)),
                            &theme,
                        ))
                        .child(floats::float_chip(
                            "mark-as-read",
                            Icon::CheckTwice,
                            diddy_i18n::t!("Mark as Read"),
                            false,
                            cx.listener(|this, _, _, cx| this.mark_all_read(cx)),
                            &theme,
                        )),
                )
            })
            .when(latest_chip && phone, |el| {
                el.child(div().absolute().bottom(px(12.)).right(px(12.)).child(
                    floats::latest_button(
                        new_below,
                        cx.listener(|this, _, _, cx| {
                            this.jump_to_latest(cx);
                            this.mark_read(true, cx);
                        }),
                        &theme,
                    ),
                ))
            })
            .when(latest_chip && !phone, |el| {
                el.child(h_flex().absolute().bottom(px(12.)).right(px(24.)).child(
                    floats::float_chip(
                        "jump-to-latest",
                        Icon::ArrowBottom,
                        latest_label(new_below),
                        new_below > 0,
                        cx.listener(|this, _, _, cx| {
                            this.jump_to_latest(cx);
                            // Changing follow mode does not emit a scroll event.
                            this.mark_read(true, cx);
                        }),
                        &theme,
                    ),
                ))
            })
            .into_any_element()
    }
}

impl Render for TimelineView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        super::image_viewer::thumbnails::begin(cx.entity_id());
        self.rich.begin_frame();
        self.hover_rows.begin_frame();
        self.moving.begin_frame();
        #[cfg(target_family = "wasm")]
        if let Some(room) = &self.room_id {
            crate::browser_access::messages(room, &self.items, &self.index, |i| {
                model::is_shown(&self.items, i, &self.filter)
            });
        }
        if let Some(room_id) = &self.room_id {
            self.opening
                .drawn(room_id, &self.items, self.load.is_kept(), window);
        }
        self.time_labels.sync(TimeContext::now());
        if self.swipe.frame(Instant::now(), cx.reduce_motion()) {
            window.request_animation_frame();
        }
        let phone = self.state.read(cx).phone;
        let columns = columns_now(phone, window);
        // Without names and pictures the rows are of another height.
        let direct = (self.state.read(cx).selected_room()).is_some_and(|room| room.is_direct);
        let messenger = messenger_model::is_on(self.layout);
        if columns != self.columns || (messenger && direct != self.direct) {
            self.columns = columns;
            self.list.remeasure();
        }
        self.direct = direct;
        if messenger {
            self.read_up_to
                .refresh(&self.items, self.state.read(cx).own_user_id());
        }
        if std::mem::take(&mut self.revealed) {
            cx.on_next_frame(window, |this, window, cx| {
                this.after_reveal(window.is_window_active(), cx)
            });
        }
        let theme = cx.theme().clone();
        let rows = list(
            self.list.clone(),
            cx.processor(|this, row, _window, cx| this.render_row(row, cx)),
        )
        .size_full()
        .pb(self.under.1);
        // Before the rows, which the list then lays out for this width.
        let measure = {
            let view = cx.weak_entity();
            canvas(
                move |bounds, _, cx| {
                    view.update(cx, |this, _| this.width = bounds.size.width.into())
                        .ok();
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_full()
        };

        let menu = self.menu.clone().map(|(position, event)| {
            let mut available = self.available(&event);
            available.selection = self.menu_selection.is_some();
            available.source = crate::settings::get(cx).developer_tools;
            if let Some(room_id) = self.room_id.as_deref() {
                crate::saved_store::fill_in(&mut available, room_id, event.event_id.as_deref(), cx);
            }
            crate::media_cache::fill_in(&mut available, &event, cx);
            let handler = self.action_handler(event.clone(), cx);
            let view = cx.weak_entity();
            let dismiss = move |window: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.menu = None;
                    // The phone sheet dismisses before invoking Copy.
                    cx.defer_in(window, |this, _, _| {
                        if this.menu.is_none() {
                            this.menu_selection = None;
                        }
                    });
                    cx.notify();
                })
                .ok();
            };
            let trust = event
                .event_id
                .as_deref()
                .and_then(|id| self.index.event_at(id))
                .and_then(|ix| self.index.warning_at(&self.items, ix));
            if crate::state::on_phone(cx) {
                let time = self.time_labels.clock_label(event.timestamp_ms).to_string();
                return phone_message_menu(
                    Lifted {
                        event: &event,
                        trust,
                        time,
                    },
                    available,
                    &self.menu_recents,
                    emoji::tone(cx),
                    &handler,
                    &theme,
                    dismiss,
                );
            }
            message_menu(
                position,
                available,
                MenuSubject {
                    has_reactions: !event.relations.reactions.is_empty(),
                    trust,
                },
                &self.menu_recents,
                &handler,
                &theme,
                dismiss,
            )
        });
        let viewer = self
            .viewer
            .as_ref()
            .map(|viewer| reaction_viewer::render(viewer, |this| &mut this.viewer, window, cx));
        let picker = self.picker.as_ref().map(|picker| {
            let view = cx.weak_entity();
            let close = move |_: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.picker = None;
                    cx.notify();
                })
                .ok();
            };
            picker.render(close, cx)
        });

        // Fills the cached view's bounds (see `Workspace::render_room`).
        v_flex()
            .size_full()
            .flex_1()
            .min_h_0()
            .child(
                div().relative().flex_1().min_h_0().child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| this.mark_read(true, cx)),
                        )
                        .child(measure)
                        // Before the bounce, which keeps drags at the ends for itself.
                        .child(
                            div()
                                .absolute()
                                .top(self.under.0)
                                .bottom(self.under.1)
                                .left_0()
                                .right_0()
                                .child(phone::lets_go_of_keyboard("timeline-keyboard", Way::Down)),
                        )
                        .child(bounce(
                            "timeline-ends",
                            Scrolls::list(self.list.clone(), self.under.1),
                            rows,
                        ))
                        // After the rows, to know which one the finger is on.
                        .child(phone::hear_swipes(cx.weak_entity())),
                ),
            )
            .children(menu)
            .children(picker)
            .children(viewer)
    }
}
