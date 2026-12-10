use std::time::Instant;

use gpui::prelude::*;
use gpui::{Entity, ExternalPaths, Focusable, FontWeight, SharedString, Task, Window, div, px};

use super::attachments::{Attachments, AttachmentsEvent};
use super::image_viewer::{ImageViewer, ViewerEvent};
use super::media_message::OpenViewer;
use super::message_actions::MessageIntent;
use super::room_menu::RoomMenu;
use super::timeline::TimelineView;
use super::{CallPanel, SecurityCenter, Sidebar, call};
use crate::components::{Avatar, Button, InputEvent, TextInput, h_flex, v_flex};
use crate::emoji::{self, EmojiPicker, EmojiPickerEvent};
use crate::plugins;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;
use crate::timeline_model::{TYPING_IDLE, TypingNotifier};

mod actions;
mod membership;

pub struct Workspace {
    state: Entity<AppState>,
    composer: Entity<TextInput>,
    sidebar: Entity<Sidebar>,
    security: Entity<SecurityCenter>,
    timeline: Entity<TimelineView>,
    typing: TypingNotifier,
    /// Bumped on every edit; an idle timer only fires if it is still current.
    typing_generation: u64,
    /// Open while the user picks an emoji for the composer.
    emoji_picker: Option<Entity<EmojiPicker>>,
    call_panel: Entity<CallPanel>,
    /// Reply/edit mode, the thread panel and the delete dialog.
    message_ui: actions::MessageUi,
    /// Files waiting to be sent, shown above the composer.
    attachments: Entity<Attachments>,
    /// The full-size picture overlay, open while the user looks at one.
    viewer: Option<Entity<ImageViewer>>,
    /// A plugin's slash command is running; Enter waits for it.
    command_running: bool,
    /// Why the last slash command failed, and the room it was run in.
    command_error: Option<(String, SharedString)>,
    /// The member panel, the room header menu and the room dialogs.
    membership: membership::MembershipUi,
    /// Notification and settings entries of the room menus, and their dialogs.
    room_menu: Entity<RoomMenu>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe_in(&state, window, |this, _, window, cx| {
            this.stop_typing_outside_selected_room(cx);
            this.sync_message_room(window, cx);
            this.sync_member_panel(window, cx);
            cx.notify()
        })
        .detach();

        let composer = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Write a message")
                .accepts_attachments(true)
        });
        cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                InputEvent::Change => this.on_composer_change(cx),
                InputEvent::PressUp | InputEvent::PressEscape => {
                    this.on_composer_key(event, window, cx)
                }
                InputEvent::PasteAttachments(item) => this.paste_attachments(item, window, cx),
                _ => {}
            },
        )
        .detach();

        let security = cx.new(|cx| SecurityCenter::new(window, cx));
        cx.observe(&security, |_, _, cx| cx.notify()).detach();
        let timeline = cx.new(|cx| TimelineView::new(window, cx));
        let membership = membership::MembershipUi::new(cx);
        let room_menu = cx.new(RoomMenu::new);
        let sidebar = cx.new(|cx| {
            Sidebar::new(
                security.clone(),
                membership.dialogs.clone(),
                room_menu.clone(),
                window,
                cx,
            )
        });

        let call_panel = cx.new(CallPanel::new);
        cx.subscribe_in(
            &timeline,
            window,
            |this, _, intent: &MessageIntent, window, cx| this.on_intent(intent, window, cx),
        )
        .detach();

        let attachments = cx.new(Attachments::new);
        cx.subscribe_in(
            &attachments,
            window,
            |this, attachments, event: &AttachmentsEvent, window, cx| {
                match event {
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

        let mut this = Self {
            state,
            composer,
            sidebar,
            security,
            timeline,
            typing: TypingNotifier::default(),
            typing_generation: 0,
            emoji_picker: None,
            call_panel,
            message_ui: Default::default(),
            attachments,
            viewer: None,
            command_running: false,
            command_error: None,
            membership,
            room_menu,
        };
        // A room may be selected already.
        this.sync_message_room(window, cx);
        this.sync_member_panel(window, cx);
        this
    }

    fn on_composer_change(&mut self, cx: &mut Context<Self>) {
        if self.command_error.take().is_some() {
            cx.notify();
        }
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

    fn toggle_emoji_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.emoji_picker.take().is_some() {
            cx.notify();
            return;
        }
        let recents = self
            .state
            .read(cx)
            .core()
            .data_dir()
            .join("emoji-recents.json");
        let picker = cx.new(|cx| EmojiPicker::new(recents, window, cx));
        cx.subscribe_in(
            &picker,
            window,
            |this, _, event: &EmojiPickerEvent, window, cx| {
                if let EmojiPickerEvent::Picked(emoji) = event {
                    this.composer
                        .update(cx, |input, cx| input.insert(emoji, window, cx));
                }
                this.emoji_picker = None;
                this.composer.focus_handle(cx).focus(window, cx);
                cx.notify();
            },
        )
        .detach();
        self.emoji_picker = Some(picker);
        cx.notify();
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
        if self.send_attachments(window, cx) || self.send_in_mode(window, cx) {
            return;
        }
        let body = emoji::replace_shortcodes(self.composer.read(cx).value().trim());
        let state = self.state.read(cx);
        let Some(room_id) = state.selected_room.clone() else {
            return;
        };
        if body.is_empty() || self.command_running {
            return;
        }
        if let Some(command) = plugins::run_command(&body, &room_id, cx) {
            self.await_command(command, room_id, window, cx);
            return;
        }
        let send = self.state.read(cx).core().send_text(room_id, body);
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
        room_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.composer.read(cx).value().to_string();
        self.command_running = true;
        self.command_error = None;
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
                    Err(message) => this.command_error = Some((room_id, message.into())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_room(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let Some(room) = state.selected_room() else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("Select a room."),
                )
                .into_any_element();
        };

        let command_error = self
            .command_error
            .as_ref()
            .filter(|(room_id, _)| *room_id == room.id)
            .map(|(_, message)| {
                div()
                    .px_4()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(message.clone())
            });

        v_flex()
            .flex_1()
            // Without this the column grows to the widest line in it (a long
            // error message, say) and pushes the header and panels off screen.
            .min_w_0()
            .h_full()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.attachments.update(cx, |attachments, cx| {
                    attachments.stage_paths(paths.paths(), cx)
                });
            }))
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().list_hover))
            .child(
                h_flex()
                    .h(px(52.))
                    .px_4()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Avatar::new(room.name.clone())
                            .image(room.avatar_url.clone())
                            .size(px(28.)),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(room.name.clone()),
                    )
                    .child(div().flex_1())
                    .child(call::header_controls(&self.state, &room.id, cx))
                    .child(self.render_room_buttons(cx)),
            )
            .child(self.call_panel.clone())
            .child(self.timeline.clone())
            .children(self.render_mode_bar(cx))
            .child(self.attachments.clone())
            .children(command_error)
            .child(
                h_flex()
                    .relative()
                    .p_3()
                    .gap_2()
                    .child(
                        Button::new("attach", "Attach")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.attachments
                                    .update(cx, |attachments, cx| attachments.pick_files(cx));
                            })),
                    )
                    .child(div().flex_1().min_w_0().child(self.composer.clone()))
                    .child(Button::new("emoji", "☺").ghost().on_click(
                        cx.listener(|this, _, window, cx| this.toggle_emoji_picker(window, cx)),
                    ))
                    .children(self.emoji_picker.clone().map(|picker| {
                        div()
                            .absolute()
                            .bottom(px(56.))
                            .right(px(12.))
                            .child(picker)
                    })),
            )
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let expired = self.state.read(cx).session_expired.then(|| {
            div()
                .px_4()
                .py_2()
                .bg(theme.danger)
                .text_color(theme.danger_foreground)
                .child("Your session has expired. Sign out and sign in again.")
        });
        let notices = expired
            .into_iter()
            .chain(super::update_banner::render(&self.state, cx));
        let verify_banner = self.security.update(cx, |security, cx| security.banner(cx));
        v_flex()
            .size_full()
            .relative()
            .children(notices)
            .children(super::incoming_call::render(&self.state, cx))
            .children(verify_banner)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar.clone())
                    .child(self.render_room(cx))
                    .children(self.thread_panel())
                    .children(self.member_panel()),
            )
            // Dialogs fill the whole workspace, so they come last.
            .children(self.render_room_menu(cx))
            .children(self.room_dialogs(cx))
            .child(self.room_menu.clone())
            .child(self.security.clone())
            .children(self.render_delete_dialog(cx))
            .children(self.viewer.clone())
    }
}

/// Sending and receiving media: attachments and the picture viewer.
impl Workspace {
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
        self.attachments.update(cx, |attachments, cx| {
            attachments.send(room_id, caption, reply_to, cx)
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

    fn open_viewer(
        &mut self,
        media: diddy_core::MediaContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
