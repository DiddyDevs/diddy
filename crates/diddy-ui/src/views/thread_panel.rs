//! The side panel with one thread: its messages and a composer that sends
//! into the thread. Opened from a message's "reply in thread" action, the
//! "Thread" row above a thread's reply in the room or the thread list.

use std::rc::Rc;

use web_time::Instant;

use diddy_core::retention::now_ms;
use diddy_core::{
    Core, CoreEvent, CoreFuture, EventContent, EventItem, ItemKind, RoomPermissions, RoomSenders,
    SendState, StickerRef, SyncState, TimelineFilter, TimelineItem, TimelineUpdate, VoiceClip,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ElementId, Entity, EntityId, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, FollowMode, FontWeight, ListAlignment, ListScrollEvent, ListState,
    MouseButton, MouseDownEvent, Pixels, Point, SharedString, StyleRefinement, Task, WeakEntity,
    Window, div, list, point, px,
};

use super::attachments::{Attachments, AttachmentsEvent};
use super::media_message::{covers_the_edge, render_media};
use super::message_actions::{
    self as actions, ActionHandler, FloatingBoard, MessageAction, MessageIntent, ReactionPicker,
};
use super::message_body::{Bodies, JUMBO_EMOJI_SIZE, TextLook, mention_context, message_body};
use super::message_cards;
use super::message_fallback::{fallback_line, location_content};
use super::message_menu::{Lifted, MenuSubject, message_menu, phone_message_menu};
use super::messenger;
use super::newer_text::newer_text;
use super::phone;
use super::poll_card::PollCard;
use super::reaction_viewer::{self, ReactionViewer};
use super::thread_list::{PANEL_WIDTH, drawer_header};
use super::timeline::reveal::{reveal_row, shows_end};
use super::timeline::{self, sender};
use super::trust_mark;
use super::unsent_bar::unsent_bar;
use super::voice_recorder::{VoiceEvent, VoiceRecorderButton};
use super::workspace::autocomplete::{
    Completes, Completion, needs_a_file, outgoing, writes_a_message,
};
use crate::components::bounce::{Scrolls, bounce};
use crate::components::focus;
use crate::components::{
    Avatar, ContextMenu, IconButton, InputEvent, TextInput, h_flex, icon, v_flex,
};
use crate::emoji::{self, EmojiBoardEvent};
use crate::failed_action::FailedAction;
use crate::icons::Icon;
use crate::message_hover_model::{MessageHover, Part};
use crate::message_menu_model::event_permalink;
use crate::message_model::{
    Available, ComposerMode, edit_outgoing, is_for_me, last_editable, message_text, named_first,
    newest_reply, outgoing_text, quote_warning, thread_panel_reply_count, thread_reply_count_label,
};
use crate::messenger_model;
use crate::native::FieldKind;
use crate::phone_model::let_go::Way;
use crate::phone_model::swipe::Swipe;
use crate::read_request_model::ReadRequests;
use crate::retention_model::look;
use crate::rich_text::{Mention, RichText};
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::thread_composer_model::ThreadComposer;
use crate::timeline_model::{
    self as model, IndexBatch, LoadFailure, RowChange, TimeContext, TimeLabelCache, TimelineIndex,
    diff_groups, is_group_start, is_shown, neighbours,
};
use crate::unsaved_edit_model::{EditPlace, UnsavedEdit, UnsavedEdits};
use crate::unsent_model::{self, Place, Unsent, UnsentFile};

const OVERDRAW: Pixels = px(400.);
const AVATAR_SIZE: Pixels = px(28.);
/// Widest picture or file card that fits beside the avatar in the panel.
const MEDIA_WIDTH: f32 = 296.;
const PAGINATE_WITHIN_ROWS: usize = 4;
/// Replies requested per back-pagination.
const BATCH: u16 = 30;

/// What the panel asks of the workspace besides [`MessageIntent`].
pub enum ThreadPanelEvent {
    Close,
    /// What the composer holds for later changed, see [`ThreadPanel::draft`].
    DraftChanged,
}

/// The state of the panel, and as a view its messages. Everything around them
/// is drawn by [`ThreadDrawer`].
pub struct ThreadPanel {
    drawer: Entity<ThreadDrawer>,
    core: Core,
    room_id: String,
    root_event_id: String,
    at_edge: bool,
    items: Vec<TimelineItem>,
    event_rcs: Vec<Option<Rc<EventItem>>>,
    index: TimelineIndex,
    time_labels: TimeLabelCache<SharedString>,
    list: ListState,
    loaded: bool,
    paginating: bool,
    reached_start: bool,
    pagination_failed: bool,
    /// Why the thread did not open; shown with Retry.
    load_error: Option<String>,
    at_bottom: bool,
    /// A row was brought on screen: whether the end still shows is known once
    /// the list was laid out.
    revealed: bool,
    reads: ReadRequests,
    composer: Entity<TextInput>,
    /// Whether the composer writes a message, a reply or an edit.
    writing: ThreadComposer,
    /// What is typed in an edit, for when the panel closes before it is saved.
    edits: Entity<UnsavedEdits>,
    /// The version of the composer's text with which an edit came back.
    edit_returned: Option<u64>,
    /// Files waiting to be sent, above the text.
    attachments: Entity<Attachments>,
    voice: Entity<VoiceRecorderButton>,
    /// "Photos & Videos" or a file, where there is a choice.
    attach_menu: Option<Point<Pixels>>,
    /// The people, rooms and custom emoji picked for new messages. They are kept
    /// while the panel is open: only the text says whether one is sent.
    mentions: Vec<diddy_core::Mention>,
    /// The `@`, `#`, `:` and `/` menu above the composer.
    completion: Completion,
    /// The text and the cursor the menu and the pills are for.
    seen_composer: (u64, usize),
    /// Why the last message or edit failed, above the composer until the next send.
    error: Option<SharedString>,
    permissions: RoomPermissions,
    /// Power tags, bots and via servers of the room.
    senders: RoomSenders,
    menu: Option<(Point<Pixels>, Rc<EventItem>)>,
    /// The text that was selected when the menu opened.
    menu_selection: Option<String>,
    /// The most used emojis, read when the menu opened.
    menu_recents: Vec<String>,
    /// The message under the pointer, which shows its action bar.
    hover: MessageHover,
    /// The message a finger drags aside to reply.
    swipe: Swipe,
    /// The room's composer is replaced by a bar: nothing is answered there.
    read_only: bool,
    /// The reaction viewer, while open.
    viewer: Option<ReactionViewer>,
    picker: Option<ReactionPicker>,
    board: Option<FloatingBoard>,
    rich: Bodies,
    /// Polls whose last vote could not be sent.
    failed_votes: std::collections::HashSet<String>,
    /// The "Message Spacing" setting.
    spacing: diddy_core::settings::MessageSpacing,
    /// The "Message Layout" setting. Only Messenger looks different here.
    layout: diddy_core::settings::MessageLayout,
    /// The room is a direct chat.
    direct: bool,
    /// How wide the panel is.
    width: f32,
    /// The newest item somebody else has read up to.
    read_up_to: messenger_model::ReadPosition,
    /// Draws everything but what is past the room's retention time.
    filter: TimelineFilter,
    /// The age at which the room's messages are hidden.
    hide_after: Option<u64>,
    /// Wakes when the next message is that old.
    expiry_timer: Option<Task<()>>,
    /// Has the focus after a click between the messages.
    focus_handle: FocusHandle,
}

impl EventEmitter<ThreadPanelEvent> for ThreadPanel {}
impl EventEmitter<MessageIntent> for ThreadPanel {}

impl Drop for ThreadPanel {
    fn drop(&mut self) {
        // Commands start right away; nothing has to await the result.
        drop(
            self.core
                .close_thread(self.room_id.clone(), self.root_event_id.clone()),
        );
    }
}

impl Completes for ThreadPanel {
    fn completion(&self) -> &Completion {
        &self.completion
    }

    fn completion_mut(&mut self) -> &mut Completion {
        &mut self.completion
    }

    fn composer(&self) -> &Entity<TextInput> {
        &self.composer
    }

    fn room(&self, _: &App) -> Option<String> {
        Some(self.room_id.clone())
    }

    fn mentions(&self) -> &[diddy_core::Mention] {
        if self.writing.is_editing() {
            self.writing.edit_mentions()
        } else {
            &self.mentions
        }
    }

    fn mentions_mut(&mut self) -> &mut Vec<diddy_core::Mention> {
        if self.writing.is_editing() {
            self.writing.edit_mentions_mut()
        } else {
            &mut self.mentions
        }
    }

    fn edits(&self) -> bool {
        self.writing.is_editing()
    }

    // Those that act on the room are for its own composer.
    fn runs_command(&self, name: &str) -> bool {
        writes_a_message(name)
    }

    fn menu_view(&self, _: &Context<Self>) -> EntityId {
        self.drawer.entity_id()
    }
}

impl ThreadPanel {
    /// Whether the panel is the card's right edge, so its header rounds the
    /// card's top right corner. Set by the workspace on each render, which
    /// draws the header right after.
    pub fn set_at_edge(&mut self, at_edge: bool) {
        self.at_edge = at_edge;
    }

    /// Redraws what is around the messages, for a change that they do not
    /// show. A notified panel redraws them as well.
    fn redraw_drawer(&self, cx: &mut Context<Self>) {
        App::notify(cx, self.drawer.entity_id());
    }

    pub fn new(
        room_id: String,
        root_event_id: String,
        permissions: RoomPermissions,
        edits: Entity<UnsavedEdits>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        let core = state.read(cx).core().clone();
        cx.subscribe_in(
            &state,
            window,
            |this, _, event: &CoreEvent, window, cx| match event {
                CoreEvent::Thread {
                    room_id,
                    root_event_id,
                    update,
                } if *room_id == this.room_id && *root_event_id == this.root_event_id => {
                    this.apply_update(update, window, cx);
                    this.follow_edited(window, cx);
                    this.mark_read(window.is_window_active(), cx);
                }
                // The server's answer about packs comes after the `:` menu has
                // those that were known.
                CoreEvent::MentionDataChanged(rooms) => {
                    this.invalidate_mentions(rooms.as_deref(), window, cx);
                }
                CoreEvent::StickerPacksChanged => this.reload_custom_emoji(window, cx),
                CoreEvent::RoomSenders { room_id, senders } if *room_id == this.room_id => {
                    this.senders = senders.clone();
                    cx.notify();
                }
                CoreEvent::Sync(SyncState::Running) => {
                    this.retry_load(cx);
                    this.mark_read(window.is_window_active(), cx);
                }
                _ => {}
            },
        )
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            // The computer may have slept.
            this.expire(window, cx);
            this.mark_read(window.is_window_active(), cx)
        })
        .detach();
        // The messages are a cached view (#559), so they redraw only when
        // the panel is notified: the rows read profiles from the app state.
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        redraw_on(&state, cx, |_, change, _| {
            matches!(change, StateChange::Profile(_))
        });
        // The message menu reads whether a message is saved.
        let saved = crate::saved_store::store(cx);
        cx.observe(&saved, |this, _, cx| this.redraw_drawer(cx))
            .detach();
        let unsent = unsent_model::store(cx);
        cx.observe(&unsent, |this, _, cx| this.redraw_drawer(cx))
            .detach();

        let composer = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Prose)
                .placeholder(diddy_i18n::t!("Reply in thread"))
                .bare(true)
                .multiline(true)
                .accepts_attachments(true)
                .spell_check(true)
        });
        cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter {
                    shift: false,
                    secondary,
                } => {
                    if this.accept_autocomplete(window, cx) {
                    } else if crate::settings::get(cx).enter_sends(*secondary) {
                        this.submit(window, cx)
                    } else {
                        this.composer
                            .update(cx, |input, cx| input.insert("\n", window, cx));
                    }
                }
                // With nothing to complete, Tab goes on to the buttons.
                InputEvent::PressTab => {
                    if !this.accept_autocomplete(window, cx) {
                        window.focus_next(cx);
                    }
                }
                InputEvent::PressDown => this.move_autocomplete(1, cx),
                InputEvent::PressUp if this.completion.menu.is_some() => {
                    this.move_autocomplete(-1, cx)
                }
                InputEvent::PressUp => this.edit_last(window, cx),
                InputEvent::PressEscape if this.completion.menu.is_some() => {
                    this.close_autocomplete(cx)
                }
                InputEvent::PressEscape if this.voice.read(cx).is_recording() => {
                    this.voice.update(cx, |voice, cx| voice.cancel(cx))
                }
                InputEvent::PressEscape => this.cancel_mode(window, cx),
                InputEvent::PasteAttachments(item) => {
                    let attachments = this.attachments.clone();
                    if let Some(text) =
                        attachments.update(cx, |files, cx| files.stage_clipboard(item, cx))
                    {
                        this.composer
                            .update(cx, |input, cx| input.insert(text, window, cx));
                    }
                }
                // The send button follows what is typed without being told:
                // the field redraws with everything around it.
                InputEvent::Change => this.update_autocomplete(window, cx),
                _ => {}
            },
        )
        .detach();
        cx.observe_in(&composer, window, |this, composer, window, cx| {
            let input = composer.read(cx);
            let seen = (input.content_version(), input.cursor());
            // A blinking cursor also notifies.
            let before = std::mem::replace(&mut this.seen_composer, seen);
            if before == seen {
                return;
            }
            this.follow_cursor(window, cx);
            if before.0 != seen.0 {
                this.sync_pills(cx);
                this.keep_edit(cx);
                cx.emit(ThreadPanelEvent::DraftChanged);
            }
        })
        .detach();
        focus::offer(&composer.focus_handle(cx), window, cx);

        let (room, root) = (room_id.clone(), root_event_id.clone());
        let attachments = cx.new(|cx| Attachments::in_thread(room, root, cx));
        cx.subscribe_in(
            &attachments,
            window,
            |this, attachments, event: &AttachmentsEvent, window, cx| {
                match event {
                    AttachmentsEvent::SendRequested => {
                        if !this.attach_if_too_long(window, cx) {
                            this.send_files(window, cx)
                        }
                    }
                    AttachmentsEvent::Sent => this.follow_end(cx),
                    AttachmentsEvent::NotSent(unsent) => {
                        let (place, message) = unsent.as_ref().clone();
                        this.not_sent(place, message, window, cx)
                    }
                    // Enter in the composer sends, so it needs the focus after
                    // a drop or the file dialog.
                    AttachmentsEvent::Changed => {
                        if attachments.read(cx).has_staged() {
                            this.composer.focus_handle(cx).focus(window, cx);
                        }
                    }
                }
                this.redraw_drawer(cx);
            },
        )
        .detach();
        let voice = cx.new(VoiceRecorderButton::new);
        cx.subscribe_in(&voice, window, |this, _, event: &VoiceEvent, window, cx| {
            this.on_voice_event(event, window, cx)
        })
        .detach();
        cx.observe(&voice, |this, _, cx| this.redraw_drawer(cx))
            .detach();

        let list = ListState::new(0, ListAlignment::Bottom, OVERDRAW);
        list.set_follow_mode(FollowMode::Tail);
        let view = cx.weak_entity();
        list.set_scroll_handler(move |event, window, cx| {
            let active = window.is_window_active();
            view.update(cx, |this, cx| this.on_scroll(event, active, cx))
                .ok();
        });

        let panel = cx.weak_entity();
        let mut panel = Self {
            drawer: cx.new(|_| ThreadDrawer { panel }),
            core,
            room_id,
            root_event_id,
            at_edge: false,
            items: Vec::new(),
            event_rcs: Vec::new(),
            index: TimelineIndex::default(),
            time_labels: TimeLabelCache::default(),
            list,
            loaded: false,
            paginating: false,
            reached_start: false,
            pagination_failed: false,
            load_error: None,
            at_bottom: true,
            revealed: false,
            reads: ReadRequests::default(),
            composer,
            writing: ThreadComposer::default(),
            edits,
            edit_returned: None,
            attachments,
            voice,
            attach_menu: None,
            mentions: Vec::new(),
            completion: Completion::default(),
            seen_composer: Default::default(),
            error: None,
            permissions,
            senders: RoomSenders::default(),
            menu: None,
            menu_selection: None,
            menu_recents: Vec::new(),
            hover: MessageHover::default(),
            swipe: Swipe::default(),
            read_only: false,
            viewer: None,
            picker: None,
            board: None,
            rich: Bodies::default(),
            failed_votes: Default::default(),
            spacing: crate::settings::get(cx).message_spacing,
            layout: crate::settings::get(cx).message_layout,
            direct: false,
            width: PANEL_WIDTH.into(),
            read_up_to: messenger_model::ReadPosition::default(),
            filter: TimelineFilter::SHOW_ALL,
            hide_after: None,
            expiry_timer: None,
            focus_handle: cx.focus_handle(),
        };
        cx.observe(&crate::settings::store(cx), |this, _, cx| {
            let settings = crate::settings::get(cx);
            let (spacing, layout) = (settings.message_spacing, settings.message_layout);
            let spacing_changed = std::mem::replace(&mut this.spacing, spacing) != spacing;
            let layout_changed = std::mem::replace(&mut this.layout, layout) != layout;
            if spacing_changed || layout_changed {
                this.list.remeasure();
                cx.notify();
            }
        })
        .detach();
        panel.load_senders(cx);
        panel.open(cx);
        panel
    }

    /// Opens the thread's timeline; a failure shows with Retry.
    fn open(&mut self, cx: &mut Context<Self>) {
        self.load_error = None;
        let request = self
            .core
            .open_thread(self.room_id.clone(), self.root_event_id.clone());
        cx.spawn(async move |this, cx| {
            let Err(err) = request.await else {
                return;
            };
            tracing::warn!("opening the thread failed: {err:#}");
            this.update(cx, |this, cx| {
                if !this.loaded {
                    this.load_error = Some(format!("{err:#}"));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn retry_load(&mut self, cx: &mut Context<Self>) {
        if self.load_error.is_some() {
            self.open(cx);
        } else if self.pagination_failed {
            self.pagination_failed = false;
            self.paginate(cx);
        }
        cx.notify();
    }

    /// Whether row `ix` shows its action bar: the pointer is on it, or its
    /// menu is open.
    fn shows_bar(&self, ix: usize, event: &EventItem) -> bool {
        match &self.menu {
            Some((_, of)) => of.event_id.is_some() && of.event_id == event.event_id,
            None => self.hover.row() == Some(ix),
        }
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
            let over = *over && !window.last_input_was_touch();
            view.update(cx, |this, cx| {
                if this.hover.on(ix, part, over) {
                    cx.notify();
                }
            })
            .ok();
        }
    }

    pub(super) fn dismiss_selection(&mut self, cx: &mut Context<Self>) {
        crate::rich_text::forget_selection(cx.entity_id(), cx);
        self.menu = None;
        self.menu_selection = None;
    }

    fn open_menu(&mut self, position: Point<Pixels>, event: Rc<EventItem>, cx: &mut Context<Self>) {
        let data_dir = self.core.data_dir();
        crate::native::haptic(crate::native::Haptic::Lift, cx);
        self.menu_recents = actions::recent_emojis(&data_dir, cx);
        self.menu = Some((position, event));
        self.menu_selection = crate::rich_text::active_text(cx.entity_id(), cx);
        self.load_permissions(cx);
        crate::saved_store::prepare(cx);
        cx.notify();
    }

    /// Reads what we may do in the room again when the menu opens, so it never
    /// offers Delete on rights we have lost since the panel opened.
    fn load_permissions(&self, cx: &mut Context<Self>) {
        let request = self.core.room_permissions(self.room_id.clone());
        cx.spawn(async move |this, cx| match request.await {
            Ok(permissions) => {
                this.update(cx, |this, cx| {
                    if this.permissions != permissions {
                        this.set_permissions(permissions, cx);
                    }
                })
                .ok();
            }
            Err(err) => tracing::warn!("loading the room permissions failed: {err:#}"),
        })
        .detach();
    }

    fn load_senders(&self, cx: &mut Context<Self>) {
        let request = self.core.room_senders(self.room_id.clone());
        cx.spawn(async move |this, cx| match request.await {
            Ok(senders) => {
                this.update(cx, |this, cx| {
                    this.senders = senders;
                    cx.notify();
                })
                .ok();
            }
            Err(err) => tracing::warn!("loading the room's senders failed: {err:#}"),
        })
        .detach();
    }

    /// The files of the replies shown, for the viewers.
    pub fn viewer_entries(&self) -> Vec<super::image_viewer::ViewerEntry> {
        super::image_viewer::viewer_entries(&self.items, &self.filter, self.permissions())
    }

    pub fn root_event_id(&self) -> &str {
        &self.root_event_id
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// Whether the composer of the room is there to answer in.
    pub fn set_writable(&mut self, writable: bool, cx: &mut Context<Self>) {
        if self.read_only == writable {
            self.read_only = !writable;
            cx.notify();
        }
    }

    /// What the room accepts from us. One that was replaced has no composer to
    /// answer in, whatever its power levels say.
    fn permissions(&self) -> RoomPermissions {
        RoomPermissions {
            can_send_message: self.permissions.can_send_message && !self.read_only,
            ..self.permissions
        }
    }

    /// Whether swiping `event` answers it, as its menu offers.
    fn can_swipe(&self, event: &EventItem) -> bool {
        Available::for_event(event, self.permissions(), true).reply
    }

    pub fn set_permissions(&mut self, permissions: RoomPermissions, cx: &mut Context<Self>) {
        self.permissions = permissions;
        cx.notify();
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        focus::offer(&self.composer.focus_handle(cx), window, cx);
    }

    /// The field for what is typed while the keyboard is in the thread, but in no field.
    pub fn composer_with_keyboard(&self, window: &Window, cx: &App) -> Option<Entity<TextInput>> {
        let here = self.focus_handle.contains_focused(window, cx);
        here.then(|| self.composer.clone())
    }

    fn apply_update(
        &mut self,
        update: &TimelineUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match update {
            TimelineUpdate::Retention(hide_after) => self.hide_after = *hide_after,
            TimelineUpdate::Snapshot { items, .. } => {
                self.items = items.clone();
                self.read_up_to.invalidate();
                self.event_rcs = vec![None; self.items.len()];
                self.index.rebuild(&self.items);
                self.list.reset(self.items.len());
                self.list.set_follow_mode(FollowMode::Tail);
                self.hover.clear();
                self.loaded = true;
            }
            TimelineUpdate::Diffs(diffs) => {
                let mut batch = IndexBatch::default();
                for group in diff_groups(diffs) {
                    if let Some(change) = batch.apply(&mut self.items, group) {
                        self.read_up_to.invalidate();
                        timeline::sync_event_rcs(&mut self.event_rcs, &change);
                        self.hover.rows_changed(&change);
                        match &change {
                            RowChange::Splice { range, count } => {
                                self.list.splice(range.clone(), *count)
                            }
                            RowChange::Update(ix) => self.list.remeasure_items(*ix..*ix + 1),
                        }
                        let around = neighbours(&change, self.items.len());
                        if around.start < around.end {
                            self.list.remeasure_items(around);
                        }
                    }
                }
                self.index.update(&self.items, batch);
            }
        }
        if matches!(
            self.items.first().map(|item| &item.kind),
            Some(ItemKind::TimelineStart)
        ) {
            self.reached_start = true;
        }
        self.expire(window, cx);
        self.fill(cx);
        cx.notify();
    }

    /// Reads the clock: messages past the room's retention time go, and the
    /// timer is set for the next one.
    fn expire(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let seen = look(&self.items, &mut self.filter, self.hide_after, now_ms());
        self.expiry_timer = seen.next.map(|wait| {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update_in(cx, |this, window, cx| this.expire(window, cx))
                    .ok();
            })
        });
        if seen.changed.is_empty() {
            return;
        }
        for ix in seen.changed {
            self.list.remeasure_items(ix..ix + 1);
        }
        let cutoff = self.filter.expired_before_ms;
        if self
            .menu
            .take_if(|(_, event)| event.expired(cutoff))
            .is_some()
        {
            self.menu_selection = None;
        }
        self.follow_edited(window, cx);
        cx.notify();
    }

    /// Loads history while the thread is too short to fill the panel.
    fn fill(&mut self, cx: &mut Context<Self>) {
        if self.loaded && model::needs_more_history(&self.items) {
            self.paginate(cx);
        }
    }

    fn on_scroll(&mut self, event: &ListScrollEvent, window_active: bool, cx: &mut Context<Self>) {
        // Must not touch `self.list` here: the list is borrowed while calling us.
        self.at_bottom = !event.is_scrolled || event.is_following_tail;
        self.pagination_failed = false;
        if event.visible_range.start <= PAGINATE_WITHIN_ROWS {
            self.paginate(cx);
        }
        self.mark_read(window_active, cx);
    }

    /// The list was laid out with a revealed row: this is no scrolling by
    /// hand, which [`Self::on_scroll`] hears of.
    fn after_reveal(&mut self, window_active: bool, cx: &mut Context<Self>) {
        self.at_bottom = shows_end(&self.list);
        self.mark_read(window_active, cx);
    }

    /// Marks the thread as read when its newest reply is on screen.
    fn mark_read(&mut self, window_active: bool, cx: &mut Context<Self>) {
        if !(self.at_bottom && window_active && self.loaded) {
            return;
        }
        let Some((latest, timestamp_ms)) = newest_reply(&self.items, &self.root_event_id) else {
            return;
        };
        if self.reads.target() == Some(latest) {
            return;
        }
        let ticket = self.reads.ask(Some(latest));
        let request = self.core.mark_thread_read(
            self.room_id.clone(),
            self.root_event_id.clone(),
            latest.to_owned(),
            timestamp_ms,
        );
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                tracing::warn!("marking the thread as read failed: {err:#}");
                // The next scroll, activation or connection tries again.
                this.update(cx, |this, _| this.reads.failed(ticket)).ok();
            }
        })
        .detach();
    }

    fn retry(&self, transaction_id: String, cx: &mut Context<Self>) {
        let request = self.core.retry_send(
            self.room_id.clone(),
            Some(self.root_event_id.clone()),
            transaction_id,
        );
        super::timeline::detach_logged(cx, request, "retrying to send");
    }

    fn discard(&self, transaction_id: String, cx: &mut Context<Self>) {
        let request = self.core.abort_send(
            self.room_id.clone(),
            Some(self.root_event_id.clone()),
            transaction_id,
        );
        super::timeline::detach_logged(cx, request, "removing the unsent message");
    }

    fn paginate(&mut self, cx: &mut Context<Self>) {
        if !self.loaded || self.paginating || self.reached_start || self.pagination_failed {
            return;
        }
        self.paginating = true;
        cx.notify();
        let request =
            self.core
                .paginate_thread(self.room_id.clone(), self.root_event_id.clone(), BATCH);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.paginating = false;
                match result {
                    Ok(reached_start) => this.reached_start |= reached_start,
                    Err(err) => {
                        tracing::warn!("loading older replies failed: {err:#}");
                        this.pagination_failed = true;
                    }
                }
                this.fill(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The newest messages are on screen, also those that come next.
    fn follow_end(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.at_bottom = true;
        cx.notify();
    }

    /// Sends the waiting files, the text as the caption of the first and, if a
    /// reply is being written, as the answer. While a message is being edited
    /// its text is no caption: only the files go out.
    fn send_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editing = self.writing.is_editing();
        let written = if editing {
            Unsent::default()
        } else {
            self.written(cx)
        };
        let text =
            emoji::replace_shortcodes(written.text.trim(), &written.mentions, emoji::tone(cx));
        let caption = (!text.is_empty()).then_some(text);
        let room = self.room_id.clone();
        self.attachments.update(cx, |files, cx| {
            files.send(room, caption, written, window, cx)
        });
        if !editing {
            self.clear_composer(window, cx);
        }
    }

    /// Everything was sent: what the composer holds next.
    fn clear_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let next = self.writing.sent();
        self.composer
            .update(cx, |input, cx| input.set_value(next, window, cx));
        cx.notify();
    }

    /// Sends a finished recording, as a reply if one is being written, or says
    /// why there is none.
    fn on_voice_event(&mut self, event: &VoiceEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        match event {
            VoiceEvent::Recorded { clip, .. } => {
                let mode = self.take_reply(cx);
                self.send_voice(clip.clone(), mode, window, cx);
            }
            VoiceEvent::Started | VoiceEvent::Discarded => {}
            VoiceEvent::Failed(why) => self.error = Some(why.clone().into()),
        }
        cx.notify();
    }

    /// Sends a voice message, which answers the one in `mode`.
    fn send_voice(
        &mut self,
        clip: VoiceClip,
        mode: ComposerMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        let request = self.core.send_voice_message(
            self.room_id.clone(),
            Some(self.root_event_id.clone()),
            clip.clone(),
            mode.reply_id(),
        );
        let written = Unsent {
            mode,
            voice: Some(clip),
            ..Unsent::default()
        };
        self.give_back_unless_sent(written, request, window, cx);
        self.follow_end(cx);
    }

    /// Waits for `request`, which sends what was `written` here.
    fn give_back_unless_sent(
        &self,
        written: Unsent,
        request: CoreFuture<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.place(cx);
        cx.spawn_in(window, async move |this, cx| {
            let Err(err) = request.await else {
                return;
            };
            tracing::warn!("sending in the thread failed: {err:#}");
            let message = Unsent {
                error: format!("{err:#}"),
                ..written
            };
            unsent_model::give_back(&this, place, message, cx, Self::not_sent);
        })
        .detach();
    }

    /// Asks for files; first where from, if there is a choice.
    fn attach(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if cx.has_global::<crate::PhotoLibrary>() {
            self.attach_menu = Some(position);
            cx.notify();
        } else {
            self.attachments
                .update(cx, |files, cx| files.pick_files(cx));
        }
    }

    fn render_attach_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.attach_menu?;
        let view = cx.weak_entity();
        let close = move |cx: &mut App| {
            view.update(cx, |this, cx| {
                this.attach_menu = None;
                cx.notify();
            })
            .ok();
        };
        let (photos, files) = (self.attachments.clone(), self.attachments.clone());
        let (from_photos, from_files) = (close.clone(), close.clone());
        Some(
            ContextMenu::new(position, move |_, cx| close(cx))
                .above()
                .item_with_icon(
                    diddy_i18n::t!("Photos & Videos"),
                    Icon::Photo,
                    move |_, _, cx| {
                        from_photos(cx);
                        photos.update(cx, |files, cx| files.pick_photos(cx));
                    },
                )
                .item_with_icon(
                    diddy_i18n::t!("Attach file"),
                    Icon::File,
                    move |_, _, cx| {
                        from_files(cx);
                        files.update(cx, |files, cx| files.pick_files(cx));
                    },
                ),
        )
    }

    /// What the composer holds.
    fn written(&self, cx: &App) -> Unsent {
        Unsent {
            text: self.composer.read(cx).value().to_owned(),
            mentions: self.mentions().to_vec(),
            mode: self.writing.mode().clone(),
            ..Unsent::default()
        }
    }

    /// What there is to keep when the panel closes: what is typed and what it
    /// answers, but nothing of an edit. The files are [`Self::take_files`].
    pub fn draft(&self, cx: &App) -> Unsent {
        let (mode, text) = self.writing.draft(self.composer.read(cx).value());
        // The panel keeps every mention ever picked.
        let mentions = self
            .mentions
            .iter()
            .filter(|mention| {
                !diddy_core::mention_spans(text, std::slice::from_ref(*mention)).is_empty()
            })
            .cloned()
            .collect();
        Unsent {
            text: text.to_owned(),
            mentions,
            mode: mode.clone(),
            ..Unsent::default()
        }
    }

    /// Takes the files that wait to be sent, for when the panel closes.
    pub fn take_files(&self, cx: &mut Context<Self>) -> Vec<UnsentFile> {
        self.attachments
            .update(cx, |attachments, cx| attachments.take_files(cx))
    }

    /// A text too long for a message is attached as a file instead, as in the
    /// room. Returns whether that is what this Enter did.
    fn attach_if_too_long(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.writing.is_editing() {
            return false;
        }
        let typed = self.composer.read(cx).value().to_owned();
        let state = AppState::global(cx);
        let room = state.read(cx).mentioned_room(&self.room_id);
        let encrypted = room.is_some_and(|room| room.is_encrypted);
        if !needs_a_file(
            emoji::replace_shortcodes(typed.trim(), &self.mentions, emoji::tone(cx)),
            self.mentions.clone(),
            crate::settings::markdown(cx),
            None,
            encrypted,
            self.attachments.read(cx).has_staged(),
        ) {
            return false;
        }
        let attached = self
            .attachments
            .update(cx, |files, cx| files.attach_long_message(&typed, cx));
        if attached {
            // Unlike `set_value`, this can be undone.
            self.composer.update(cx, |input, cx| {
                input.replace_range(0..typed.len(), "", window, cx)
            });
        }
        true
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attach_if_too_long(window, cx) {
            return;
        }
        if !self.writing.is_editing() && self.attachments.read(cx).has_staged() {
            self.send_files(window, cx);
            return;
        }
        let written = self.written(cx);
        let original = match self.writing.mode() {
            ComposerMode::Edit {
                original, named, ..
            } => Some((original.as_str(), named.as_slice())),
            _ => None,
        };
        let editing = original.is_some();
        let Some(text) = outgoing_text(&written.text, &written.mentions, original) else {
            if editing && !written.text.trim().is_empty() {
                // Nothing changed: leave edit mode without sending.
                self.cancel_mode(window, cx);
            }
            return;
        };
        let markdown = crate::settings::get(cx).markdown_formatting;
        let body = emoji::replace_shortcodes(&text, &written.mentions, emoji::tone(cx));
        let message = match written.mode {
            ComposerMode::Edit { .. } => edit_outgoing(body, written.mentions.clone(), markdown),
            _ => outgoing(body, written.mentions.clone(), markdown),
        };
        let (room, root) = (self.room_id.clone(), self.root_event_id.clone());
        let request = match written.mode.clone() {
            ComposerMode::Send => self.core.send_in_thread(room, root, message),
            // Begun only in a room's composer.
            ComposerMode::ReplyPrivately(quote) => {
                let message = diddy_core::Outgoing {
                    quote: Some(quote.clone()),
                    ..message
                };
                self.core.send_in_thread(room, root, message)
            }
            ComposerMode::Reply { event_id, .. } => {
                self.core.send_reply(room, Some(root), event_id, message)
            }
            ComposerMode::Edit { event_id, .. } => {
                self.core.edit_message(room, Some(root), event_id, message)
            }
        };
        self.give_back_unless_sent(written, request, window, cx);
        // If the save fails, the text comes back with `not_sent`.
        self.forget_edit(cx);
        self.clear_composer(window, cx);
        self.follow_end(cx);
    }

    /// The emoji and stickers of the composer, at the click that opened them.
    fn open_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.board = Some(FloatingBoard::open(
            &self.core,
            self.room_id.clone(),
            window,
            cx,
            Self::on_board_event,
        ));
        cx.notify();
    }

    fn on_board_event(
        &mut self,
        event: &EmojiBoardEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, more) = match event {
            EmojiBoardEvent::Emoji { emoji, more } => {
                (Some(emoji.write(self.mentions_mut())), *more)
            }
            EmojiBoardEvent::Sticker { sticker, more } => {
                self.send_sticker(sticker.clone(), cx);
                (None, *more)
            }
            EmojiBoardEvent::TabChanged(_) | EmojiBoardEvent::Dismissed => (None, false),
        };
        if let Some(text) = text {
            self.composer
                .update(cx, |input, cx| input.insert(&text, window, cx));
        }
        if !more {
            self.board = None;
            focus::offer(&self.composer.focus_handle(cx), window, cx);
        }
        cx.notify();
    }

    /// Sends a sticker, as a reply if one is being written.
    fn send_sticker(&mut self, sticker: StickerRef, cx: &mut Context<Self>) {
        self.error = None;
        let reply_to = self.take_reply(cx).reply_id();
        let request = self.core.send_sticker(
            self.room_id.clone(),
            Some(self.root_event_id.clone()),
            sticker,
            reply_to,
        );
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                this.update(cx, |this, cx| {
                    this.error = Some(format!("{err:#}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        self.follow_end(cx);
    }

    /// Ends a reply for something that is not text. What is typed stays.
    fn take_reply(&mut self, cx: &mut Context<Self>) -> ComposerMode {
        let mode = self.writing.mode().clone();
        if !matches!(mode, ComposerMode::Reply { .. }) {
            return ComposerMode::Send;
        }
        self.writing.cancel();
        cx.emit(ThreadPanelEvent::DraftChanged);
        mode
    }

    /// The composer, framed like the one of the room: emoji, text and send,
    /// with what is being answered or edited above them.
    fn render_composer(
        &self,
        mode_bar: Option<AnyElement>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let focused = self.composer.focus_handle(cx).contains_focused(window, cx);
        let empty = self.composer.read(cx).value().trim().is_empty()
            && !self.attachments.read(cx).has_staged();
        let recording = self.voice.read(cx).is_active();
        let (emoji, send, attach) = (cx.weak_entity(), cx.weak_entity(), cx.weak_entity());
        if crate::state::on_phone(cx) {
            let button = div()
                .id("thread-send")
                .flex_none()
                .size(px(30.))
                .m(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .child(icon(Icon::ArrowTop, px(18.)))
                .on_click(move |_, window, cx| {
                    send.update(cx, |this, cx| this.submit(window, cx)).ok();
                });
            let add = h_flex()
                .id("thread-attach")
                .flex_none()
                .size(px(42.))
                .justify_center()
                .child(icon(Icon::Plus, px(20.)).color(theme.muted_foreground))
                .on_click(cx.listener(|this, _, _, cx| this.attach(Default::default(), cx)));
            let emoji = h_flex()
                .id("thread-emoji")
                .flex_none()
                .size(px(42.))
                .justify_center()
                .child(icon(Icon::Smile, px(23.)).color(theme.muted_foreground))
                .on_click(cx.listener(|this, _, window, cx| this.open_board(window, cx)));
            // As in the room, see `phone_composer_row` there.
            let field = h_flex()
                .w_full()
                .items_end()
                .min_h(px(42.))
                .rounded(px(21.))
                .bg(theme.input_background)
                .when(!recording, |el| {
                    el.child(add)
                        .child(div().flex_1().min_w_0().child(self.composer.clone()))
                        .child(emoji)
                })
                .map(|el| {
                    if empty || recording {
                        el.justify_end().child(self.voice.clone())
                    } else {
                        el.child(button)
                    }
                });
            return v_flex()
                .gap(px(4.))
                .children(mode_bar)
                .child(self.attachments.clone())
                .child(field);
        }
        let slot = |button: IconButton| div().flex_none().mb(px(8.)).child(button.round());
        v_flex()
            .relative()
            .rounded(radius::CARD)
            .border_1()
            .border_color(theme.foreground.opacity(if focused { 0.22 } else { 0.10 }))
            .bg(theme.background.opacity(0.94))
            .shadow(theme.shadow_1())
            .child(self.attachments.clone())
            .children(mode_bar)
            .child(
                h_flex()
                    .items_end()
                    .min_h(px(48.))
                    .pl(px(8.))
                    .pr(px(8.))
                    .gap(px(4.))
                    // A recording takes the place of what writes text.
                    .when(!recording, |row| {
                        row.child(slot(
                            IconButton::new(
                                "thread-attach",
                                Icon::PlusCircle,
                                diddy_i18n::t!("Attach file"),
                            )
                            .on_click(
                                move |event: &ClickEvent, _, cx| {
                                    let above = event.position() - point(px(0.), px(20.));
                                    attach.update(cx, |this, cx| this.attach(above, cx)).ok();
                                },
                            ),
                        ))
                        .child(div().flex_1().min_w_0().child(self.composer.clone()))
                    })
                    .when(recording, |row| row.justify_end())
                    .child(div().flex_none().mb(px(8.)).child(self.voice.clone()))
                    .when(!recording, |row| {
                        row.child(slot(
                            IconButton::new(
                                "thread-emoji",
                                Icon::Smile,
                                diddy_i18n::t!("Emojis & Stickers"),
                            )
                            .on_click(move |_, window, cx| {
                                emoji
                                    .update(cx, |this, cx| this.open_board(window, cx))
                                    .ok();
                            }),
                        ))
                        .child(slot(
                            IconButton::new("thread-send", Icon::Send, diddy_i18n::t!("Send"))
                                .disabled(empty)
                                .on_click(move |_, window, cx| {
                                    send.update(cx, |this, cx| this.submit(window, cx)).ok();
                                }),
                        ))
                    }),
            )
    }

    /// Up in an empty composer edits our last message of the thread.
    fn edit_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.writing.mode().is_send() || !self.composer.read(cx).value().is_empty() {
            return;
        }
        if let Some(event) = last_editable(&self.items, self.filter.expired_before_ms).cloned() {
            self.begin_edit(&event, window, cx);
        }
    }

    /// Where the composer's messages belong.
    fn place(&self, cx: &App) -> Place {
        Place::new(&self.room_id, Some(&self.root_event_id), cx)
    }

    /// `message` was not sent and has no place in the thread: it goes back into
    /// the composer. If that is busy with something else by now, it waits above
    /// it.
    fn not_sent(
        &mut self,
        place: Place,
        message: Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let staged = self.attachments.read(cx).has_staged();
        let typed = self.composer.read(cx).value();
        // Something newer was typed for the same message and set aside.
        let edited_since = match &message.mode {
            ComposerMode::Edit { event_id, .. } => {
                let edits = self.edits.read(cx);
                edits.get(&self.edit_place(), event_id).is_some()
            }
            _ => false,
        };
        if !edited_since && self.writing.takes(&message, typed, staged) {
            // The bar of a message that waits tells the reason itself.
            self.error = Some(message.error_text().into());
            self.put_back(message, window, cx);
        } else {
            unsent_model::keep(place, message, cx);
        }
        cx.notify();
    }

    fn put_back(&mut self, mut message: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(clip) = message.voice.take() {
            self.send_voice(clip, message.mode, window, cx);
            return;
        }
        let files = std::mem::take(&mut message.files);
        if !files.is_empty() {
            self.attachments
                .update(cx, |attachments, cx| attachments.stage_again(files, cx));
        }
        if !matches!(message.mode, ComposerMode::Edit { .. }) {
            for mention in &message.mentions {
                if !self.mentions.contains(mention) {
                    self.mentions.push(mention.clone());
                }
            }
        }
        let message = self.edits.read(cx).put_back(&self.edit_place(), message);
        let text = self
            .writing
            .put_back(message, self.composer.read(cx).value());
        self.composer
            .update(cx, |input, cx| input.set_value(text, window, cx));
        // The message of an edit may be gone by now.
        self.follow_edited(window, cx);
        cx.notify();
    }

    /// Fills the composer of a panel that just opened with what the last one of
    /// this thread was closed with.
    pub(super) fn restore(
        &mut self,
        mut left: Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let files = std::mem::take(&mut left.files);
        self.attachments
            .update(cx, |attachments, cx| attachments.restore(files, cx));
        self.put_back(left, window, cx);
        // An edit that was open then takes the composer again.
        let edit = self.edits.read(cx).open(&self.edit_place()).cloned();
        if let Some(edit) = edit {
            self.take_edit(edit, window, cx);
            self.edit_returned = Some(self.composer.read(cx).content_version());
        }
    }

    /// Where messages are edited here.
    fn edit_place(&self) -> EditPlace {
        EditPlace {
            room_id: self.room_id.clone(),
            thread_root: Some(self.root_event_id.clone()),
        }
    }

    /// Keeps the text of the edit, if there is one.
    pub fn keep_edit(&self, cx: &mut Context<Self>) {
        if let Some(edit) = self.writing.edit(self.composer.read(cx).value()) {
            let place = self.edit_place();
            self.edits.update(cx, |edits, cx| {
                edits.keep(&place, edit);
                cx.notify();
            });
        }
    }

    /// The edit ends, and its text is no longer needed.
    fn forget_edit(&self, cx: &mut Context<Self>) {
        if let ComposerMode::Edit { event_id, .. } = self.writing.mode() {
            let place = self.edit_place();
            self.edits.update(cx, |edits, cx| {
                edits.forget(&place, event_id);
                cx.notify();
            });
        }
    }

    /// Puts `edit` into the composer. What is being typed there waits until it is done.
    fn take_edit(&mut self, edit: UnsavedEdit, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.writing.take_edit(edit, self.composer.read(cx).value());
        self.composer
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// Follows the messages with unsaved edits: the one in the composer, and those set aside.
    fn follow_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_open_edit(window, cx);
        let message = |event_id: &str| timeline::event_of(&self.items, &self.index, event_id);
        let edits = self.edits.read(cx);
        let gone = edits.gone(&self.room_id, message, self.filter.expired_before_ms);
        if !gone.is_empty() {
            self.edits.update(cx, |edits, cx| {
                edits.forget_gone(&self.room_id, &gone);
                cx.notify();
            });
        }
    }

    /// See [`UnsavedEdit::follow`].
    fn follow_open_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.composer.read(cx);
        let untouched = self.edit_returned == Some(input.content_version());
        let Some(edit) = self.writing.edit(input.value()) else {
            return;
        };
        let Some(event) = timeline::event_of(&self.items, &self.index, &edit.event_id) else {
            return;
        };
        match edit.follow(event, self.filter.expired_before_ms, untouched) {
            // The text stays, only what it is compared with is new.
            Some(edit) => {
                self.writing.take_edit(edit, "");
            }
            None => self.cancel_mode(window, cx),
        }
    }

    /// Says over the composer that the message edited there was changed elsewhere.
    fn newer_text(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.writing.edit(self.composer.read(cx).value())?;
        let event = timeline::event_of(&self.items, &self.index, &edit.event_id)?;
        let now = edit.newer(event)?;
        let text = now.text.clone();
        let take = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.take_newer(now.clone(), window, cx);
        });
        Some(newer_text(text, take, cx))
    }

    /// Goes on with the text that the message got elsewhere. Undo brings back what was typed.
    fn take_newer(&mut self, mut now: UnsavedEdit, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.composer.read(cx).value().len();
        now.mentions = named_first(&now.mentions, self.writing.edit_mentions());
        let text = self.writing.take_edit(now, "");
        self.composer.update(cx, |input, cx| {
            input.replace_range(0..typed, &text, window, cx);
        });
        self.keep_edit(cx);
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn begin_edit(&mut self, event: &EventItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = UnsavedEdit::of(event) else {
            return;
        };
        self.keep_edit(cx);
        let place = self.edit_place();
        let edit = self.edits.update(cx, |edits, cx| {
            cx.notify();
            edits.begin(&place, message)
        });
        self.take_edit(edit, window, cx);
        self.error = None;
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn begin_reply(&mut self, event: &EventItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mode) = ComposerMode::reply_to(event) {
            self.set_edit_aside(cx);
            if let Some(text) = self.writing.begin_reply(mode) {
                self.composer
                    .update(cx, |input, cx| input.set_value(text, window, cx));
            }
            self.composer.focus_handle(cx).focus(window, cx);
            // The field may hold the same text as before.
            cx.emit(ThreadPanelEvent::DraftChanged);
            cx.notify();
        }
    }

    /// An edit gives way to a reply. Its text is back when its message is edited again.
    fn set_edit_aside(&self, cx: &mut Context<Self>) {
        if self.writing.is_editing() {
            self.keep_edit(cx);
            let place = self.edit_place();
            self.edits.update(cx, |edits, cx| {
                edits.set_aside(&place);
                cx.notify();
            });
        }
    }

    /// Begins a reply to one of the messages, as its menu does.
    pub fn reply_to(&mut self, event_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let event = self.items.iter().find_map(|item| match &item.kind {
            ItemKind::Event(event) if event.event_id.as_deref() == Some(event_id) => {
                Some(event.clone())
            }
            _ => None,
        });
        if let Some(event) = event {
            self.begin_reply(&event, window, cx);
        }
    }

    fn cancel_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.writing.mode().is_send() {
            return;
        }
        self.forget_edit(cx);
        if let Some(text) = self.writing.cancel() {
            self.composer
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
        self.error = None;
        cx.emit(ThreadPanelEvent::DraftChanged);
        cx.notify();
    }

    fn toggle_reaction(
        &self,
        event_id: String,
        (key, shortcode): (String, Option<String>),
        cx: &mut Context<Self>,
    ) {
        let request = self.core.toggle_reaction(
            self.room_id.clone(),
            Some(self.root_event_id.clone()),
            event_id,
            key,
            shortcode,
        );
        // Only taking one back fails here: a new one is queued, and a refusal
        // of that is told when it comes.
        cx.spawn(async move |_, cx| {
            if let Err(err) = request.await {
                cx.update(|cx| FailedAction::React.tell(&err, cx));
            }
        })
        .detach();
    }

    fn vote(&mut self, event_id: String, answers: Vec<String>, cx: &mut Context<Self>) {
        self.failed_votes.remove(&event_id);
        let request = self.core.vote_poll(
            self.room_id.clone(),
            Some(self.root_event_id.clone()),
            event_id.clone(),
            answers,
        );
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
        let request = self.core.end_poll(
            self.room_id.clone(),
            Some(self.root_event_id.clone()),
            event_id,
        );
        cx.spawn(async move |_, cx| {
            if let Err(err) = request.await {
                cx.update(|cx| FailedAction::EndPoll.tell(&err, cx));
            }
        })
        .detach();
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
                self.picker = Some(ReactionPicker::open(
                    event_id,
                    &self.core,
                    self.room_id.clone(),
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
            MessageAction::Reply => self.begin_reply(event, window, cx),
            MessageAction::ReplyPrivately => cx.emit(MessageIntent::ReplyPrivately {
                event: Box::new(event.clone()),
                room_id: self.room_id.clone(),
                via: self.senders.via.clone(),
            }),
            MessageAction::OpenElsewhere { room_id, event_id } => {
                cx.emit(MessageIntent::OpenElsewhere { room_id, event_id });
            }
            // Everything here is in the thread already.
            MessageAction::ReplyInThread | MessageAction::OpenThread | MessageAction::Pin(_) => {}
            MessageAction::Vote(answers) => self.vote(event_id, answers, cx),
            MessageAction::EndPoll => self.end_poll(event_id, cx),
            MessageAction::Edit => self.begin_edit(event, window, cx),
            MessageAction::Delete => cx.emit(MessageIntent::Delete {
                event: Box::new(event.clone()),
                thread_root: Some(self.root_event_id.clone()),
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
            MessageAction::ViewSource => {
                cx.emit(MessageIntent::ViewSource {
                    event_id,
                    thread_root: Some(self.root_event_id.clone()),
                });
            }
            MessageAction::Report => {
                cx.emit(MessageIntent::Report { event_id });
            }
            MessageAction::ToggleSaved => {
                cx.emit(MessageIntent::ToggleSaved {
                    room_id: self.room_id.clone(),
                    event_id,
                });
            }
            MessageAction::ScrollTo(target) => {
                if let Some(ix) = self.index.event_at(&target) {
                    reveal_row(&self.list, ix);
                    self.revealed = true;
                    cx.notify();
                }
            }
            action @ (MessageAction::CopyPicture
            | MessageAction::Download
            | MessageAction::ShowInFolder) => actions::file_action(event, &action, cx),
            MessageAction::CopyLink => {
                let link = event_permalink(&self.room_id, &event_id, &self.senders.via);
                actions::copy_text(link, cx);
            }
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

    fn action_handler(&self, event: Rc<EventItem>, cx: &mut Context<Self>) -> ActionHandler {
        let view = cx.weak_entity();
        Rc::new(move |action, window, cx| {
            view.update(cx, |this, cx| {
                this.on_message_action(&event, action, window, cx)
            })
            .ok();
        })
    }

    fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.items.get(ix) else {
            return gpui::Empty.into_any_element();
        };
        // Card commands, expired messages and the dividers that only had those.
        if !is_shown(&self.items, ix, &self.filter) {
            return gpui::Empty.into_any_element();
        }
        let theme = cx.theme().clone();
        match &item.kind {
            ItemKind::Event(event) => {
                let group_start = is_group_start(&self.items, ix, &self.filter);
                let event = timeline::event_rc(event, self.event_rcs.get_mut(ix));
                let rich = self.rich.get(&self.items[ix].id, &event);
                let is_root = event.event_id.as_deref() == Some(self.root_event_id.as_str());
                let row = self.render_event(ix, event, group_start, rich, cx);
                if !is_root {
                    return row;
                }
                let replies = thread_panel_reply_count(&self.items, &self.root_event_id);
                v_flex()
                    // Without a width the root message would not wrap.
                    .w_full()
                    .child(row)
                    .child(
                        h_flex()
                            .px_3()
                            .py_2()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(fs(font_size::CAPTION))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child(thread_reply_count_label(replies)),
                            )
                            .child(div().flex_1().h(px(1.)).bg(theme.border)),
                    )
                    .into_any_element()
            }
            ItemKind::DateDivider { timestamp_ms } => {
                let label = self.time_labels.day_label(*timestamp_ms);
                if messenger_model::is_on(self.layout) {
                    timeline::dividers::day_pill(label, &theme)
                } else {
                    timeline::dividers::day_divider(label, &theme)
                }
            }
            ItemKind::ReadMarker | ItemKind::TimelineStart => gpui::Empty.into_any_element(),
        }
    }

    fn render_event(
        &mut self,
        ix: usize,
        event: Rc<EventItem>,
        group_start: bool,
        rich: Option<Rc<RichText>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        if let EventContent::State(text) = &event.content {
            return div()
                .px_3()
                .py_0p5()
                .text_xs()
                .text_color(muted)
                .when(messenger_model::is_on(self.layout), |el| el.text_center())
                .child(SharedString::from(text.to_plain()))
                .into_any_element();
        }

        let available = Available::for_event(&event, self.permissions(), true);
        let handler = self.action_handler(event.clone(), cx);
        // A phone has the menu of a long press for it.
        let shows_bar = available.any() && theme.cell.is_none() && self.shows_bar(ix, &event);
        let time = self.time_labels.header_label(event.timestamp_ms);

        // On a phone it has the grid of the room.
        let phone = theme.cell.is_some();
        let scale = f32::from(crate::theme::text_scale(cx)) / 100.;
        let columns = crate::timeline_model::columns(scale, phone);
        let place = messenger_model::is_on(self.layout).then(|| {
            let emoji = rich.as_ref().map_or(0, |rich| rich.lone_emoji());
            let room = messenger::Room {
                direct: self.direct,
                width: self.width,
                columns,
                narrow: true,
            };
            messenger::Place::new(&event, group_start, emoji, false, room)
        });
        let inside = place.map(|place| {
            let own = place.shape.own;
            let ground = messenger_model::fill(&theme, own);
            (messenger_model::inside(&theme, own), ground)
        });
        let mark = {
            let trust = self.index.warning_at(&self.items, ix);
            let event = event.clone();
            trust_mark::mark(
                ElementId::NamedInteger("thread-trust-mark".into(), ix as u64),
                trust,
                crate::state::on_phone(cx),
                &theme,
                cx.listener(move |this: &mut Self, click: &ClickEvent, _, cx| {
                    this.open_menu(click.position(), event.clone(), cx);
                }),
            )
        };
        let widest = match &place {
            Some(place) => place.widest_content(mark.is_some()),
            None => phone::in_message(MEDIA_WIDTH),
        };
        let stamp = place.map(|place| {
            let stamp = messenger::Stamp {
                id: ElementId::named_usize("thread-stamp", ix),
                label: self.time_labels.clock_label(event.timestamp_ms),
                timestamp_ms: event.timestamp_ms,
                delivery: messenger_model::delivery(&event, ix, self.read_up_to.index()),
            };
            (
                place.stamp_place(&event, rich.as_deref(), widest, cx),
                stamp,
            )
        });
        let caption = place
            .map(|_| messenger::caption(stamp.as_ref()))
            .unwrap_or_default();
        let content: AnyElement = if let Some(card) = &event.card {
            message_cards::render(
                &message_cards::card_key(ix, &event),
                card,
                Some(&self.room_id),
                widest,
                Some(cx.entity_id()),
                cx,
            )
        } else {
            match &event.content {
                EventContent::Message { body, .. } => match &rich {
                    Some(rich) => {
                        let mentions = mention_context(
                            rich,
                            |id| self.index.sender_name(id),
                            Some(&self.room_id),
                            cx,
                        );
                        let theme = inside.as_ref().map_or(&theme, |(inside, _)| inside);
                        let look = TextLook {
                            end: caption.end,
                            jumbo: place.map_or(JUMBO_EMOJI_SIZE, |place| place.jumbo),
                        };
                        message_body(&event, rich, mentions, look, theme, cx)
                    }
                    None => body.clone().into_any_element(),
                },
                EventContent::Media(media) => {
                    let theme = inside.as_ref().map_or(&theme, |(inside, _)| inside);
                    render_media(&event, media, widest, caption, theme, None, cx)
                }
                EventContent::Poll(poll) => PollCard {
                    id: ElementId::named_usize("thread-poll", ix),
                    poll,
                    me: crate::state::AppState::global(cx).read(cx).own_user_id(),
                    can_vote: available.vote,
                    failed: event
                        .event_id
                        .as_ref()
                        .is_some_and(|id| self.failed_votes.contains(id)),
                }
                .render(&theme, handler.clone()),
                EventContent::Placeholder(text) => div()
                    .italic()
                    .text_color(muted)
                    .child(text.clone())
                    .into_any_element(),
                EventContent::Location { geo_uri, .. } => location_content(geo_uri, &theme),
                content @ (EventContent::Redacted { .. }
                | EventContent::UnableToDecrypt { .. }
                | EventContent::Unsupported) => {
                    fallback_line(content, &theme).unwrap_or_else(|| div().into_any_element())
                }
                EventContent::State(text) => div()
                    .child(SharedString::from(text.to_plain()))
                    .into_any_element(),
            }
        };

        let (width, avatar_size) = if phone {
            (px(columns.gutter), px(columns.avatar))
        } else {
            (px(36.), AVATAR_SIZE)
        };
        let quote = event
            .relations
            .in_reply_to
            .as_ref()
            .filter(|_| group_start)
            .map(|reply| {
                let reply = reply.clone().without_expired(self.filter.expired_before_ms);
                let original = self.index.event_at(&reply.event_id);
                let trust = quote_warning(&self.items, &self.index, original, &reply);
                if let Some((inside, ground)) = &inside {
                    return messenger::quote(
                        ix,
                        reply,
                        trust,
                        actions::QuoteKind::Reply,
                        &self.senders,
                        &handler,
                        *ground,
                        inside,
                        cx,
                    );
                }
                actions::reply_quote(
                    ix,
                    reply,
                    trust,
                    actions::QuoteKind::Reply,
                    width,
                    avatar_size,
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
            None,
            &theme,
            Some(cx.entity_id()),
            cx,
        );
        let remove = |cx: &mut Context<Self>| {
            event.transaction_id.clone().map(|id| {
                Box::new(cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                    this.discard(id.clone(), cx)
                })) as Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>
            })
        };
        let failed = match &event.send_state {
            SendState::Sent | SendState::Sending => None,
            SendState::Waiting => Some(actions::waiting(ix, remove(cx), &theme)),
            SendState::Failed { error, verify } => {
                let retry = event.transaction_id.clone().map(|id| {
                    Box::new(cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.retry(id.clone(), cx)
                    })) as Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>
                });
                let room = place.map_or_else(|| phone::in_message(MEDIA_WIDTH), |it| it.most);
                let remove = remove(cx);
                Some(actions::not_sent(
                    ix, error, *verify, retry, remove, room, &theme,
                ))
            }
        };
        let pills_me = rich.as_ref().is_some_and(|rich| {
            let own = AppState::global(cx)
                .read(cx)
                .own_user_id()
                .map(str::to_owned);
            rich.mentions()
                .iter()
                .any(|m| matches!(m, Mention::User(id) if Some(id) == own.as_ref()))
        });
        let for_me = is_for_me(
            &event,
            AppState::global(cx).read(cx).own_user_id(),
            pills_me,
        );
        let more: actions::MoreHandler = {
            let view = cx.weak_entity();
            let event = event.clone();
            Rc::new(move |position, _, cx| {
                view.update(cx, |this, cx| this.open_menu(position, event.clone(), cx))
                    .ok();
            })
        };

        let bar = shows_bar.then(|| {
            div()
                .id(ElementId::named_usize("thread-action-bar", ix))
                // The row under it is not the one under the pointer.
                .block_mouse_except_scroll()
                .on_hover(self.hover_listener(ix, Part::Bar, cx))
                .child(actions::action_bar(
                    ix,
                    available,
                    &[],
                    &handler,
                    Some(more),
                    &theme,
                ))
        });
        // In Messenger a line around the bubble says that it is for us.
        let tinted = for_me && place.is_none();
        let (inner, bar) = if let Some(place) = place {
            let introduces = place.shape.introduces;
            let id = |name: &'static str| ElementId::NamedInteger(name.into(), ix as u64);
            let parts = messenger::Parts {
                place,
                picture: introduces.then(|| {
                    messenger::picture(id("thread-sender-avatar"), &event.sender, columns, cx)
                }),
                name: introduces.then(|| {
                    sender::sender_name(id("thread-sender"), &event.sender, &self.senders, cx)
                }),
                quote,
                body: content,
                cards: None,
                stamp: stamp.filter(|_| !covers_the_edge(&event, cx)),
                mark,
                bar: bar.map(IntoElement::into_any_element),
                below: chips.into_iter().chain(failed).collect(),
                for_me: for_me && !self.direct,
                lift: None,
            };
            (messenger::message(parts, &theme), None)
        } else {
            let gutter = if group_start {
                div().w(width).flex_none().child(
                    actions::sender_link(
                        ElementId::NamedInteger("thread-sender-avatar".into(), ix as u64),
                        &event.sender,
                        cx,
                    )
                    .size(avatar_size)
                    .child(
                        Avatar::new(event.sender.name.clone())
                            .seed(event.sender.id.clone())
                            .place(crate::avatar_motion_model::AvatarPlace::Chat)
                            .image(event.sender.avatar_url.clone())
                            .size(avatar_size),
                    ),
                )
            } else {
                div().w(width).flex_none()
            };
            let header = group_start.then(|| {
                h_flex()
                    .gap_2()
                    .child(sender::sender_name(
                        ElementId::NamedInteger("thread-sender".into(), ix as u64),
                        &event.sender,
                        &self.senders,
                        cx,
                    ))
                    .child(div().text_xs().text_color(muted).child(time))
            });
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
                            .child(trust_mark::beside(content, mark))
                            .children(chips)
                            .children(failed),
                    ),
                );
            (inner.into_any_element(), bar)
        };

        let row = v_flex()
            .id(ElementId::NamedInteger("thread-event".into(), ix as u64))
            .relative()
            .w_full()
            .map(|row| match place {
                Some(_) => row.px(px(messenger_model::sides(true))),
                None if phone => row.px(px(crate::timeline_model::PHONE_EDGE)),
                None => row.px_3(),
            })
            .on_hover(self.hover_listener(ix, Part::Row, cx))
            // As large as the messages of the room.
            .text_size(fs(15.))
            .line_height(fs(crate::timeline_model::line_height(phone)))
            .pt(match (group_start, phone || place.is_some()) {
                (true, true) => px(crate::timeline_model::group_gap(14., self.spacing)),
                (true, false) => px(crate::timeline_model::group_gap(8., self.spacing)),
                (false, true) => px(2.),
                (false, false) => px(0.),
            })
            // Mentions of us and replies to us, tinted like in the timeline.
            .when(tinted, |row| {
                row.rounded(radius::ROW).bg(theme.primary.opacity(0.08))
            })
            .when(
                matches!(event.send_state, SendState::Sending | SendState::Waiting)
                    && place.is_none(),
                |row| row.opacity(0.6),
            )
            .when(available.any(), |row| {
                let context_event = event.clone();
                row.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, down: &MouseDownEvent, _, cx| {
                        this.open_menu(down.position, context_event.clone(), cx);
                    }),
                )
            })
            .child(inner)
            .children(bar.map(|bar| bar.absolute().top(px(-22.)).right(px(16.))));
        match event.event_id.clone().filter(|_| self.can_swipe(&event)) {
            Some(id) => {
                let pose = self.swipe.pose(&id, cx.reduce_motion());
                phone::swipeable(id, pose, &theme, row).into_any_element()
            }
            None => row.into_any_element(),
        }
    }
}

impl phone::Swipes for ThreadPanel {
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

    fn swiped_reply(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.reply_to(&id, window, cx);
    }
}

/// The panel as it is drawn: the header, the composer and what floats over
/// them, around the messages.
///
/// Not a cached view, unlike the messages in it: a cached view that redraws
/// takes the cached ones inside along, and typing in the thread or its blinking
/// cursor would redraw every message on screen again.
pub struct ThreadDrawer {
    /// Holds this view.
    panel: WeakEntity<ThreadPanel>,
}

/// The view that draws `panel` with its messages.
pub fn drawer(panel: &Entity<ThreadPanel>, cx: &App) -> Entity<ThreadDrawer> {
    panel.read(cx).drawer.clone()
}

impl Render for ThreadDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        self.panel
            .update(cx, |panel, cx| {
                panel.render_drawer(window, cx).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// The messages, see [`ThreadDrawer`] for the rest.
impl Render for ThreadPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        super::image_viewer::thumbnails::begin(cx.entity_id());
        self.rich.begin_frame();
        self.time_labels.sync(TimeContext::now());
        if self.swipe.frame(Instant::now(), cx.reduce_motion()) {
            window.request_animation_frame();
        }
        if std::mem::take(&mut self.revealed) {
            cx.on_next_frame(window, |this, window, cx| {
                this.after_reveal(window.is_window_active(), cx)
            });
        }
        let direct = (AppState::global(cx).read(cx))
            .mentioned_room(&self.room_id)
            .is_some_and(|room| room.is_direct);
        let screen = crate::views::phone::screen_width(window, cx);
        let width = f32::from(screen.unwrap_or(PANEL_WIDTH));
        let messenger = messenger_model::is_on(self.layout);
        if messenger && (direct, width) != (self.direct, self.width) {
            self.list.remeasure();
        }
        (self.direct, self.width) = (direct, width);
        if messenger {
            let own = AppState::global(cx).read(cx).own_user_id();
            self.read_up_to.refresh(&self.items, own);
        }
        let rows = list(
            self.list.clone(),
            cx.processor(|this, ix, _window, cx| this.render_row(ix, cx)),
        )
        .size_full();
        // Fills the cached view's bounds (see `ThreadPanel::render_drawer`).
        v_flex()
            .relative()
            .size_full()
            // Before the bounce, which keeps drags at the ends for itself.
            .child(phone::lets_go_of_keyboard("thread-keyboard", Way::Down))
            .child(bounce(
                "thread-ends",
                Scrolls::list(self.list.clone(), px(0.)),
                rows,
            ))
            // After the rows, to know which one the finger is on.
            .child(phone::hear_swipes(cx.weak_entity()))
    }
}

impl ThreadPanel {
    fn render_drawer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let failure = if !self.loaded && self.load_error.is_some() {
            Some(LoadFailure::Open)
        } else if self.pagination_failed && !self.reached_start && !self.paginating {
            Some(LoadFailure::History)
        } else {
            None
        };
        let busy = failure.is_none() && (self.paginating || !self.loaded);
        let failure = failure.map(|failure| {
            let view = cx.weak_entity();
            timeline::load_failure_notice(
                "thread-load-failed",
                model::load_failure_text(failure, true),
                self.load_error
                    .clone()
                    .filter(|_| failure == LoadFailure::Open),
                move |_, cx| {
                    view.update(cx, |this, cx| this.retry_load(cx)).ok();
                },
                None,
                cx,
            )
        });

        let menu = self.menu.clone().map(|(position, event)| {
            let mut available = Available::for_event(&event, self.permissions(), true);
            available.in_direct_chat(self.direct);
            available.selection = self.menu_selection.is_some();
            available.source = crate::settings::get(cx).developer_tools;
            crate::saved_store::fill_in(
                &mut available,
                &self.room_id,
                event.event_id.as_deref(),
                cx,
            );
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
            if crate::state::on_phone(cx) {
                self.time_labels.sync(TimeContext::now());
                let time = self.time_labels.clock_label(event.timestamp_ms).to_string();
                return phone_message_menu(
                    Lifted {
                        event: &event,
                        trust: event.trust,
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
                    trust: event
                        .event_id
                        .as_deref()
                        .and_then(|id| self.index.event_at(id))
                        .and_then(|ix| self.index.warning_at(&self.items, ix)),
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
        let board = self.board.as_ref().map(|board| {
            let view = cx.weak_entity();
            let close = move |_: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.board = None;
                    cx.notify();
                })
                .ok();
            };
            board.render(close, cx)
        });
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

        let mode_bar = match self.writing.mode() {
            // Begun only in a room's composer.
            ComposerMode::Send | ComposerMode::ReplyPrivately(_) => None,
            ComposerMode::Reply {
                sender,
                sender_id,
                snippet,
                ..
            } => Some(actions::ComposerChip::Reply {
                name: sender.clone(),
                color: sender::name_colour(sender_id, &self.senders, cx, &theme)
                    .unwrap_or(theme.foreground),
                text: snippet.clone(),
                in_thread: true,
            }),
            ComposerMode::Edit { .. } => Some(actions::ComposerChip::Edit),
        }
        .map(|chip| {
            let view = cx.weak_entity();
            actions::composer_bar(
                chip,
                false,
                move |window, cx| {
                    view.update(cx, |this, cx| this.cancel_mode(window, cx))
                        .ok();
                },
                &theme,
            )
        });

        // An edit would get the text of another message.
        let unsent = (!self.writing.is_editing())
            .then(|| {
                let view = cx.weak_entity();
                unsent_bar(
                    &self.place(cx),
                    move |message, window, cx| {
                        view.update(cx, |this, cx| {
                            this.put_back(message, window, cx);
                            this.composer.focus_handle(cx).focus(window, cx);
                        })
                        .ok();
                    },
                    cx,
                )
            })
            .flatten();
        let newer = self.newer_text(cx);
        let composer = self.render_composer(mode_bar, window, cx);
        let phone = crate::state::on_phone(cx);
        let completion = self.render_autocomplete(px(if phone { 10. } else { 12. }), cx);
        let attach_menu = self.render_attach_menu(cx);
        let view = cx.weak_entity();
        v_flex()
            .id("thread-panel")
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let files = this.attachments.clone();
                files.update(cx, |files, cx| files.stage_paths(paths.paths(), cx));
            }))
            .track_focus(&self.focus_handle)
            .relative()
            .w(crate::views::phone::screen_width(window, cx).unwrap_or(PANEL_WIDTH))
            .flex_none()
            .h_full()
            .when(!phone, |el| el.border_l_1().border_color(theme.border))
            .when(phone, |el| el.bg(theme.background))
            .child(drawer_header(
                diddy_i18n::t!("Thread"),
                move |_, _, cx| {
                    view.update(cx, |_, cx| cx.emit(ThreadPanelEvent::Close))
                        .ok();
                },
                &theme,
                self.at_edge,
            ))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    // Cached: typing and the blinking cursor redraw the panel,
                    // but not the messages.
                    .child(
                        cx.entity()
                            .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
                    )
                    .when(busy, |el| el.child(timeline::loading_spinner(&theme)))
                    .children(failure),
            )
            .children(self.error.clone().map(|error| {
                div()
                    .px_3()
                    .pt_2()
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.danger)
                    .child(error)
            }))
            .child(
                div()
                    .relative()
                    .map(|el| {
                        if phone {
                            let below = px(8.) + crate::views::phone::insets().bottom;
                            el.px(px(10.)).pt(px(6.)).pb(below)
                        } else {
                            el.p_3()
                        }
                    })
                    .children(unsent)
                    .children(newer.map(|newer| div().mb(px(8.)).child(newer)))
                    .children(completion)
                    .child(composer),
            )
            .children(menu)
            .children(picker)
            .children(board)
            .children(attach_menu)
            .children(viewer)
    }
}
