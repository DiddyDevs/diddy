use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use web_time::Instant;

use diddy_core::CoreEvent;
use diddy_core::slash_commands::parse_slash_command;
use gpui::prelude::*;
use gpui::{
    Bounds, Entity, ExternalPaths, Focusable, FontWeight, Pixels, SharedString, Task, Window, div,
    px,
};

use super::attachments::{Attachments, AttachmentsEvent};
use super::image_viewer::{self, ImageViewer, ViewerEvent, ViewerSource};
use super::media_message::OpenViewer;
use super::message_actions::MessageIntent;
use super::onboarding::OnboardingGuide;
use super::pdf_viewer::{PdfViewer, PdfViewerEvent};
use super::poll_dialog::PollDialog;
use super::profile_card::ProfileCard;
use super::room_menu::RoomMenu;
use super::text_viewer::{TextViewer, TextViewerEvent};
use super::timeline::{TimelineView, with_layers};
use super::voice_recorder::{VoiceEvent, VoiceRecorderButton, notice_after_input};
use super::{
    CallHeaderButton, CallView, CallViewEvent, SecurityCenter, Sidebar, SidebarEvent, SpaceRail,
};
use crate::components::{
    ContextMenu, IconButton, InputEvent, TextInput, focus, h_flex, sheet, v_flex,
};
use crate::emoji::{self, BoardTab, EmojiBoard, EmojiBoardEvent};
use crate::icons::Icon;
use crate::message_model::ComposerMode;
use crate::native::FieldKind;
use crate::phone_model;
use crate::plugins;
use crate::room_files_model::RoomFiles;
use crate::settings as prefs;
use crate::state::{AppState, Page, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::timeline_model::{TYPING_IDLE, TypingNotifier};
use crate::unsaved_edit_model::UnsavedEdits;
use crate::unsent_model::{self, Unsent, UnsentFile};

mod actions;
pub(super) mod autocomplete;
mod commands;
mod composer;
mod custom_emoji;
mod drafts;
mod drop_overlay;
mod formatting;
pub(super) mod header;
mod membership;
mod pages;
mod phone;
mod pin_menu;
mod seen_by;
use autocomplete::{Completes, Completion};
use seen_by::ReadersDialog;
pub(crate) use seen_by::{Readers, event_readers, latest_readers};
mod profiles;
mod report_source;
mod room_bars;
mod search;
mod send_later;
mod threads;

#[cfg(test)]
pub(crate) use formatting::key_bindings as composer_key_bindings;
pub(crate) use formatting::{
    ExitFormatting, FormatBold, FormatCode, FormatCodeBlock, FormatHeading1, FormatHeading2,
    FormatHeading3, FormatItalic, FormatOrderedList, FormatQuote, FormatSpoiler, FormatStrike,
    FormatUnderline, FormatUnorderedList,
};

/// Binds the composer's formatting hotkeys; call once at startup.
pub(crate) fn bind_composer_keys(cx: &mut gpui::App) {
    formatting::bind_keys(cx);
}

pub struct Workspace {
    state: Entity<AppState>,
    composer: Entity<TextInput>,
    sidebar: Entity<Sidebar>,
    rail: Entity<SpaceRail>,
    /// Where a press at the window's top began, see `titlebar::drag_by_top`.
    window_drag: Option<gpui::Point<gpui::Pixels>>,
    security: Entity<SecurityCenter>,
    /// The settings window covers the workspace and shows the security
    /// dialogs itself, so the workspace leaves them out meanwhile.
    settings_open: bool,
    timeline: Entity<TimelineView>,
    typing: TypingNotifier,
    /// Idle timer for stopping the typing notice; replacing it cancels the previous one.
    typing_idle_task: Option<Task<()>>,
    /// Open while the user picks an emoji or sticker for the composer.
    board: Option<Entity<EmojiBoard>>,
    /// Cached sticker packs for the room they were loaded for, so reopening
    /// the sticker board does not rescan SQLite across every space.
    sticker_packs_cache: Option<(String, Vec<diddy_core::StickerPack>)>,
    /// Reads the packs for the board; a newer read takes the place of an older
    /// one, which could have an older answer.
    sticker_packs_read: Option<Task<()>>,
    /// Where the composer card was drawn last: clicks on it leave the board
    /// open.
    composer_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// How high what floats over the top and the bottom of a phone's messages is, the latter
    /// without what it keeps clear of itself.
    floating: Rc<Cell<(Pixels, Pixels)>>,
    call_view: Entity<CallView>,
    call_button: Entity<CallHeaderButton>,
    /// Reply/edit mode, the thread panel and the delete dialog.
    message_ui: actions::MessageUi,
    /// The files waiting in threads that are closed, by room and first message.
    /// What was typed there is in `drafts`.
    thread_files: RoomFiles<UnsentFile>,
    /// Files waiting to be sent, shown above the composer.
    attachments: Entity<Attachments>,
    /// The composer's add menu (file or poll), open at this position.
    add_menu: Option<gpui::Point<gpui::Pixels>>,
    /// The "Create Poll" dialog.
    poll_dialog: Entity<PollDialog>,
    /// The full-size picture overlay, open while the user looks at one.
    viewer: Option<Entity<ImageViewer>>,
    /// Which of the full-screen viewers the last frame had.
    full_screen: [bool; 3],
    /// A plugin's slash command is running; Enter waits for it.
    command_running: bool,
    /// The text file overlay of "Open File".
    text_viewer: Option<Entity<TextViewer>>,
    /// A viewer or the search of a phone hides the screens.
    hidden: bool,
    pdf_viewer: Option<Entity<PdfViewer>>,
    /// The member panel, the room header menu and the room dialogs.
    membership: membership::MembershipUi,
    /// Notification and settings entries of the room menus, and their dialogs.
    room_menu: Entity<RoomMenu>,
    /// The latest send, voice or command error shown below the composer.
    notice: Option<SharedString>,
    /// The formatting toolbar above the composer is open.
    toolbar_open: bool,
    /// The toolbar's menu of the three heading levels is open.
    heading_menu_open: bool,
    /// Cached active-format flags for the formatting toolbar, keyed by
    /// `(composer content_version, selection)` so cursor blinks skip rescanning.
    toolbar_cache: RefCell<Option<(u64, Range<usize>, formatting::ToolbarState)>>,
    /// Last composer `(content_version, selection, cursor)` seen by
    /// `observe_in(&composer)` so 500 ms cursor blinks short-circuit immediately.
    last_composer_state: (u64, Range<usize>, usize),
    /// The composer's microphone button and the recording it runs.
    voice: Entity<VoiceRecorderButton>,
    /// The recording failure last put in `notice`, cleared by a new try.
    voice_failure: Option<SharedString>,
    /// The pages shown in place of the room.
    pages: pages::Pages,
    /// The `@`, `#`, `:` and `/` menu above the composer.
    completion: Completion,
    /// People and rooms inserted from the menu into the text being written.
    mentions: Vec<diddy_core::Mention>,
    /// Those of the text that was emptied out of the composer: they are back
    /// if it is.
    mentions_aside: Vec<diddy_core::Mention>,
    /// The profile card of the user whose name was clicked.
    profile_card: Option<Entity<ProfileCard>>,
    /// Text and replies left in each room's composer, kept across restarts.
    drafts: drafts::Drafts,
    /// Debounce timer for saving drafts; replacing it cancels the previous one.
    drafts_write_task: Option<Task<()>>,
    draft_writes: drafts::Writes,
    /// The messages being edited in rooms and threads, and not saved yet.
    edits: Entity<UnsavedEdits>,
    /// The "Seen by" dialog, if open, and whose readers it lists.
    readers: Option<ReadersDialog>,
    /// Takes the keys no field wants, to start writing or mark the room read.
    focus_handle: gpui::FocusHandle,
    /// Slash commands that act on rooms, and the bot commands of the `!` menu.
    slash: commands::SlashUi,
    /// The Send Later menu and dialog, and the bar of scheduled messages.
    send_later: send_later::SendLaterUi,
    /// What stands in place of the composer in a replaced or read-only room.
    room_bars: room_bars::RoomBars,
    /// The "Welcome to Diddy" guide of a new account.
    onboarding: Entity<OnboardingGuide>,
    /// The quick switcher (Ctrl/⌘+K), while open.
    quick_search: Option<Entity<super::quick_search::QuickSearch>>,
    /// The room header's topic viewer and "⋮" menu.
    header: header::HeaderUi,
    /// The selected room's pinned messages and their pop-out.
    pins: pin_menu::Pins,
    /// The room sliding over the lists of a phone.
    nav: phone_model::nav::Nav,
    /// The "You" tab of a phone.
    you: Entity<super::phone::YouView>,
    /// This device as the camera and microphone of the user's computer.
    phone_role: Entity<super::phone_role::PhoneRoleSheet>,
    /// [`AppState::moves`] as `nav` knows it.
    nav_moves: u64,
    /// How many screens lie over the lists of a phone, to notice when one comes or goes.
    nav_depth: usize,
    /// The lists of a phone are drawn, as nothing hides them.
    lists_shown: bool,
}

impl Completes for Workspace {
    fn completion(&self) -> &Completion {
        &self.completion
    }

    fn completion_mut(&mut self) -> &mut Completion {
        &mut self.completion
    }

    fn composer(&self) -> &Entity<TextInput> {
        &self.composer
    }

    fn room(&self, cx: &gpui::App) -> Option<String> {
        self.state.read(cx).selected_room.clone()
    }

    fn mentions(&self) -> &[diddy_core::Mention] {
        &self.mentions
    }

    fn mentions_mut(&mut self) -> &mut Vec<diddy_core::Mention> {
        &mut self.mentions
    }

    fn edits(&self) -> bool {
        self.is_editing()
    }

    fn runs_command(&self, _: &str) -> bool {
        true
    }
}

impl Workspace {
    /// Tells a plugin's page in the call what is on screen: it is a native webview where it is
    /// embedded, which draws above GPUI, so it is hidden whenever the call view is not the
    /// page or something is drawn over it. Overlays that are built from the shared dialog and
    /// menu components mark themselves (`plugin_page::cover`); the rest is checked here.
    fn sync_plugin_page(&self, cx: &mut Context<Self>) {
        crate::plugin_page::begin_frame();
        let state = self.state.read(cx);
        let calls = &state.calls;
        let call_page = !self.settings_open
            && (state.phone || state.page.is_none())
            && state
                .call_room()
                .is_some_and(|id| calls.shows_call_view(id));
        let overlay = self.viewer.is_some()
            || self.text_viewer.is_some()
            || self.pdf_viewer.is_some()
            || self.profile_card.is_some()
            || self.quick_search.is_some()
            || self.readers.is_some()
            || self.add_menu.is_some();
        if overlay || self.settings_open {
            crate::plugin_page::cover();
        }
        if !call_page {
            crate::plugin_page::hide_player(cx);
        }
    }

    /// The security centre, shared with the settings window.
    pub fn security(&self) -> Entity<SecurityCenter> {
        self.security.clone()
    }

    /// While the settings are open, they draw the security dialogs. Once they
    /// close, the room's messages show again (#427).
    pub fn set_settings_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.settings_open != open {
            self.settings_open = open;
            if open {
                self.timeline
                    .update(cx, |_, cx| crate::media_budget::leave_room(cx));
                self.call_view
                    .update(cx, |call, cx| call.release_frames(cx));
            } else {
                // Global or user sticker packs may have been edited in settings.
                self.sticker_packs_cache = None;
                self.timeline
                    .update(cx, |timeline, cx| timeline.uncovered(cx));
            }
            cx.notify();
        }
    }

    /// Releases frames held by views that are not visible while the window
    /// rests hidden.
    pub(crate) fn release_hidden_frames(&mut self, cx: &mut Context<Self>) {
        self.call_view
            .update(cx, |call, cx| call.release_frames(cx));
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&prefs::store(cx), |_, _, cx| cx.notify())
            .detach();
        // A key let go of while another window has focus never arrives.
        cx.observe_window_activation(window, |_, window, cx| {
            if !window.is_window_active() {
                crate::agent_voice::release_window(cx);
                crate::push_to_talk::window_deactivated(cx);
            }
        })
        .detach();
        cx.observe_in(&state, window, |this, _, window, cx| {
            this.stop_typing_outside_selected_room(cx);
            this.sync_message_room(window, cx);
            this.sync_member_panel(window, cx);
            this.sync_pins(cx);
            let selected = this.state.read(cx).selected_room.clone();
            this.voice
                .update(cx, |voice, cx| voice.room_changed(selected.as_deref(), cx));
            this.sync_pages(window, cx);
            if this.room_dialogs(cx).is_some() {
                // Room sticker packs may be edited while room settings are open.
                this.sticker_packs_cache = None;
            }
            this.sync_send_later(cx);
            this.sync_room_bars(cx);
            this.sync_placeholder(cx);
            cx.notify()
        })
        .detach();
        cx.subscribe(&state, |this, _, event: &diddy_core::CoreEvent, cx| {
            this.on_pins(event, cx)
        })
        .detach();
        // The header shows a direct chat's partner; the reply bar and the pins
        // show their senders.
        redraw_on(&state, cx, |this: &Self, change, cx| match change {
            StateChange::Profile(_) => true,
            StateChange::Presence(user_id) => {
                let room = this.state.read(cx).selected_room();
                room.is_some_and(|room| room.dm_user_id.as_ref() == Some(user_id))
            }
            // The badges of a phone's tabs.
            StateChange::RoomActivity | StateChange::AccountUnread => this.state.read(cx).phone,
            StateChange::RoomThreads { unread_changed } => *unread_changed,
            StateChange::RoomTyping | StateChange::Toasts | StateChange::CallActivity => false,
        });

        // The server's answer about packs comes after the board and the `:`
        // menu have those that were known.
        cx.subscribe_in(&state, window, |this, _, event: &CoreEvent, window, cx| {
            if let CoreEvent::MentionDataChanged(rooms) = event {
                this.invalidate_mentions(rooms.as_deref(), window, cx);
            }
            if matches!(event, CoreEvent::StickerPacksChanged) {
                this.load_board_packs(cx);
                this.reload_custom_emoji(window, cx);
            }
        })
        .detach();

        let composer = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Prose)
                .placeholder(diddy_i18n::t!("Send a message..."))
                .bare(true)
                .spell_check(true)
                .multiline(true)
                .text_size(15.)
                .accepts_attachments(true)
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
                        this.send(window, cx)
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
                // Escape discards a voice message being recorded.
                InputEvent::PressEscape if this.voice.read(cx).is_recording() => {
                    this.voice.update(cx, |voice, cx| voice.cancel(cx))
                }
                InputEvent::PressEscape if this.completion.menu.is_some() => {
                    this.close_autocomplete(cx)
                }
                InputEvent::PressEscape if this.board.is_some() => {
                    this.board = None;
                    cx.notify();
                }
                InputEvent::PressEscape if this.exit_formatting(window, cx) => {}
                InputEvent::Change => {
                    let input = this.composer.read(cx);
                    autocomplete::follow_text(
                        input.value(),
                        input.typed(),
                        &mut this.mentions,
                        &mut this.mentions_aside,
                    );
                    this.clear_voice_failure(cx);
                    this.on_composer_change(cx);
                    this.update_autocomplete(window, cx);
                }
                InputEvent::PressUp | InputEvent::PressEscape => {
                    this.on_composer_key(event, window, cx)
                }
                InputEvent::PasteAttachments(item) => this.paste_attachments(item, window, cx),
                _ => {}
            },
        )
        .detach();

        cx.observe_in(&composer, window, |this, _, window, cx| {
            let (version, selection, cursor) = {
                let input = this.composer.read(cx);
                (input.content_version(), input.selection(), input.cursor())
            };
            let text_changed = version != this.last_composer_state.0;
            let selection_changed =
                selection != this.last_composer_state.1 || cursor != this.last_composer_state.2;
            if !text_changed && !selection_changed {
                return;
            }
            this.last_composer_state = (version, selection, cursor);
            this.follow_cursor(window, cx);
            if text_changed {
                this.sync_draft(cx);
                this.sync_pills(cx);
            }
        })
        .detach();

        // Messages that could not be sent wait above the composer.
        let unsent = unsent_model::store(cx);
        cx.observe(&unsent, |_, _, cx| cx.notify()).detach();

        let security = cx.new(|cx| SecurityCenter::new(window, cx));
        cx.observe(&security, |_, _, cx| cx.notify()).detach();
        let drafts = drafts::Drafts::load(&state.read(cx).core().drafts_file());
        let edits = cx.new(|_| drafts.edits().clone());
        cx.observe(&edits, |this, _, cx| this.edits_changed(cx))
            .detach();
        let timeline = cx.new(|cx| TimelineView::new(edits.clone(), window, cx));
        let membership = membership::MembershipUi::new(cx);
        let room_menu = cx.new(RoomMenu::new);
        let sidebar =
            cx.new(|cx| Sidebar::new(membership.dialogs.clone(), room_menu.clone(), window, cx));
        cx.subscribe_in(
            &sidebar,
            window,
            |this, _, event: &SidebarEvent, window, cx| match event {
                SidebarEvent::OpenProfile(user) => this.open_profile_card(user.clone(), window, cx),
            },
        )
        .detach();

        let rail = cx.new(|cx| SpaceRail::new(sidebar.clone(), cx));
        let call_view = cx.new(CallView::new);
        cx.subscribe_in(
            &call_view,
            window,
            |this, _, event: &CallViewEvent, window, cx| match event {
                CallViewEvent::OpenProfile(user) => {
                    this.open_profile_card(user.clone(), window, cx)
                }
            },
        )
        .detach();
        let call_button = cx.new(CallHeaderButton::new);
        cx.subscribe_in(
            &timeline,
            window,
            |this, _, intent: &MessageIntent, window, cx| this.on_intent(intent, window, cx),
        )
        .detach();

        let voice = cx.new(VoiceRecorderButton::new);
        cx.subscribe_in(&voice, window, |this, _, event: &VoiceEvent, window, cx| {
            this.on_voice_event(event, window, cx)
        })
        .detach();

        let attachments = cx.new(Attachments::new);
        cx.subscribe_in(
            &attachments,
            window,
            |this, attachments, event: &AttachmentsEvent, window, cx| {
                match event {
                    // The composer holds the new text of a message, which is
                    // not a caption: only the files go out.
                    AttachmentsEvent::SendRequested if this.is_editing() => {
                        if let Some(room_id) = this.state.read(cx).selected_room.clone() {
                            attachments.update(cx, |attachments, cx| {
                                attachments.send(room_id, None, Unsent::default(), window, cx)
                            });
                        }
                    }
                    AttachmentsEvent::SendRequested => this.send(window, cx),
                    AttachmentsEvent::Sent => this
                        .timeline
                        .update(cx, |timeline, cx| timeline.jump_to_latest(cx)),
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
                cx.notify();
            },
        )
        .detach();
        cx.subscribe_in(
            &timeline,
            window,
            |this, timeline, OpenViewer(media): &OpenViewer, window, cx| {
                let source = ViewerSource::room(timeline.clone(), cx);
                this.open_viewer(media.clone(), source, window, cx)
            },
        )
        .detach();

        let data_dir = state.read(cx).core().data_dir();
        emoji::prepare_recents(data_dir.join("emoji-recents.json"), cx);
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let send_later = send_later::SendLaterUi::new(state.clone(), cx);
        let mut this = Self {
            state,
            composer,
            sidebar,
            rail,
            security: security.clone(),
            settings_open: false,
            window_drag: None,
            timeline,
            typing: TypingNotifier::default(),
            typing_idle_task: None,
            board: None,
            sticker_packs_cache: None,
            sticker_packs_read: None,
            composer_bounds: Rc::default(),
            floating: Rc::default(),
            call_view,
            call_button,
            message_ui: Default::default(),
            thread_files: Default::default(),
            attachments,
            add_menu: None,
            poll_dialog: cx.new(PollDialog::new),
            viewer: None,
            full_screen: [false; 3],
            command_running: false,
            text_viewer: None,
            hidden: false,
            pdf_viewer: None,
            membership,
            room_menu,
            notice: None,
            toolbar_open: false,
            heading_menu_open: false,
            toolbar_cache: RefCell::new(None),
            last_composer_state: (0, 0..0, 0),
            voice,
            voice_failure: None,
            pages: Default::default(),
            completion: Default::default(),
            mentions: Vec::new(),
            mentions_aside: Vec::new(),
            profile_card: None,
            drafts,
            drafts_write_task: None,
            draft_writes: Default::default(),
            edits,
            readers: None,
            focus_handle,
            slash: commands::SlashUi::default(),
            send_later,
            room_bars: Default::default(),
            onboarding: cx.new(|cx| OnboardingGuide::new(security.clone(), window, cx)),
            quick_search: None,
            header: header::HeaderUi::default(),
            pins: pin_menu::Pins::default(),
            nav: Default::default(),
            you: cx.new(super::phone::YouView::new),
            phone_role: cx.new(super::phone_role::PhoneRoleSheet::new),
            nav_moves: 0,
            nav_depth: 0,
            lists_shown: false,
        };
        // A room may be selected already.
        this.sync_message_room(window, cx);
        this.sync_member_panel(window, cx);
        this.sync_pins(cx);
        this.sync_pages(window, cx);
        this.init_send_later(window, cx);
        this.sync_room_bars(cx);
        this.init_room_bars(cx);
        this.sync_placeholder(cx);
        this
    }

    fn on_composer_change(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        let has_text = !self.composer.read(cx).value().trim().is_empty();
        for (room_id, typing) in self.typing.input(&room_id, has_text, Instant::now()) {
            self.send_typing(room_id, typing, cx);
        }
        self.typing_idle_task = None;
        if !has_text {
            return;
        }
        self.typing_idle_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_IDLE).await;
            this.update(cx, |this, cx| {
                this.typing_idle_task = None;
                this.stop_typing(cx);
            })
            .ok();
        }));
    }

    /// Opens the emoji board on `tab`, switches to that tab, or closes the
    /// board if it already shows it. An emoji goes into the text, a click on a
    /// sticker sends it; failures show under the composer.
    fn toggle_board(&mut self, tab: BoardTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(board) = self.board.clone() {
            if board.read(cx).tab() == tab {
                self.board = None;
            } else {
                board.update(cx, |board, cx| board.show(tab, window, cx));
            }
            cx.notify();
            return;
        }
        if self.state.read(cx).selected_room.is_none() {
            return;
        }
        let recents = self
            .state
            .read(cx)
            .core()
            .data_dir()
            .join("emoji-recents.json");
        let board = cx.new(|cx| EmojiBoard::new(tab, recents, window, cx));
        cx.subscribe_in(
            &board,
            window,
            |this, _, event: &EmojiBoardEvent, window, cx| {
                let more = match event {
                    EmojiBoardEvent::TabChanged(_) => return,
                    EmojiBoardEvent::Emoji { emoji, more } => {
                        let text = emoji.write(&mut this.mentions);
                        this.composer
                            .update(cx, |input, cx| input.insert(&text, window, cx));
                        *more
                    }
                    EmojiBoardEvent::Sticker { sticker, more } => {
                        if let Some(room_id) = this.state.read(cx).selected_room.clone() {
                            let reply_to = this.take_reply_target();
                            let request = this.state.read(cx).core().send_sticker(
                                room_id,
                                None,
                                sticker.clone(),
                                reply_to,
                            );
                            this.show_notice_on_error(request, cx);
                            this.timeline
                                .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
                        }
                        *more
                    }
                    EmojiBoardEvent::Dismissed => false,
                };
                // With Shift the board stays, and keeps the keyboard.
                if !more {
                    this.board = None;
                    focus::offer(&this.composer.focus_handle(cx), window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.board = Some(board);
        self.load_board_packs(cx);
        cx.notify();
    }

    /// Gives the open board its packs, for custom emoji and stickers. The
    /// packs of the last time show at once; they are read again all the same,
    /// as others may have changed them.
    fn load_board_packs(&mut self, cx: &mut Context<Self>) {
        let Some(board) = self.board.clone() else {
            return;
        };
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        let shown = self
            .sticker_packs_cache
            .as_ref()
            .filter(|(cached_room, _)| *cached_room == room_id)
            .map(|(_, packs)| packs.clone());
        if let Some(packs) = shown.clone() {
            board.update(cx, |board, cx| board.set_packs(packs, cx));
        }
        let request = self
            .state
            .read(cx)
            .core()
            .sticker_packs(Some(room_id.clone()));
        let weak = board.downgrade();
        self.sticker_packs_read = Some(cx.spawn(async move |this, cx| match request.await {
            Ok(packs) if shown.as_ref() == Some(&packs) => {}
            Ok(packs) => {
                let cached = packs.clone();
                let _ = this.update(cx, |this, _| {
                    this.sticker_packs_cache = Some((room_id, cached));
                });
                weak.update(cx, |board, cx| board.set_packs(packs, cx)).ok();
            }
            Err(err) => {
                if shown.is_none() {
                    weak.update(cx, |board, cx| board.set_packs(Vec::new(), cx))
                        .ok();
                }
                this.update(cx, |this, cx| {
                    this.notice = Some(format!("{err:#}").into());
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    fn stop_typing(&mut self, cx: &mut Context<Self>) {
        if let Some((room_id, typing)) = self.typing.stop() {
            self.send_typing(room_id, typing, cx);
        }
    }

    fn stop_typing_outside_selected_room(&mut self, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_room.clone();
        if self.typing.room().is_some() && self.typing.room() != selected.as_deref() {
            self.stop_typing(cx);
        }
    }

    fn send_typing(&self, room_id: String, typing: bool, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().set_typing(room_id, typing);
        crate::spawn_request(cx, async move {
            if let Err(err) = request.await {
                tracing::warn!("sending the typing notice failed: {err:#}");
            }
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_running {
            return;
        }
        if self.attach_if_too_long(window, cx)
            || self.send_attachments(window, cx)
            || self.run_slash_command(window, cx)
            || self.send_in_mode(window, cx)
        {
            return;
        }
        let body = emoji::replace_shortcodes(
            self.composer.read(cx).value().trim(),
            &self.mentions,
            emoji::tone(cx),
        );
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        if body.is_empty() {
            return;
        }
        if let Some(command) = plugins::run_command(&body, &room_id, cx) {
            self.await_command(command, room_id, window, cx);
            return;
        }
        let markdown = crate::settings::get(cx).markdown_formatting;
        let written = self.written(cx);
        let message = autocomplete::outgoing(body, written.mentions.clone(), markdown);
        let request = self
            .state
            .read(cx)
            .core()
            .send_message(room_id.clone(), message);
        self.send_written(&room_id, written, request, window, cx);
    }

    /// A text too long for a message is attached as a file instead: no server
    /// takes it. Returns whether that is what this Enter did, or why it could
    /// not be done stands above the composer.
    fn attach_if_too_long(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_editing() {
            return false;
        }
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return false;
        };
        let typed = self.composer.read(cx).value().to_owned();
        let text = typed.trim();
        let caption = self.attachments.read(cx).has_staged();
        // Under files nothing is run as a command.
        if !caption && (parse_slash_command(text).is_some() || plugins::has_command(text, cx)) {
            return false;
        }
        let quote = match self.composer_mode() {
            ComposerMode::ReplyPrivately(quote) => Some(quote.clone()),
            _ => None,
        };
        let room = self.state.read(cx).mentioned_room(&room_id);
        let encrypted = room.is_some_and(|room| room.is_encrypted);
        if !autocomplete::needs_a_file(
            emoji::replace_shortcodes(text, &self.mentions, emoji::tone(cx)),
            self.mentions.clone(),
            crate::settings::markdown(cx),
            quote,
            encrypted,
            caption,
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

    /// Clears the composer once a plugin's slash command succeeded; keeps
    /// what was typed and says why if it did not.
    fn await_command(
        &mut self,
        command: Task<Result<(), String>>,
        room_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A command is no answer: the reply goes on.
        let typed = drafts::Draft {
            reply: None,
            ..self.composer_draft(cx)
        };
        self.command_running = true;
        self.notice = None;
        self.stop_typing(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = command.await;
            this.update_in(cx, |this, window, cx| {
                this.command_running = false;
                match result {
                    Ok(()) => {
                        if this.forget_sent(&room_id, &typed, window, cx) {
                            this.timeline
                                .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
                        }
                    }
                    Err(message) => this.set_notice(message, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows an error under the composer if the request fails.
    fn show_notice_on_error<T: Send + 'static>(
        &mut self,
        request: diddy_core::CoreFuture<T>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                this.update(cx, |this, cx| {
                    this.notice = Some(format!("{err:#}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The room's messages: the timeline and what is typed under it (the
    /// composer holds the reply bar and the staged files).
    fn render_messages(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let composer = match self.render_room_bar(cx) {
            Some(bar) => bar,
            None => self.render_composer(None, window, cx).into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(with_layers(&self.timeline, cx).child(self.timeline.read(cx).typing_pill()))
            .child(composer)
    }

    fn render_room(
        &self,
        layout: header::RoomLayout,
        at_edge: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(room) = self.state.read(cx).selected_room().cloned() else {
            return super::welcome::cached(self.sidebar.read(cx).home());
        };

        let (call_view, chat) = {
            let calls = &self.state.read(cx).calls;
            let shown = calls.shows_call_view(&room.id);
            (shown, shown && calls.chat_open)
        };
        let wide = header::members_fit(window.viewport_size().width.into());
        let header = self
            .render_header(&room, wide, layout.compact_search, at_edge, cx)
            .into_any_element();
        // A call with the chat closed shows no messages, and video redraws it every frame.
        let mut messages = (!call_view || chat).then(|| self.render_messages(window, cx));
        let column = if call_view {
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(header)
                .child(self.call_view.clone())
                .into_any_element()
        } else {
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(header)
                .children(messages.take())
                .into_any_element()
        };
        let chat_column = chat.then(|| {
            v_flex()
                .w(px(header::CALL_CHAT_WIDTH))
                .when(layout.overlay_chat, |el| {
                    el.absolute()
                        .right_0()
                        .top_0()
                        .max_w_full()
                        .rounded_r(radius::CARD_INNER)
                        .bg(theme.solid(theme.card))
                        .occlude()
                })
                .flex_none()
                .h_full()
                .border_l_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .min_h(px(54.))
                        .flex_none()
                        .pl(px(16.))
                        .pr(px(8.))
                        .gap(px(8.))
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_size(fs(font_size::HEADLINE - 2.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(diddy_i18n::t!("Chat")),
                        )
                        .child(
                            IconButton::new(
                                "call-chat-close",
                                Icon::Cross,
                                diddy_i18n::t!("Close"),
                            )
                            .on_click({
                                let state = self.state.clone();
                                move |_, _, cx| {
                                    state.update(cx, |state, cx| {
                                        state.calls.chat_open = false;
                                        cx.notify();
                                    });
                                }
                            }),
                        ),
                )
                .children(messages.take())
        });
        let drop_overlay = drop_overlay::drop_overlay(room.title(), &theme);
        h_flex()
            .flex_1()
            // Without this the row grows to the widest line in it (a long
            // error message, say) and pushes the header and panels off screen.
            .min_w_0()
            .h_full()
            .items_stretch()
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                // Where dropped files wait to be sent has to be on screen.
                if call_view {
                    this.state.update(cx, |state, cx| {
                        state.calls.chat_open = true;
                        cx.notify();
                    });
                }
                this.attachments.update(cx, |attachments, cx| {
                    attachments.stage_paths(paths.paths(), cx)
                });
            }))
            .relative()
            .child(column)
            .children(chat_column)
            .child(drop_overlay)
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let black = self.viewer.is_some() || self.pdf_viewer.is_some();
        // Seen here, wherever one was opened or closed, and before a frame without it takes input.
        let full_screen = [
            self.viewer.is_some(),
            self.text_viewer.is_some(),
            self.pdf_viewer.is_some(),
        ];
        if std::mem::replace(&mut self.full_screen, full_screen) != full_screen {
            super::phone::layers_changed();
            crate::components::cover_tooltips(window);
        }
        cx.defer(move |cx| crate::set_on_black(black, cx));
        self.sync_plugin_page(cx);
        if self.state.read(cx).calls.active_room().is_none() {
            self.call_view
                .update(cx, |view, _| view.leave_stage(window));
        }
        let expired = self
            .state
            .read(cx)
            .session_expired
            .then(|| super::sync_banner::expired(cx));
        let state = self.state.read(cx);
        let sync = super::sync_banner::render(&state.sync, state.session_expired, cx);
        // A phone says it over its tabs and under the name of the room.
        let notices = (!state.phone).then(|| sync.into_iter().chain(expired));
        let update_card = super::update_banner::render(&self.state, cx);
        // A phone has no title bar of ours, but a narrow window on a Mac is laid out like one:
        // it has no rail to hold the traffic lights and keeps a row for them.
        let phone = self.state.read(cx).phone;
        let titlebar = phone
            .then(|| {
                let title = prefs::get(cx)
                    .dynamic_page_title
                    .then(|| crate::desktop::current_window_title(cx));
                super::titlebar::row(title, cx)
            })
            .flatten();
        let in_rail = super::titlebar::OVERLAY && !phone;
        let notices: Vec<_> = notices.into_iter().flatten().collect();
        #[cfg(target_family = "wasm")]
        let notices = {
            let mut notices = notices;
            if !phone {
                let state = self.state.read(cx);
                notices.extend(super::browser_hint::bar(state, window, cx));
            }
            notices
        };
        // Beside the rail a notice is not under the traffic lights.
        let (notices, beside_rail) = if in_rail {
            (Vec::new(), notices)
        } else {
            (notices, Vec::new())
        };
        let body = if phone {
            let body = self.phone_body(window, cx);
            let hidden = full_screen.contains(&true) || self.quick_search.is_some();
            sheet::behind_screen(body, hidden, &mut self.hidden, cx)
        } else {
            self.columns(beside_rail, window, cx).into_any_element()
        };
        v_flex()
            .map(|root| {
                if in_rail {
                    super::titlebar::drag_by_top(root, |this: &mut Self| &mut this.window_drag, cx)
                } else {
                    root
                }
            })
            .size_full()
            .relative()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_workspace_key_down))
            // Push to talk hears its key wherever the focus is, and lets it
            // through.
            .capture_key_down(|event, window, cx| {
                let typing = window
                    .context_stack()
                    .iter()
                    .any(|context| context.contains("TextInput"));
                crate::agent_voice::key_down(event, typing, cx);
                crate::push_to_talk::key_down(event, typing, cx);
            })
            .capture_key_up(|event, _, cx| {
                crate::agent_voice::key_up(event, cx);
                crate::push_to_talk::key_up(event, cx)
            })
            .on_modifiers_changed(|event, _, cx| {
                crate::agent_voice::modifiers_changed(event, cx);
                crate::push_to_talk::modifiers_changed(event, cx)
            })
            .children(titlebar)
            .children(notices)
            .child(body)
            .children(update_card)
            // Dialogs fill the whole workspace, so they come last.
            .children(self.render_room_menu(cx))
            .children(self.render_send_menu(cx))
            .children(self.room_dialogs(cx))
            .children(self.render_add_menu(cx))
            .child(self.poll_dialog.clone())
            .child(self.room_menu.clone())
            .when(!self.settings_open, |el| el.child(self.security.clone()))
            .children(self.render_delete_dialog(cx))
            .children(self.render_readers_dialog(cx))
            .children(self.render_command_dialog(cx))
            .children(self.render_report_dialog(cx))
            .children(self.render_source_dialog(cx))
            .children(self.send_later.dialog.clone())
            .children(self.render_topic_viewer(cx))
            .children(self.render_pin_menu(window, cx))
            .children(self.profile_card.clone())
            .children(self.viewer.clone())
            .children(self.text_viewer.clone())
            .children(self.pdf_viewer.clone())
            .children(super::call::share_picker(cx))
            .children(self.quick_search.clone())
            // Over everything of the room: the question of the computer, and working for it.
            .child(self.phone_role.clone())
            .when(!self.settings_open, |el| el.child(self.onboarding.clone()))
            // Painted last: installs the single window-level text selection
            // listeners and hides a plugin page's webview when no page area
            // was painted.
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    |_, _, window, cx| {
                        crate::rich_text::paint_selection_listeners(window);
                        crate::plugin_page::end_frame(cx);
                    },
                )
                .absolute()
                .size_0(),
            )
    }
}

/// The columns of a window that is wide enough for them.
impl Workspace {
    /// `notices` stand over the card, beside the rail.
    fn columns(
        &mut self,
        notices: Vec<gpui::Div>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = cx.theme().clone();
        let page = self.page_view(cx);
        let width: f32 = window.viewport_size().width.into();
        let members_fit = header::members_fit(width);
        let thread = self
            .thread_panel()
            .map(|panel| super::thread_panel::drawer(&panel, cx).into_any_element())
            .or_else(|| {
                self.thread_list().map(|list| {
                    super::thread_list::cached(&list, super::thread_list::PANEL_WIDTH)
                        .into_any_element()
                })
            });
        let state = self.state.read(cx);
        let chat = state.calls.chat_open
            && state
                .selected_room
                .as_deref()
                .is_some_and(|id| state.calls.shows_call_view(id));
        let beside_list = width - super::sidebar::extra_width(&self.sidebar, window, cx);
        let scale = f32::from(window.rem_size()) / 16.;
        let layout = header::room_layout(
            beside_list,
            scale,
            state.show_members,
            thread.is_some(),
            chat,
        );
        // A lobby has the members drawer beside it, like a room.
        let on_lobby = matches!(self.state.read(cx).page, Some(Page::Lobby(_)));
        let members = if page.is_some() {
            on_lobby
        } else {
            members_fit
        }
        .then(|| self.member_panel(super::member_panel::PANEL_WIDTH))
        .flatten();
        // The card's children are clipped to a rectangle, so the one at its
        // right edge rounds its own corners (see `header::right_edge`).
        let thread_shown = page.is_none() && thread.is_some();
        let edge = header::right_edge(
            members.is_some(),
            thread_shown,
            thread_shown && layout.overlay_thread,
        );
        let thread_at_edge = edge == header::RightEdge::Thread;
        let room_at_edge = edge == header::RightEdge::Content && page.is_none();
        if let Some(panel) = self.thread_panel() {
            panel.update(cx, |panel, _| panel.set_at_edge(thread_at_edge));
        }
        if let Some(list) = self.thread_list() {
            list.update(cx, |list, cx| list.set_at_edge(thread_at_edge, cx));
        }
        let card = h_flex()
            .flex_1()
            .min_w_0()
            .items_stretch()
            .overflow_hidden()
            .bg(theme.card)
            .mt(px(8.))
            .mb(px(8.))
            .mr(px(8.))
            .rounded(radius::CARD)
            .border_1()
            .border_color(theme.border)
            // A shadow is also painted under its card, where it would darken the desktop.
            .when(!theme.sees_through(), |card| card.shadow(theme.shadow_2()))
            .relative()
            .child(super::sidebar::cached(&self.sidebar))
            .map(|row| match page {
                Some(page) => row.child(page).children(members),
                None => row
                    .child(self.render_room(layout, room_at_edge, window, cx))
                    .children(thread.map(|panel| {
                        if layout.overlay_thread {
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .h_full()
                                .rounded_r(radius::CARD_INNER)
                                .bg(theme.solid(theme.card))
                                .occlude()
                                .child(panel)
                                .into_any_element()
                        } else {
                            panel
                        }
                    }))
                    .children(members),
            });
        h_flex()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .child(super::sidebar::cached_rail(&self.rail))
            .map(|body| {
                if notices.is_empty() {
                    body.child(card)
                } else {
                    body.child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .children(notices)
                            .child(card.min_h_0()),
                    )
                }
            })
    }
}

/// Sending and receiving media: attachments and the picture viewer.
impl Workspace {
    fn render_add_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.add_menu?;
        let room_id = self.state.read(cx).selected_room.clone()?;
        let close = |view: gpui::WeakEntity<Self>, cx: &mut gpui::App| {
            view.update(cx, |this, cx| {
                this.add_menu = None;
                cx.notify();
            })
            .ok();
        };
        let view = cx.weak_entity();
        let menu = ContextMenu::new(position, {
            let view = view.clone();
            move |_, cx| close(view.clone(), cx)
        })
        .above();
        let attachments = self.attachments.clone();
        let polls = self.poll_dialog.clone();
        let file_view = view.clone();
        // The narrow composer has no button for it.
        let menu = if self.state.read(cx).phone {
            let board = |tab: BoardTab| {
                let view = view.clone();
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    view.update(cx, |this, cx| {
                        this.add_menu = None;
                        this.toggle_board(tab, window, cx);
                    })
                    .ok();
                }
            };
            let menu = menu
                .item_with_icon(diddy_i18n::t!("Emoji"), Icon::Smile, board(BoardTab::Emoji))
                .item_with_icon(
                    diddy_i18n::t!("Stickers"),
                    Icon::Sticker,
                    board(BoardTab::Sticker),
                );
            let view = view.clone();
            menu.item_with_icon(
                diddy_i18n::t!("Formatting"),
                Icon::Alphabet,
                move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.add_menu = None;
                        this.toolbar_open = !this.toolbar_open;
                        cx.notify();
                    })
                    .ok();
                },
            )
        } else {
            menu
        };
        let photos = self.attachments.clone();
        let photo_view = view.clone();
        let menu = if cx.has_global::<crate::PhotoLibrary>() {
            menu.item_with_icon(
                diddy_i18n::t!("Photos & Videos"),
                Icon::Photo,
                move |_, _, cx| {
                    close(photo_view.clone(), cx);
                    photos.update(cx, |attachments, cx| attachments.pick_photos(cx));
                },
            )
        } else {
            menu
        };
        Some(
            menu.item_with_icon(
                diddy_i18n::t!("Attach file"),
                Icon::File,
                move |_, _, cx| {
                    close(file_view.clone(), cx);
                    attachments.update(cx, |attachments, cx| attachments.pick_files(cx));
                },
            )
            .item_with_icon(
                diddy_i18n::t!("Poll"),
                Icon::UnorderList,
                move |_, window, cx| {
                    close(view.clone(), cx);
                    polls.update(cx, |dialog, cx| dialog.open(room_id.clone(), window, cx));
                },
            ),
        )
    }

    /// Sends the staged files with the composer text as caption, as a reply
    /// if one is being written. Returns whether it did, in which case the text
    /// is not sent as a separate message. While a message is being edited,
    /// Enter saves the edit and the files wait for the next one.
    fn send_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_editing() || !self.attachments.read(cx).has_staged() {
            return false;
        }
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return false;
        };
        let mut written = self.written(cx);
        let text =
            emoji::replace_shortcodes(written.text.trim(), &written.mentions, emoji::tone(cx));
        let caption = (!text.is_empty()).then_some(text);
        // A file cannot carry the quote of a private reply: it stays for the
        // next text.
        if matches!(written.mode, ComposerMode::ReplyPrivately(_)) {
            written.mode = ComposerMode::Send;
        } else {
            self.message_ui.mode = ComposerMode::Send;
        }
        self.notice = None;
        self.clear_mentions();
        self.attachments.update(cx, |attachments, cx| {
            attachments.send(room_id, caption, written, window, cx)
        });
        self.composer
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.stop_typing(cx);
        cx.notify();
        true
    }

    /// Paste found pictures or files: stage them, or insert the text if it
    /// turns out there is nothing to attach.
    fn paste_attachments(
        &mut self,
        item: &crate::components::ClipboardPaste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = self
            .attachments
            .update(cx, |attachments, cx| attachments.stage_clipboard(item, cx))
        {
            self.composer
                .update(cx, |input, cx| input.insert(text, window, cx));
        }
    }

    /// Sends a finished voice recording, as a reply if one is being written
    /// in its room, or shows why recording failed.
    fn on_voice_event(&mut self, event: &VoiceEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            VoiceEvent::Recorded { room_id, clip } => {
                let current = self.state.read(cx).selected_room.as_deref() == Some(room_id);
                let mode = match &self.message_ui.mode {
                    ComposerMode::Reply { .. } if current => {
                        std::mem::take(&mut self.message_ui.mode)
                    }
                    _ => ComposerMode::Send,
                };
                self.send_voice(room_id, clip.clone(), mode, window, cx);
            }
            // A notice about the recording is stale with it.
            VoiceEvent::Started | VoiceEvent::Discarded => self.clear_voice_failure(cx),
            VoiceEvent::Failed(message) => {
                let message = SharedString::from(message.clone());
                self.notice = Some(message.clone());
                self.voice_failure = Some(message);
            }
        }
        cx.notify();
    }

    /// The user records or types again, so a recording failure is stale.
    fn clear_voice_failure(&mut self, cx: &mut Context<Self>) {
        let Some(failure) = self.voice_failure.take() else {
            return;
        };
        self.notice = notice_after_input(self.notice.take(), Some(&failure));
        cx.notify();
    }

    fn open_viewer(
        &mut self,
        media: diddy_core::MediaContent,
        source: ViewerSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file_viewer = (media.kind == diddy_core::MediaKind::File)
            .then(|| crate::media_model::file_viewer(media.mimetype.as_deref(), &media.filename))
            .flatten();
        if file_viewer == Some(crate::media_model::FileViewer::Text) {
            let credit = image_viewer::credit_of(&source.entries(cx), &media);
            let viewer = cx.new(|cx| TextViewer::new(media, window, cx).credited(credit));
            cx.subscribe_in(
                &viewer,
                window,
                |this, _, TextViewerEvent::Closed, window, cx| {
                    this.text_viewer = None;
                    focus::offer(&this.composer.focus_handle(cx), window, cx);
                    cx.notify();
                },
            )
            .detach();
            self.text_viewer = Some(viewer);
            cx.notify();
            return;
        }
        if file_viewer == Some(crate::media_model::FileViewer::Pdf) {
            let credit = image_viewer::credit_of(&source.entries(cx), &media);
            let viewer = cx.new(|cx| PdfViewer::new(media, window, cx).credited(credit));
            cx.subscribe_in(
                &viewer,
                window,
                |this, _, PdfViewerEvent::Closed, window, cx| {
                    this.pdf_viewer = None;
                    focus::offer(&this.composer.focus_handle(cx), window, cx);
                    cx.notify();
                },
            )
            .detach();
            self.pdf_viewer = Some(viewer);
            cx.notify();
            return;
        }
        let viewer = cx.new(|cx| ImageViewer::new(media, window, cx).among(source, cx));
        cx.subscribe_in(
            &viewer,
            window,
            |this, _, ViewerEvent::Closed, window, cx| {
                this.viewer = None;
                focus::offer(&this.composer.focus_handle(cx), window, cx);
                cx.notify();
            },
        )
        .detach();
        self.viewer = Some(viewer);
        cx.notify();
    }
}
