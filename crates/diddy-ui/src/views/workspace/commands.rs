//! The composer's slash commands that act on rooms and people (`/kick`,
//! `/join`, `/acl`, …) and the `!` menu of the commands bots announce, as seen
//! from the workspace. The rules are in `diddy_core::slash_commands` and
//! `diddy_core::bot_commands`; this runs a parsed command against the core and
//! shows how it went under the composer.

use web_time::{Duration, Instant};

use diddy_core::bot_commands::{
    BotCommandList, MAX_SUGGESTIONS, match_bot_arguments, match_bot_commands,
};
use diddy_core::moderation::ModerationAction;
use diddy_core::slash_commands::{SlashCommand, Targets, parse_slash_command};
use diddy_core::{CoreFuture, Mention, RoomAvatar};
use gpui::prelude::*;
use gpui::{AnyElement, PathPromptOptions, SharedString, Window, div};

use super::Workspace;
use super::autocomplete::{Candidate, Query, Trigger, Visual};
use crate::components::{Alert, Button};
use crate::rail::RailSelection;
use crate::theme::ActiveTheme as _;

/// How long the announced bot commands of a room are trusted before the next
/// `!` asks again.
const BOT_COMMANDS_FRESH: Duration = Duration::from_secs(5);

/// A `/delete` waiting for the user's confirmation.
pub(super) struct PendingDelete {
    room_id: String,
    targets: Targets,
    past_ms: u64,
    event_types: Vec<String>,
    reason: Option<String>,
}

#[derive(Default)]
pub(super) struct SlashUi {
    pending_delete: Option<PendingDelete>,
    /// The commands bots announced in a room, and when that was asked.
    bot_lists: Option<(String, Vec<BotCommandList>)>,
    bot_fetched: Option<(String, Instant)>,
    /// The text of the notice, if it reports success rather than a failure.
    success: Option<SharedString>,
}

impl SlashUi {
    /// Whether the notice under the composer is good news.
    pub(super) fn is_success(&self, notice: &SharedString) -> bool {
        self.success.as_ref() == Some(notice)
    }
}

/// The text with the people and rooms picked from the menu written as their
/// IDs: a command needs `@alice:example.org`, not the name shown for it.
fn substitute_mentions(text: &str, mentions: &[Mention]) -> String {
    let mut ordered: Vec<&Mention> = mentions.iter().collect();
    // "@Alice B" before "@Alice".
    ordered.sort_by_key(|mention| std::cmp::Reverse(mention.label.len()));
    let mut text = text.to_owned();
    for mention in ordered {
        text = text.replace(&mention.label, &mention.target);
    }
    text
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BatchUnit {
    Room,
    User,
}

fn batch_summary(past: &str, unit: BatchUnit, done: usize, failures: &[String]) -> String {
    let mut text = if done == 0 {
        String::new()
    } else {
        match unit {
            BatchUnit::Room => diddy_i18n::tn!(
                "{{past}} {{count}} room.",
                "{{past}} {{count}} rooms.",
                done,
                past = past
            ),
            BatchUnit::User => diddy_i18n::tn!(
                "{{past}} {{count}} user.",
                "{{past}} {{count}} users.",
                done,
                past = past
            ),
        }
    };
    for failure in failures {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(failure);
        if !failure.ends_with(['.', '!', '?']) {
            text.push('.');
        }
    }
    text
}

/// Who a `/delete` is about, in a sentence.
fn describe_targets(targets: &Targets) -> String {
    let mut parts: Vec<String> = targets.users.clone();
    parts.extend(
        targets
            .servers
            .iter()
            .map(|server| diddy_i18n::t!("everybody on {{server}}", server = server)),
    );
    parts.join(", ")
}

/// A number as shown in the confirmation: "1.5".
fn duration_text(value: f64) -> String {
    if (value - value.round()).abs() < 0.05 {
        format!("{}", value.round() as u64)
    } else {
        format!("{value:.1}")
    }
}

/// The interval of a `/delete`: "2 hours", "1 day", "1.5 days".
fn past_label(past_ms: u64) -> String {
    let ms = past_ms as f64;
    let (value, unit) = if past_ms >= 86_400_000 {
        (ms / 86_400_000.0, "day")
    } else if past_ms >= 3_600_000 {
        (ms / 3_600_000.0, "hour")
    } else if past_ms >= 60_000 {
        (ms / 60_000.0, "minute")
    } else {
        (ms / 1_000.0, "second")
    };
    let value = duration_text(value);
    let singular = value
        .parse::<f64>()
        .ok()
        .is_some_and(|n| (n - 1.).abs() < f64::EPSILON);
    if singular {
        match unit {
            "day" => diddy_i18n::tc!("span", "{{count}} day", count = value),
            "hour" => diddy_i18n::tc!("span", "{{count}} hour", count = value),
            "minute" => diddy_i18n::tc!("span", "{{count}} minute", count = value),
            _ => diddy_i18n::tc!("span", "{{count}} second", count = value),
        }
    } else {
        match unit {
            "day" => diddy_i18n::tc!("span", "{{count}} days", count = value),
            "hour" => diddy_i18n::tc!("span", "{{count}} hours", count = value),
            "minute" => diddy_i18n::tc!("span", "{{count}} minutes", count = value),
            _ => diddy_i18n::tc!("span", "{{count}} seconds", count = value),
        }
    }
}

/// What the confirmation of a `/delete` says.
fn delete_prompt(targets: &Targets, past_ms: u64, reason: Option<&str>) -> String {
    let targets = describe_targets(targets);
    let past = past_label(past_ms);
    match reason {
        Some(reason) => diddy_i18n::t!(
            "This deletes the messages of {{targets}} from the last {{past}} for everyone in the room. It cannot be undone. Reason: {{reason}}",
            targets = targets,
            past = past,
            reason = reason
        ),
        None => diddy_i18n::t!(
            "This deletes the messages of {{targets}} from the last {{past}} for everyone in the room. It cannot be undone.",
            targets = targets,
            past = past
        ),
    }
}

impl Workspace {
    /// Runs the composer's text if it is a command that acts on the room. Returns
    /// whether it was one, in which case it is not sent as a message.
    pub(super) fn run_slash_command(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // An edit does not run commands.
        if self.is_editing() {
            return false;
        }
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return false;
        };
        let value = self.composer.read(cx).value().trim().to_owned();
        let text = substitute_mentions(&value, &self.mentions);
        let command = match parse_slash_command(&text) {
            None => return false,
            Some(Err(message)) => {
                self.set_notice(message, false, cx);
                return true;
            }
            Some(Ok(command)) => command,
        };
        self.composer
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.mentions.clear();
        self.stop_typing(cx);
        self.notice = None;
        self.execute_slash(command, room_id, window, cx);
        cx.notify();
        true
    }

    pub(super) fn set_notice(&mut self, text: String, success: bool, cx: &mut Context<Self>) {
        let text: SharedString = text.into();
        self.slash.success = success.then(|| text.clone());
        self.notice = Some(text);
        cx.notify();
    }

    /// Shows the outcome of a command under the composer.
    fn report(&mut self, task: CoreFuture<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(text) => this.set_notice(text, true, cx),
                Err(err) => this.set_notice(format!("{err:#}"), false, cx),
            })
            .ok();
        })
        .detach();
    }

    fn execute_slash(
        &mut self,
        command: SlashCommand,
        room_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let core = self.state.read(cx).core().clone();
        let task: CoreFuture<String> = match command {
            SlashCommand::Join { addresses } => Box::pin(async move {
                let mut joined = 0;
                let mut failures = Vec::new();
                for address in addresses {
                    match core.join_room(address.clone()).await {
                        Ok(_) => joined += 1,
                        Err(err) => failures.push(diddy_i18n::t!(
                            "Could not join {{address}}: {{error}}",
                            address = address,
                            error = format!("{:#}", err)
                        )),
                    }
                }
                Ok(batch_summary(
                    diddy_i18n::t!("Joined"),
                    BatchUnit::Room,
                    joined,
                    &failures,
                ))
            }),
            SlashCommand::Leave { rooms }
                if rooms.is_empty()
                    && self
                        .state
                        .read(cx)
                        .selected_room()
                        .is_some_and(|room| room.is_direct) =>
            {
                // A direct chat is closed, never left, as its menu's "Close
                // DM" does (#501).
                let request = self
                    .state
                    .update(cx, |state, cx| state.close_dm(room_id, cx));
                // The chat is gone from the screen: only a failure has
                // something to say.
                cx.spawn(async move |this, cx| {
                    if let Err(err) = request.await {
                        this.update(cx, |this, cx| {
                            this.set_notice(
                                diddy_i18n::t!(
                                    "Could not close the DM: {{error}}",
                                    error = format!("{:#}", err)
                                ),
                                false,
                                cx,
                            )
                        })
                        .ok();
                    }
                })
                .detach();
                return;
            }
            SlashCommand::Leave { rooms } if rooms.is_empty() => {
                // The same check and dialog as the room menu's "Leave".
                let name = self
                    .state
                    .read(cx)
                    .selected_room()
                    .map(|room| room.title().to_owned())
                    .unwrap_or_default();
                self.membership
                    .dialogs
                    .update(cx, |dialogs, cx| dialogs.open_leave(room_id, name, cx));
                return;
            }
            SlashCommand::Leave { rooms } => Box::pin(async move {
                let mut left = 0;
                let mut failures = Vec::new();
                for room in rooms {
                    match core.leave_room(room.clone()).await {
                        Ok(()) => left += 1,
                        Err(err) => failures.push(diddy_i18n::t!(
                            "Could not leave {{room}}: {{error}}",
                            room = room,
                            error = format!("{:#}", err)
                        )),
                    }
                }
                Ok(batch_summary(
                    diddy_i18n::t!("Left"),
                    BatchUnit::Room,
                    left,
                    &failures,
                ))
            }),
            SlashCommand::Invite { users, reason } => self.moderate(
                ModerationAction::Invite,
                room_id,
                users,
                Vec::new(),
                reason,
                cx,
            ),
            SlashCommand::Disinvite { users, reason } => self.moderate(
                ModerationAction::Disinvite,
                room_id,
                users,
                Vec::new(),
                reason,
                cx,
            ),
            SlashCommand::Kick { targets, reason } => self.moderate(
                ModerationAction::Kick,
                room_id,
                targets.users,
                targets.servers,
                reason,
                cx,
            ),
            SlashCommand::Ban { targets, reason } => self.moderate(
                ModerationAction::Ban,
                room_id,
                targets.users,
                targets.servers,
                reason,
                cx,
            ),
            SlashCommand::Unban { users } => self.moderate(
                ModerationAction::Unban,
                room_id,
                users,
                Vec::new(),
                None,
                cx,
            ),
            SlashCommand::Ignore { users } => Box::pin(async move {
                let mut done = 0;
                for user in users {
                    core.ignore_user(user).await?;
                    done += 1;
                }
                Ok(batch_summary(
                    diddy_i18n::t!("Ignored"),
                    BatchUnit::User,
                    done,
                    &[],
                ))
            }),
            SlashCommand::Unignore { users } => Box::pin(async move {
                let mut done = 0;
                for user in users {
                    core.unignore_user(user).await?;
                    done += 1;
                }
                Ok(batch_summary(
                    diddy_i18n::t!("Unignored"),
                    BatchUnit::User,
                    done,
                    &[],
                ))
            }),
            SlashCommand::MyRoomNick { nick } => Box::pin(async move {
                core.set_own_room_name(room_id, nick.clone()).await?;
                Ok(diddy_i18n::t!(
                    "Your name in this room is now {{nick}}.",
                    nick = nick
                ))
            }),
            SlashCommand::MyRoomAvatar { mxc: Some(mxc) } => Box::pin(async move {
                core.set_own_room_avatar(room_id, RoomAvatar::Mxc(mxc))
                    .await?;
                Ok(diddy_i18n::t!("Your picture in this room was changed.").to_owned())
            }),
            SlashCommand::MyRoomAvatar { mxc: None } => {
                self.pick_room_avatar(room_id, window, cx);
                return;
            }
            SlashCommand::StartDm { users } => {
                self.start_dm_from_command(users, cx);
                return;
            }
            SlashCommand::ConvertToDm => Box::pin(async move {
                let partner = core.set_room_direct(room_id, true).await?;
                Ok(match partner {
                    Some(partner) => diddy_i18n::t!(
                        "This room is now a direct chat with {{partner}}.",
                        partner = partner
                    ),
                    None => diddy_i18n::t!("This room is now a direct chat.").to_owned(),
                })
            }),
            SlashCommand::ConvertToRoom => Box::pin(async move {
                core.set_room_direct(room_id, false).await?;
                Ok(diddy_i18n::t!("This direct chat is now a room.").to_owned())
            }),
            SlashCommand::Delete {
                targets,
                past_ms,
                event_types,
                reason,
            } => {
                self.slash.pending_delete = Some(PendingDelete {
                    room_id,
                    targets,
                    past_ms,
                    event_types,
                    reason,
                });
                return;
            }
            SlashCommand::Acl(change) if change.is_empty() => {
                Box::pin(async move { Ok(core.server_acl(room_id).await?.summary()) })
            }
            SlashCommand::Acl(change) => Box::pin(async move {
                let acl = core.change_server_acl(room_id, change).await?;
                Ok(diddy_i18n::t!(
                    "The server list was changed. {{summary}}",
                    summary = acl.summary()
                ))
            }),
        };
        self.report(task, cx);
    }

    fn moderate(
        &self,
        action: ModerationAction,
        room_id: String,
        users: Vec<String>,
        servers: Vec<String>,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) -> CoreFuture<String> {
        let core = self.state.read(cx).core().clone();
        Box::pin(async move {
            let report = core
                .moderate_users(room_id, action, Targets { users, servers }, reason)
                .await?;
            Ok(report.summary(action))
        })
    }

    /// `/myroomavatar` without an address: asks for a picture file.
    fn pick_room_avatar(&mut self, room_id: String, _window: &mut Window, cx: &mut Context<Self>) {
        let picked = crate::choose_files(
            cx,
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(diddy_i18n::t!("Choose picture").into()),
            },
        );
        let core = self.state.read(cx).core().clone();
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        let task = core.set_own_room_avatar(room_id, RoomAvatar::File(path));
                        this.report(
                            Box::pin(async move {
                                task.await?;
                                Ok(diddy_i18n::t!("Your picture in this room was changed.")
                                    .to_owned())
                            }),
                            cx,
                        );
                    }
                }
                Ok(Err(err)) => this.set_notice(
                    diddy_i18n::t!(
                        "Could not open the file dialog: {{error}}",
                        error = format!("{:#}", err)
                    ),
                    false,
                    cx,
                ),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// `/startdm`: opens the direct chat with the person, creating it if
    /// needed, or a new group chat with several people.
    fn start_dm_from_command(&mut self, users: Vec<String>, cx: &mut Context<Self>) {
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let start = self.state.read(cx).core().start_direct_chat(users);
        cx.spawn(async move |this, cx| {
            let result = start.await;
            this.update(cx, |this, cx| match result {
                Ok(room_id) => this.state.update(cx, |state, cx| {
                    state.show_asked_room(ticket, RailSelection::Home, room_id, cx)
                }),
                Err(err) => this.set_notice(format!("{err:#}"), false, cx),
            })
            .ok();
        })
        .detach();
    }

    fn cancel_slash_delete(&mut self, cx: &mut Context<Self>) {
        self.slash.pending_delete = None;
        cx.notify();
    }

    fn confirm_slash_delete(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.slash.pending_delete.take() else {
            return;
        };
        let request = self.state.read(cx).core().redact_user_messages(
            pending.room_id,
            pending.targets,
            pending.past_ms,
            pending.event_types,
            pending.reason,
        );
        self.set_notice(diddy_i18n::t!("Deleting messages…").to_owned(), true, cx);
        self.report(Box::pin(async move { Ok(request.await?.summary()) }), cx);
    }

    /// The confirmation of `/delete`, to be a child of the workspace.
    pub(super) fn render_command_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.slash.pending_delete.as_ref()?;
        let theme = cx.theme().clone();
        let cancel = Button::new("slash-delete-cancel", diddy_i18n::t!("Cancel"))
            .secondary()
            .on_click(cx.listener(|this, _, _, cx| this.cancel_slash_delete(cx)));
        let confirm = Button::new("slash-delete-confirm", diddy_i18n::t!("Delete"))
            .danger()
            .on_click(cx.listener(|this, _, _, cx| this.confirm_slash_delete(cx)));
        let prompt = delete_prompt(&pending.targets, pending.past_ms, pending.reason.as_deref());
        Some(
            Alert::new("slash-delete", diddy_i18n::t!("Delete messages?"))
                .text(prompt)
                .children((!pending.event_types.is_empty()).then(|| {
                    div()
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!(
                            "Only: {{types}}",
                            types = pending.event_types.join(", ")
                        ))
                }))
                .button(confirm)
                .button(cancel)
                .into_any_element(),
        )
    }

    /// Asks for the commands the bots of the selected room announced, unless
    /// that happened a moment ago, and redraws the menu once they are here.
    pub(super) fn load_bot_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        if let Some((room, at)) = &self.slash.bot_fetched
            && *room == room_id
            && at.elapsed() < BOT_COMMANDS_FRESH
        {
            return;
        }
        self.slash.bot_fetched = Some((room_id.clone(), Instant::now()));
        let request = self.state.read(cx).core().bot_commands(room_id.clone());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(lists) = request.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let changed = this
                    .slash
                    .bot_lists
                    .as_ref()
                    .is_none_or(|(room, known)| *room != room_id || *known != lists);
                let still_here = this.state.read(cx).selected_room.as_deref() == Some(&room_id);
                if changed && still_here {
                    this.slash.bot_lists = Some((room_id, lists));
                    this.update_autocomplete(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn announced_bot_commands(&self, cx: &Context<Self>) -> &[BotCommandList] {
        match (&self.slash.bot_lists, &self.state.read(cx).selected_room) {
            (Some((room, lists)), Some(selected)) if room == selected => lists,
            _ => &[],
        }
    }

    /// The entries of the `!` menu and of the argument menu after it.
    pub(super) fn bot_candidates(&self, query: &Query, cx: &mut Context<Self>) -> Vec<Candidate> {
        let lists = self.announced_bot_commands(cx);
        match query.trigger {
            Trigger::BotCommand => match_bot_commands(lists, &query.text, MAX_SUGGESTIONS)
                .into_iter()
                .map(|matched| Candidate {
                    label: matched.command.usage.clone(),
                    detail: Some(matched.command.description.clone())
                        .filter(|text| !text.is_empty()),
                    insert: format!("{}{} ", matched.prefix, matched.command.name),
                    mention: None,
                    visual: Visual::Glyph(matched.prefix),
                })
                .collect(),
            Trigger::BotArgument => {
                let Some(matched) = match_bot_arguments(lists, &query.text) else {
                    return Vec::new();
                };
                let hint = matched.hint();
                if matched.choices.is_empty() {
                    // Explains the argument; there is nothing to insert.
                    return vec![Candidate {
                        label: hint,
                        detail: None,
                        insert: String::new(),
                        mention: None,
                        visual: Visual::Glyph(matched.prefix),
                    }];
                }
                matched
                    .choices
                    .iter()
                    .map(|choice| Candidate {
                        label: choice.clone(),
                        detail: Some(hint.clone()),
                        insert: format!("{choice} "),
                        mention: None,
                        visual: Visual::Glyph(matched.prefix.clone()),
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// The usage of the command whose argument is being typed.
    pub(super) fn bot_menu_header(&self, query: &Query) -> Option<String> {
        if query.trigger != Trigger::BotArgument {
            return None;
        }
        let (_, lists) = self.slash.bot_lists.as_ref()?;
        match_bot_arguments(lists, &query.text).map(|matched| matched.command.usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mention(label: &str, target: &str) -> Mention {
        Mention {
            label: label.into(),
            target: target.into(),
        }
    }

    #[test]
    fn picked_people_become_their_ids() {
        let mentions = [
            mention("@Al", "@al:x.org"),
            mention("@Al Bo", "@albo:x.org"),
            mention("#Lobby", "!lobby:x.org"),
        ];
        assert_eq!(
            substitute_mentions("/kick @Al Bo @Al -r rude", &mentions),
            "/kick @albo:x.org @al:x.org -r rude"
        );
        assert_eq!(
            substitute_mentions("/join #Lobby", &mentions),
            "/join !lobby:x.org"
        );
        assert_eq!(substitute_mentions("/me waves", &mentions), "/me waves");
    }

    #[test]
    fn batches_are_summarised() {
        assert_eq!(
            batch_summary("Joined", BatchUnit::Room, 1, &[]),
            "Joined 1 room."
        );
        assert_eq!(
            batch_summary("Joined", BatchUnit::Room, 3, &[]),
            "Joined 3 rooms."
        );
        assert_eq!(
            batch_summary(
                "Left",
                BatchUnit::Room,
                1,
                &["Could not leave !a:x: no".to_owned()]
            ),
            "Left 1 room. Could not leave !a:x: no."
        );
        assert_eq!(
            batch_summary(
                "Left",
                BatchUnit::Room,
                0,
                &["Could not leave !a:x.".to_owned()]
            ),
            "Could not leave !a:x."
        );
    }

    #[test]
    fn the_confirmation_names_who_and_how_far_back() {
        let targets = Targets {
            users: vec!["@a:x.org".into()],
            servers: vec!["bad.org".into()],
        };
        assert_eq!(
            delete_prompt(&targets, 7_200_000, Some("spam")),
            "This deletes the messages of @a:x.org, everybody on bad.org from the last 2 hours for everyone in the room. It cannot be undone. Reason: spam"
        );
    }
}
