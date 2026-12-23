use std::cell::RefCell;
use std::ops::Range;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    Entity, ExternalPaths, Focusable, FontWeight, SharedString, StyleRefinement, Task, Window, div,
    px,
};

use super::attachments::{Attachments, AttachmentsEvent};
use super::image_viewer::{ImageViewer, ViewerEvent};
use super::media_message::OpenViewer;
use super::message_actions::MessageIntent;
use super::onboarding::OnboardingGuide;
use super::pdf_viewer::{PdfViewer, PdfViewerEvent};
use super::poll_dialog::PollDialog;
use super::profile_card::ProfileCard;
use super::room_menu::RoomMenu;
use super::text_viewer::{TextViewer, TextViewerEvent};
use super::timeline::TimelineView;
use super::voice_recorder::{VoiceEvent, VoiceRecorderButton, notice_after_input};
use super::{
    CallHeaderButton, CallView, CallViewEvent, SecurityCenter, Sidebar, SidebarEvent, SpaceRail,
};
use crate::components::{
    ContextMenu, InputEvent, TextInput, Tooltip, h_flex, icon, icon_20, v_flex,
};
use crate::emoji::{self, BoardTab, EmojiBoard, EmojiBoardEvent};
use crate::icons::Icon;
use crate::plugins;
use crate::settings as prefs;
use crate::state::{AppState, Page, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::timeline_model::{COMPOSER_COLUMN_WIDTH, TYPING_IDLE, TypingNotifier};

mod actions;
mod autocomplete;
mod commands;
mod custom_emoji;
mod drafts;
mod drop_overlay;
mod formatting;
mod header;
mod membership;
mod pages;
mod pin_menu;
mod seen_by;
use seen_by::ReadersDialog;
pub(crate) use seen_by::{Readers, event_readers, latest_readers};
mod profiles;
mod report_source;
mod room_bars;
mod search;
mod send_later;
mod threads;

/// Binds the composer's formatting hotkeys; call once at startup.
pub(crate) fn bind_composer_keys(cx: &mut gpui::App) {
    formatting::bind_keys(cx);
}

pub struct Workspace {
    state: Entity<AppState>,
    composer: Entity<TextInput>,
    sidebar: Entity<Sidebar>,
    rail: Entity<SpaceRail>,
    security: Entity<SecurityCenter>,
    /// The settings window covers the workspace and shows the security
    /// dialogs itself, so the workspace leaves them out meanwhile.
    settings_open: bool,
    timeline: Entity<TimelineView>,
    typing: TypingNotifier,
    /// Bumped on every edit; an idle timer only fires if it is still current.
    typing_generation: u64,
    /// Open while the user picks an emoji or sticker for the composer.
    board: Option<Entity<EmojiBoard>>,
    /// Cached sticker packs for the room they were loaded for, so reopening
    /// the sticker board does not rescan SQLite across every space.
    sticker_packs_cache: Option<(String, Vec<diddy_core::StickerPack>)>,
    /// Whether the currently open board already requested/received its packs.
    board_stickers_requested: bool,
    call_view: Entity<CallView>,
    call_button: Entity<CallHeaderButton>,
    /// Reply/edit mode, the thread panel and the delete dialog.
    message_ui: actions::MessageUi,
    /// Files waiting to be sent, shown above the composer.
    attachments: Entity<Attachments>,
    /// The composer's add menu (file or poll), open at this position.
    add_menu: Option<gpui::Point<gpui::Pixels>>,
    /// The "Create Poll" dialog.
    poll_dialog: Entity<PollDialog>,
    /// The full-size picture overlay, open while the user looks at one.
    viewer: Option<Entity<ImageViewer>>,
    /// A plugin's slash command is running; Enter waits for it.
    command_running: bool,
    /// The text file overlay of "Open File".
    text_viewer: Option<Entity<TextViewer>>,
    pdf_viewer: Option<Entity<PdfViewer>>,
    /// The member panel, the room header menu and the room dialogs.
    membership: membership::MembershipUi,
    /// Notification and settings entries of the room menus, and their dialogs.
    room_menu: Entity<RoomMenu>,
    /// The last "not implemented yet" message of a planned feature.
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
    autocomplete: Option<autocomplete::Menu>,
    /// Members of the room, for `@`, once loaded.
    members: Option<(String, Vec<diddy_core::MemberSummary>)>,
    members_room: Option<String>,
    /// Custom emoji of the room's packs, for `:`.
    custom_emoji: Vec<custom_emoji::CustomEmoji>,
    custom_emoji_room: Option<String>,
    /// What the user may do in the room, for `@room`.
    room_permissions: Option<(String, diddy_core::RoomPermissions)>,
    /// People and rooms inserted from the menu into the text being written.
    mentions: Vec<diddy_core::Mention>,
    /// The profile card of the user whose name was clicked.
    profile_card: Option<Entity<ProfileCard>>,
    /// Text and replies left in each room's composer, kept across restarts.
    drafts: drafts::Drafts,
    drafts_generation: u64,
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
            && state.page.is_none()
            && state
                .selected_room
                .as_deref()
                .is_some_and(|id| calls.shows_call_view(id));
        let overlay = self.viewer.is_some()
            || self.text_viewer.is_some()
            || self.pdf_viewer.is_some()
            || self.profile_card.is_some()
            || self.quick_search.is_some()
            || self.readers.is_some()
            || self.add_menu.is_some();
        if overlay {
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
            if !open {
                // Global or user sticker packs may have been edited in settings.
                self.sticker_packs_cache = None;
                self.timeline
                    .update(cx, |timeline, cx| timeline.uncovered(cx));
            }
            cx.notify();
        }
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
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
            cx.notify()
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
            StateChange::RoomTyping | StateChange::Toasts => false,
        });

        let composer = cx.new(|cx| {
            TextInput::new(window, cx)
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
                InputEvent::PressTab => {
                    this.accept_autocomplete(window, cx);
                }
                InputEvent::PressDown => this.move_autocomplete(1, cx),
                InputEvent::PressUp if this.autocomplete.is_some() => {
                    this.move_autocomplete(-1, cx)
                }
                // Escape discards a voice message being recorded.
                InputEvent::PressEscape if this.voice.read(cx).is_recording() => {
                    this.voice.update(cx, |voice, cx| voice.cancel(cx))
                }
                InputEvent::PressEscape if this.autocomplete.is_some() => {
                    this.close_autocomplete(cx)
                }
                InputEvent::PressEscape if this.board.is_some() => {
                    this.board = None;
                    cx.notify();
                }
                InputEvent::PressEscape if this.exit_formatting(window, cx) => {}
                InputEvent::Change => {
                    if this.composer.read(cx).value().is_empty() {
                        this.mentions.clear();
                    }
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

        let security = cx.new(|cx| SecurityCenter::new(window, cx));
        cx.observe(&security, |_, _, cx| cx.notify()).detach();
        let timeline = cx.new(|cx| TimelineView::new(window, cx));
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
        cx.subscribe(&voice, |this, _, event: &VoiceEvent, cx| {
            this.on_voice_event(event, cx)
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
                                attachments.send(room_id, None, Vec::new(), None, cx)
                            });
                        }
                    }
                    AttachmentsEvent::SendRequested => this.send(window, cx),
                    AttachmentsEvent::Sent => this
                        .timeline
                        .update(cx, |timeline, cx| timeline.jump_to_latest(cx)),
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
            |this, _, OpenViewer(media): &OpenViewer, window, cx| {
                this.open_viewer(media.clone(), window, cx)
            },
        )
        .detach();

        let data_dir = state.read(cx).core().data_dir();
        emoji::prepare_recents(data_dir.join("emoji-recents.json"), cx);
        let drafts = Self::load_drafts(&data_dir.join("drafts.json"));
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
            timeline,
            typing: TypingNotifier::default(),
            typing_generation: 0,
            board: None,
            sticker_packs_cache: None,
            board_stickers_requested: false,
            call_view,
            call_button,
            message_ui: Default::default(),
            attachments,
            add_menu: None,
            poll_dialog: cx.new(PollDialog::new),
            viewer: None,
            command_running: false,
            text_viewer: None,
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
            autocomplete: None,
            members: None,
            members_room: None,
            custom_emoji: Vec::new(),
            custom_emoji_room: None,
            room_permissions: None,
            mentions: Vec::new(),
            profile_card: None,
            drafts,
            drafts_generation: 0,
            readers: None,
            focus_handle,
            slash: commands::SlashUi::default(),
            send_later,
            room_bars: Default::default(),
            onboarding: cx.new(|cx| OnboardingGuide::new(security.clone(), window, cx)),
            quick_search: None,
            header: header::HeaderUi::default(),
            pins: pin_menu::Pins::default(),
        };
        // A room may be selected already.
        this.sync_message_room(window, cx);
        this.sync_member_panel(window, cx);
        this.sync_pins(cx);
        this.sync_pages(window, cx);
        this.init_send_later(window, cx);
        this.sync_room_bars(cx);
        this.init_room_bars(cx);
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
        self.typing_generation += 1;
        if !has_text {
            return;
        }
        let generation = self.typing_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_IDLE).await;
            this.update(cx, |this, cx| {
                if this.typing_generation == generation {
                    this.stop_typing(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens the emoji board on `tab`, switches to that tab, or closes the
    /// board if it already shows it. An emoji goes into the text, a click on a
    /// sticker sends it; failures show under the composer.
    fn toggle_board(&mut self, tab: BoardTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(board) = self.board.clone() {
            if board.read(cx).tab() == tab {
                self.board = None;
                self.board_stickers_requested = false;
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
            |this, _, event: &EmojiBoardEvent, window, cx| match event {
                EmojiBoardEvent::TabChanged(BoardTab::Sticker) => {
                    this.ensure_board_stickers(cx);
                }
                EmojiBoardEvent::TabChanged(BoardTab::Emoji) => {}
                EmojiBoardEvent::Emoji(emoji) => {
                    this.composer
                        .update(cx, |input, cx| input.insert(emoji, window, cx));
                    this.board = None;
                    this.board_stickers_requested = false;
                    this.composer.focus_handle(cx).focus(window, cx);
                    cx.notify();
                }
                EmojiBoardEvent::Sticker(sticker) => {
                    if let Some(room_id) = this.state.read(cx).selected_room.clone() {
                        let reply_to = this.take_reply_target();
                        let request = this.state.read(cx).core().send_sticker(
                            room_id,
                            sticker.clone(),
                            reply_to,
                        );
                        this.show_notice_on_error(request, cx);
                        this.timeline
                            .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
                    }
                    this.board = None;
                    this.board_stickers_requested = false;
                    this.composer.focus_handle(cx).focus(window, cx);
                    cx.notify();
                }
                EmojiBoardEvent::Dismissed => {
                    this.board = None;
                    this.board_stickers_requested = false;
                    this.composer.focus_handle(cx).focus(window, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        self.board = Some(board);
        self.board_stickers_requested = false;
        if tab == BoardTab::Sticker {
            self.ensure_board_stickers(cx);
        }
        cx.notify();
    }

    /// Populates the open board's sticker tab, lazily so opening the Emoji tab
    /// never fetches sticker packs. The packs of the last time show at once;
    /// they are read again all the same, as others may have changed them.
    fn ensure_board_stickers(&mut self, cx: &mut Context<Self>) {
        if self.board_stickers_requested {
            return;
        }
        let Some(board) = self.board.clone() else {
            return;
        };
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        self.board_stickers_requested = true;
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
        cx.spawn(async move |this, cx| match request.await {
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
        })
        .detach();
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
        cx.background_spawn(async move {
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
        if self.send_attachments(window, cx)
            || self.run_slash_command(window, cx)
            || self.send_in_mode(window, cx)
        {
            return;
        }
        let body = emoji::replace_shortcodes(self.composer.read(cx).value().trim());
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        if body.is_empty() {
            return;
        }
        if let Some(command) = plugins::run_command(&body, &room_id, cx) {
            self.await_command(command, window, cx);
            return;
        }
        let markdown = crate::settings::get(cx).markdown_formatting;
        let message = autocomplete::outgoing(body, std::mem::take(&mut self.mentions), markdown);
        let send = self.state.read(cx).core().send_message(room_id, message);
        self.composer
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.stop_typing(cx);
        self.timeline
            .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
        cx.background_spawn(async move {
            if let Err(err) = send.await {
                tracing::warn!("sending failed: {err:#}");
            }
        })
        .detach();
    }

    /// Clears the composer once a plugin's slash command succeeded; keeps
    /// what was typed and says why if it did not.
    fn await_command(
        &mut self,
        command: Task<Result<(), String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.composer.read(cx).value().to_string();
        self.command_running = true;
        self.notice = None;
        self.stop_typing(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = command.await;
            this.update_in(cx, |this, window, cx| {
                this.command_running = false;
                match result {
                    Ok(()) => {
                        // Unless something else was typed in the meantime.
                        if this.composer.read(cx).value() == typed {
                            this.composer
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        this.timeline
                            .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
                    }
                    Err(message) => this.set_notice(message, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The room header: icon tile, name with member count and topic, then the
    /// members (in a `wide` window) and menu buttons and the search field.
    fn render_header(
        &self,
        room: &diddy_core::RoomSummary,
        wide: bool,
        compact_search: bool,
        at_edge: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hover = theme.list_hover;
        let search_hover = theme.foreground.opacity(0.11);
        let state = self.state.read(cx);
        let partner = room
            .is_direct
            .then_some(room.dm_user_id.as_deref())
            .flatten();
        let presence = partner
            .and_then(|user_id| state.presences.get(user_id))
            .map(|presence| presence.state);
        let picture = room.avatar_url.clone().or_else(|| {
            room.partner_avatar(partner.and_then(|user_id| state.profile(user_id)))
                .map(str::to_owned)
        });
        let in_call_view = state.calls.shows_call_view(&room.id);
        let participants = in_call_view.then(|| {
            let calls = &state.calls;
            let mut ids: Vec<&str> = calls
                .participants_in(&room.id)
                .iter()
                .map(String::as_str)
                .collect();
            if let Some(session) = calls.session.as_ref().filter(|s| s.room_id == room.id) {
                ids.extend(session.participants.iter().map(|p| p.user_id.as_str()));
            }
            ids.sort_unstable();
            ids.dedup();
            ids.len()
        });
        let count = header::count_label(room.is_direct, room.member_count, participants, presence);
        let members_open = state.show_members;
        let menu_open = self.room_menu_open();
        let tile = header::room_tile(room, picture.as_deref(), presence, cx.entity_id(), cx)
            .into_any_element();
        let topic_room = room.id.clone();
        h_flex()
            .h(px(54.))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .gap(px(12.))
            // The card's top right corner, when the room is its right edge.
            .when(at_edge, |el| el.rounded_tr(radius::CARD_INNER))
            .bg(theme.material)
            .border_b_1()
            .border_color(theme.border)
            .child(tile)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap(px(1.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                // A long name must give way to the toolbar.
                                div()
                                    .truncate()
                                    .min_w_0()
                                    .max_w(px(280.))
                                    .text_size(fs(font_size::CALLOUT))
                                    .line_height(fs(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(room.title().to_owned()),
                            )
                            .children(count.map(|count| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(fs(font_size::CAPTION))
                                    .text_color(theme.foreground.opacity(0.75))
                                    .child(format!("· {count}"))
                            })),
                    )
                    // A click shows the whole topic.
                    .children(room.topic.clone().map(|topic| {
                        div()
                            .id("room-topic")
                            .truncate()
                            .cursor_pointer()
                            .text_size(fs(font_size::CAPTION))
                            .line_height(fs(16.))
                            .text_color(theme.foreground.opacity(0.75))
                            .hover(|el| el.opacity(0.5))
                            .child(topic.lines().next().unwrap_or_default().to_owned())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_topic(topic_room.clone(), cx)
                            }))
                    })),
            )
            .child(self.call_button.clone())
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(4.))
                    .children(self.render_pin_button(&room.id, &theme, cx))
                    .child(self.render_threads_button(cx))
                    .when(wide, |el| {
                        el.child(
                            header::header_button(
                                "room-members",
                                Icon::User,
                                header::members_tooltip(members_open),
                                members_open,
                                &theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_members(cx))),
                        )
                    })
                    .child(self.render_room_menu_button(menu_open, &theme, cx)),
            )
            .when(compact_search, |el| {
                el.child(
                    header::header_button(
                        "room-search",
                        Icon::Search,
                        diddy_i18n::t!("Search"),
                        false,
                        &theme,
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_quick_search(window, cx)),
                    ),
                )
            })
            .when(!compact_search, |el| {
                el.child(
                    h_flex()
                        .id("room-search")
                        .w(px(220.))
                        .min_w(px(128.))
                        .h(px(32.))
                        .flex_shrink_1()
                        .overflow_hidden()
                        .pl(px(12.))
                        .pr(px(8.))
                        .gap(px(8.))
                        .rounded(radius::CONTROL)
                        .cursor_pointer()
                        .bg(hover)
                        .border_1()
                        .border_color(theme.foreground.opacity(0.06))
                        .hover(move |el| el.bg(search_hover))
                        .child(icon(Icon::Search, px(16.)))
                        .child(
                            div()
                                .flex_1()
                                .text_size(fs(font_size::BODY))
                                .text_color(theme.foreground.opacity(0.5))
                                .child(diddy_i18n::t!("Search")),
                        )
                        .child(
                            div()
                                .px(px(5.))
                                .h(px(18.))
                                .flex()
                                .items_center()
                                .rounded(px(5.))
                                // 8 % under the keycap's 75 % opacity.
                                .bg(theme.foreground.opacity(0.06))
                                .text_size(fs(font_size::CAPTION2))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground.opacity(0.75))
                                .child(crate::search_model::shortcut_label(cfg!(
                                    target_os = "macos"
                                ))),
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_quick_search(window, cx)),
                        ),
                )
            })
    }

    /// Shows the error of a planned feature (`diddy_core::planned`) under the composer.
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

    fn render_composer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hover = theme.list_hover;
        let has_text = !self.composer.read(cx).value().trim().is_empty()
            || self.attachments.read(cx).has_staged();
        let focused = self.composer.focus_handle(cx).contains_focused(window, cx);
        let board_tab = self.board.as_ref().map(|board| board.read(cx).tab());
        let button = |id: &'static str, glyph: Icon, tip: &'static str, active: bool| {
            div()
                .id(id)
                .size(px(32.))
                .flex_none()
                .mb(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .text_color(theme.foreground.opacity(if active { 1. } else { 0.6 }))
                .when(active, |el| el.bg(hover))
                .hover(move |el| el.bg(hover).text_color(theme.foreground))
                .tooltip(move |_, cx| Tooltip::text(tip, cx))
                .child(icon(glyph, px(24.)).filled(active))
        };
        let toolbar = if self.toolbar_open {
            Some(self.render_format_toolbar(cx))
        } else {
            None
        };
        let card = v_flex()
            .relative()
            .rounded(radius::CARD)
            .border_1()
            .border_color(theme.foreground.opacity(if focused { 0.22 } else { 0.10 }))
            .bg(theme.background.opacity(0.94))
            .shadow(vec![gpui::BoxShadow {
                color: theme.shadow,
                offset: gpui::point(px(0.), px(4.)),
                blur_radius: px(12.),
                spread_radius: px(0.),
                inset: false,
            }])
            .key_context(formatting::CONTEXT)
            .children(self.render_mode_bar(cx))
            .child(
                h_flex()
                    .items_end()
                    .min_h(px(48.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .gap(px(4.))
                    .child(
                        button(
                            "attach",
                            Icon::PlusCircle,
                            diddy_i18n::t!("Add attachment or poll"),
                            false,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_menu = match this.add_menu {
                                Some(_) => None,
                                None => {
                                    Some(window.mouse_position() - gpui::point(px(0.), px(16.)))
                                }
                            };
                            cx.notify();
                        })),
                    )
                    .child(div().flex_1().min_w_0().child(self.composer.clone()))
                    .child(div().mb(px(8.)).child(self.voice.clone()))
                    .child(
                        button(
                            "format",
                            if self.toolbar_open {
                                Icon::AlphabetUnderline
                            } else {
                                Icon::Alphabet
                            },
                            diddy_i18n::t!("Formatting"),
                            self.toolbar_open,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toolbar_open = !this.toolbar_open;
                            cx.notify();
                        })),
                    )
                    .child(
                        button(
                            "sticker",
                            Icon::Sticker,
                            diddy_i18n::t!("Stickers"),
                            board_tab == Some(BoardTab::Sticker),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_board(BoardTab::Sticker, window, cx)
                        })),
                    )
                    .child(
                        button(
                            "emoji",
                            Icon::Smile,
                            diddy_i18n::t!("Emoji"),
                            board_tab == Some(BoardTab::Emoji),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_board(BoardTab::Emoji, window, cx)
                        })),
                    )
                    .child(
                        div()
                            .size(px(32.))
                            .flex_none()
                            .mb(px(8.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .id("send")
                                    .size(px(32.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .bg(if has_text {
                                        theme.primary
                                    } else {
                                        theme.foreground.opacity(0.10)
                                    })
                                    .text_color(if has_text {
                                        theme.primary_foreground
                                    } else {
                                        theme.foreground.opacity(0.55)
                                    })
                                    .when(has_text, |el| {
                                        el.hover(|el| el.bg(theme.primary_hover))
                                            .active(|el| el.bg(theme.primary_active).size(px(30.)))
                                            .shadow(vec![
                                                gpui::BoxShadow {
                                                    color: gpui::black().opacity(0.12),
                                                    offset: gpui::point(px(0.), px(1.)),
                                                    blur_radius: px(2.),
                                                    spread_radius: px(0.),
                                                    inset: false,
                                                },
                                                gpui::BoxShadow {
                                                    color: theme.primary.opacity(0.30),
                                                    offset: gpui::point(px(0.), px(2.)),
                                                    blur_radius: px(8.),
                                                    spread_radius: px(0.),
                                                    inset: false,
                                                },
                                            ])
                                    })
                                    .tooltip(|_, cx| {
                                        Tooltip::text(
                                            diddy_i18n::text(send_later::SEND_TOOLTIP),
                                            cx,
                                        )
                                    })
                                    .on_mouse_down(
                                        gpui::MouseButton::Right,
                                        cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                                            this.open_send_menu(event.position, cx)
                                        }),
                                    )
                                    .child(icon(Icon::Send, px(24.)))
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.send(window, cx)),
                                    ),
                            ),
                    ),
            )
            .children(toolbar)
            .children(
                self.board
                    .clone()
                    .map(|board| div().absolute().bottom(px(56.)).right(px(12.)).child(board)),
            );
        let card = self.format_actions(card, cx);
        v_flex()
            .flex_none()
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .max_w(px(COMPOSER_COLUMN_WIDTH))
                    .mx_auto()
                    .px(px(16.))
                    .child(self.attachments.clone())
                    .children(self.render_autocomplete(cx))
                    .child(self.send_later.bar.clone())
                    .child(card)
                    .children(self.notice.clone().map(|notice| {
                        div()
                            .id("composer-notice")
                            .mt(px(4.))
                            .text_size(fs(font_size::CAPTION))
                            .text_color(if self.slash.is_success(&notice) {
                                theme.muted_foreground
                            } else {
                                theme.danger
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            }))
                            .child(notice)
                    })),
            )
            .child(self.render_seen_by(cx))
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
        // The room's messages: the timeline and what is typed under it (the
        // composer holds the reply bar and the staged files).
        let composer = match self.render_room_bar(cx) {
            Some(bar) => bar,
            None => self.render_composer(window, cx).into_any_element(),
        };
        let mut messages = Some(
            v_flex()
                .flex_1()
                .min_h_0()
                // Cached: the composer's blinking cursor and typing redraw
                // the workspace, but not the messages unless the timeline
                // itself changed (#533).
                .child(
                    v_flex()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            self.timeline
                                .clone()
                                .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
                        )
                        .child(self.timeline.read(cx).typing_pill()),
                )
                .child(composer),
        );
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
                        .bg(theme.card)
                        .occlude()
                })
                .flex_none()
                .h_full()
                .border_l_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .h(px(54.))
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
                            div()
                                .id("call-chat-close")
                                .size(px(28.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(radius::CONTROL)
                                .cursor_pointer()
                                .hover(move |el| el.bg(theme.list_hover))
                                .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Close"), cx))
                                .child(icon_20(Icon::Cross))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.state.update(cx, |state, cx| {
                                        state.calls.chat_open = false;
                                        cx.notify();
                                    });
                                })),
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
            .group("room-drop")
            .child(column)
            .children(chat_column)
            .child(drop_overlay)
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        self.sync_plugin_page(cx);
        if self.state.read(cx).calls.active_room().is_none() {
            self.call_view
                .update(cx, |view, _| view.leave_stage(window));
        }
        let expired = self.state.read(cx).session_expired.then(|| {
            div()
                .px_4()
                .py_2()
                .bg(theme.danger)
                .text_color(theme.danger_foreground)
                .child(diddy_i18n::t!(
                    "Your session has expired. Sign out and sign in again."
                ))
        });
        let sync = super::sync_banner::render(&self.state.read(cx).sync, cx);
        let notices = sync.into_iter().chain(expired);
        let update_card = super::update_banner::render(&self.state, cx);
        // macOS: the row under the traffic lights that drags the window.
        let title = prefs::get(cx)
            .dynamic_page_title
            .then(|| crate::desktop::current_window_title(cx));
        let titlebar = super::titlebar::row(title, cx);
        let page = self.page_view(cx);
        let width = window.viewport_size().width.into();
        let members_fit = header::members_fit(width);
        let thread = self
            .thread_panel()
            .map(|panel| super::thread_panel::cached(&panel).into_any_element())
            .or_else(|| {
                self.thread_list()
                    .map(|list| super::thread_list::cached(&list).into_any_element())
            });
        let state = self.state.read(cx);
        let chat = state.calls.chat_open
            && state
                .selected_room
                .as_deref()
                .is_some_and(|id| state.calls.shows_call_view(id));
        let beside_list = width - super::sidebar::extra_width(&self.sidebar, window, cx);
        let layout = header::room_layout(beside_list, state.show_members, thread.is_some(), chat);
        // A lobby has the members drawer beside it, like a room.
        let on_lobby = matches!(self.state.read(cx).page, Some(Page::Lobby(_)));
        let members = if page.is_some() {
            on_lobby
        } else {
            members_fit
        }
        .then(|| self.member_panel())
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
            panel.update(cx, |panel, cx| panel.set_at_edge(thread_at_edge, cx));
        }
        if let Some(list) = self.thread_list() {
            list.update(cx, |list, cx| list.set_at_edge(thread_at_edge, cx));
        }
        v_flex()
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
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(super::sidebar::cached_rail(&self.rail))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_stretch()
                            .mt(px(8.))
                            .mb(px(8.))
                            .mr(px(8.))
                            .overflow_hidden()
                            .rounded(radius::CARD)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.card)
                            .shadow(theme.shadow_2())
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
                                                .bg(theme.card)
                                                .occlude()
                                                .child(panel)
                                                .into_any_element()
                                        } else {
                                            panel
                                        }
                                    }))
                                    .children(members),
                            }),
                    ),
            )
            .children(super::incoming_call::render(&self.state, cx))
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
            .children(self.send_later_dialog())
            .children(self.render_topic_viewer(cx))
            .children(self.render_pin_menu(cx))
            .children(self.profile_card.clone())
            .children(self.viewer.clone())
            .children(self.text_viewer.clone())
            .children(self.pdf_viewer.clone())
            .children(self.quick_search_view())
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
        Some(
            menu.item(
                diddy_i18n::t!("Attach file"),
                None,
                false,
                move |_, _, cx| {
                    close(file_view.clone(), cx);
                    attachments.update(cx, |attachments, cx| attachments.pick_files(cx));
                },
            )
            .item(
                diddy_i18n::t!("📊 Poll"),
                None,
                false,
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
        let text = emoji::replace_shortcodes(self.composer.read(cx).value().trim());
        let caption = (!text.is_empty()).then_some(text);
        let reply_to = self.take_reply_target();
        let mentions = std::mem::take(&mut self.mentions);
        self.attachments.update(cx, |attachments, cx| {
            attachments.send(room_id, caption, mentions, reply_to, cx)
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
        item: &gpui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let staged = self
            .attachments
            .update(cx, |attachments, cx| attachments.stage_clipboard(item, cx));
        if !staged && let Some(text) = item.text() {
            self.composer
                .update(cx, |input, cx| input.insert(&text, window, cx));
        }
    }

    /// Sends a finished voice recording, as a reply if one is being written
    /// in its room, or shows why recording failed.
    fn on_voice_event(&mut self, event: &VoiceEvent, cx: &mut Context<Self>) {
        match event {
            VoiceEvent::Recorded { room_id, clip } => {
                let current = self.state.read(cx).selected_room.as_deref() == Some(room_id);
                let reply_to = if current {
                    self.take_reply_target()
                } else {
                    None
                };
                self.notice = None;
                let request = self.state.read(cx).core().send_voice_message(
                    room_id.clone(),
                    clip.clone(),
                    reply_to,
                );
                self.show_notice_on_error(request, cx);
                self.timeline
                    .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file_viewer = (media.kind == diddy_core::MediaKind::File)
            .then(|| crate::media_model::file_viewer(media.mimetype.as_deref(), &media.filename))
            .flatten();
        if file_viewer == Some(crate::media_model::FileViewer::Text) {
            let viewer = cx.new(|cx| TextViewer::new(media, window, cx));
            cx.subscribe_in(
                &viewer,
                window,
                |this, _, TextViewerEvent::Closed, window, cx| {
                    this.text_viewer = None;
                    this.composer.focus_handle(cx).focus(window, cx);
                    cx.notify();
                },
            )
            .detach();
            self.text_viewer = Some(viewer);
            cx.notify();
            return;
        }
        if file_viewer == Some(crate::media_model::FileViewer::Pdf) {
            let viewer = cx.new(|cx| PdfViewer::new(media, window, cx));
            cx.subscribe_in(
                &viewer,
                window,
                |this, _, PdfViewerEvent::Closed, window, cx| {
                    this.pdf_viewer = None;
                    this.composer.focus_handle(cx).focus(window, cx);
                    cx.notify();
                },
            )
            .detach();
            self.pdf_viewer = Some(viewer);
            cx.notify();
            return;
        }
        let viewer = cx.new(|cx| ImageViewer::new(media, window, cx));
        cx.subscribe_in(
            &viewer,
            window,
            |this, _, ViewerEvent::Closed, window, cx| {
                this.viewer = None;
                this.composer.focus_handle(cx).focus(window, cx);
                cx.notify();
            },
        )
        .detach();
        self.viewer = Some(viewer);
        cx.notify();
    }
}
