//! Connects the plugin host (`diddy-plugins`) to the app: feeds it new
//! messages and slash commands, and performs what plugins ask for. Calls,
//! their timers and HTTP requests are in [`crate::plugin_calls`].
//!
//! Plugin code never runs on the UI thread. Messages go through a queue that is
//! worked off one at a time, so plugins see them in order and a slow plugin
//! delays other plugins, not the interface.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;

use diddy_core::{
    CoreEvent, EventContent, ItemKind, MessageStyle, SendState, SessionState, TimelineDiff,
    TimelineItem, TimelineUpdate,
};
use diddy_i18n::t_mark;
use diddy_plugins::manager::{Action, CommandOutcome, PluginManager, PluginSummary, RELEASE_AFTER};
use diddy_plugins::manifest::validate_command_name;
use diddy_plugins::{Builtin, Effect, Limits, MessageEvent, Permission, SettingKind};
use gpui::prelude::*;
use gpui::{App, Entity, Global, Task};

use crate::{AppState, desktop, settings};

/// Messages waiting for the plugins. More than this means a plugin cannot keep
/// up; further messages are skipped instead of piling up without end.
const QUEUE_LENGTH: usize = 256;
/// Older messages are history, not news: plugins do not see them.
const MAX_AGE_MS: u64 = 5 * 60 * 1000;
/// How far the server's clock may be behind ours before a message sent after
/// startup looks as if it was sent before it.
const CLOCK_SKEW_MS: u64 = 30 * 1000;
/// Event ids remembered so that no message is delivered twice.
const REMEMBERED_EVENTS: usize = 2048;

/// The id of the watch together plugin that ships with Diddy.
pub(crate) const WATCH_TOGETHER: &str = "watch-together";

/// The plugins that ship with Diddy, built by `cargo xtask plugins`.
fn builtins() -> Vec<Builtin> {
    let games = Builtin::new(
        include_bytes!("../../../assets/plugins/games.json"),
        #[cfg(not(target_family = "wasm"))]
        include_bytes!("../../../assets/plugins/games.wasm"),
        #[cfg(target_family = "wasm")]
        b"games",
    );
    let watch_together = Builtin::new(
        include_bytes!("../../../assets/plugins/watch-together.json"),
        #[cfg(not(target_family = "wasm"))]
        include_bytes!("../../../assets/plugins/watch-together.wasm"),
        #[cfg(target_family = "wasm")]
        b"watch-together",
    );
    [games, watch_together]
        .into_iter()
        .filter_map(|builtin| {
            builtin
                .inspect_err(|err| tracing::error!("a built-in plugin is broken: {err:#}"))
                .ok()
        })
        .collect()
}

/// The texts of the built-in plugins' manifests (`assets/plugins/*.json`), named here for
/// `cargo xtask i18n`; a test keeps the list complete. Resolutions such as "720p" are the same
/// in every language.
const _: &[&str] = &[
    t_mark!("Games"),
    t_mark!("Play games together in a call. Chips are for fun only."),
    t_mark!("Watch together"),
    t_mark!("Everybody in a call watches the same YouTube video in sync."),
    t_mark!("Skip segments with SponsorBlock"),
    t_mark!(
        "Community data from SponsorBlock (sponsor.ajay.app, by Ajay Ramachandran and contributors, CC BY-NC-SA 4.0). When you skip, the video jumps for everybody in the call."
    ),
    t_mark!("Your video volume"),
    t_mark!("Mute video"),
    t_mark!("Your video quality"),
    t_mark!("Auto"),
    t_mark!("Highest"),
];

/// A built-in plugin's texts in the interface language. Those of others stay as their authors
/// wrote them.
fn localized(mut summary: PluginSummary) -> PluginSummary {
    if !summary.built_in {
        return summary;
    }
    let translate = |text: &mut String| *text = diddy_i18n::text(text).to_owned();
    translate(&mut summary.name);
    translate(&mut summary.description);
    for setting in &mut summary.settings {
        translate(&mut setting.spec.label);
        translate(&mut setting.spec.description);
        if let SettingKind::Choice { options, .. } = &mut setting.spec.kind {
            for option in options {
                translate(&mut option.label);
            }
        }
    }
    summary
}

/// The plugins as the app names them.
fn summaries_of(manager: &PluginManager) -> Vec<PluginSummary> {
    manager.summaries().into_iter().map(localized).collect()
}

struct GlobalPlugins(Entity<Plugins>);

impl Global for GlobalPlugins {}

pub(crate) struct Plugins {
    manager: PluginManager,
    /// What the settings view shows.
    summaries: Vec<PluginSummary>,
    /// Why the settings view cannot say which plugins are on.
    state_problem: Option<String>,
    feed: MessageFeed,
    queue: async_channel::Sender<MessageEvent>,
    /// Unloads the plugins that nothing needs any more.
    release: Option<Task<()>>,
}

/// Loads the plugins in `root`. Call once, after [`AppState`] exists.
pub(crate) fn init(root: PathBuf, cx: &mut App) {
    let plugins = cx.new(|cx| Plugins::new(root, cx));
    cx.set_global(GlobalPlugins(plugins));
}

impl Plugins {
    fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, state, cx| {
            this.manager.set_user_id(match &state.read(cx).session {
                SessionState::LoggedIn { user_id, .. } => Some(user_id.clone()),
                _ => None,
            });
        })
        .detach();
        cx.subscribe(&state, |this, _, event: &CoreEvent, _| {
            if let CoreEvent::Timeline { room_id, update } = event {
                this.deliver(room_id, update);
            }
        })
        .detach();

        let manager = PluginManager::with_builtins(root, Limits::default(), builtins());
        let (queue, messages) = async_channel::bounded::<MessageEvent>(QUEUE_LENGTH);
        let running = manager.clone();
        cx.spawn(async move |this, cx| {
            let loading = running.clone();
            cx.background_spawn(async move { loading.activate() }).await;
            if this.update(cx, |this, cx| this.reload(cx)).is_err() {
                return;
            }
            while let Ok(message) = messages.recv().await {
                let manager = running.clone();
                let room_id = message.room_id.clone();
                let actions = cx
                    .background_spawn(async move { manager.dispatch_message(&message) })
                    .await;
                let alive = this.update(cx, |this, cx| {
                    perform(&room_id, actions, cx);
                    this.reload(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            summaries: summaries_of(&manager),
            state_problem: manager.state_problem(),
            manager,
            feed: MessageFeed::new(now_ms()),
            queue,
            release: None,
        }
    }

    pub(crate) fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalPlugins>().0.clone()
    }

    /// `None` before [`init`] ran.
    pub(crate) fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalPlugins>()
            .map(|plugins| plugins.0.clone())
    }

    pub(crate) fn manager(&self) -> &PluginManager {
        &self.manager
    }

    pub(crate) fn summary<'a>(id: &str, cx: &'a App) -> Option<&'a PluginSummary> {
        Self::try_global(cx)?
            .read(cx)
            .summaries()
            .iter()
            .find(|p| p.id == id)
    }

    pub(crate) fn summaries(&self) -> &[PluginSummary] {
        &self.summaries
    }

    pub(crate) fn state_problem(&self) -> Option<&str> {
        self.state_problem.as_deref()
    }

    /// Picks up changes to the plugins, e.g. one that crashed.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        if !self.manager.has_idle() {
            self.release = None;
        } else if self.release.is_none() {
            // Do not cancel and restart a running release timer on every
            // unrelated message event, or idle call plugins would never unload.
            let manager = self.manager.clone();
            let this = cx.weak_entity();
            self.release = Some(cx.spawn(async move |_, cx| {
                cx.background_executor().timer(RELEASE_AFTER).await;
                let released = cx
                    .background_spawn(async move {
                        manager.release_idle();
                        manager.has_idle()
                    })
                    .await;
                this.update(cx, |this, cx| {
                    this.release = None;
                    if released {
                        this.reload(cx);
                    }
                })
                .ok();
            }));
        }
        // Also after a change of language, which gives the built-in ones other names.
        let summaries = summaries_of(&self.manager);
        let state_problem = self.manager.state_problem();
        if summaries != self.summaries || state_problem != self.state_problem {
            self.summaries = summaries;
            self.state_problem = state_problem;
            cx.notify();
        }
    }

    fn deliver(&mut self, room_id: &str, update: &TimelineUpdate) {
        // The feed sees every update, so that enabling a plugin later does not
        // replay messages that had already arrived.
        let messages = self.feed.new_messages(room_id, update, now_ms());
        let anyone_reads = self
            .summaries
            .iter()
            .any(|p| p.enabled && p.permissions.contains(&Permission::ReadMessages));
        if !anyone_reads {
            return;
        }
        for message in messages {
            if self.queue.try_send(message).is_err() {
                tracing::warn!("plugins are too slow, skipping a message");
            }
        }
    }
}

/// Does what plugins asked for during a call about `room_id`.
pub(crate) fn perform(room_id: &str, actions: Vec<Action>, cx: &mut App) {
    for action in actions {
        match action.effect {
            Effect::SendMessage { room_id, body } => {
                tracing::debug!(plugin = %action.plugin_id, "sending a message for a plugin");
                send(room_id, body, cx);
            }
            Effect::Notify { title, body } => {
                // Not `notifications_allowed_in`: that also mutes the room on
                // screen, which is where the user just ran a command.
                let core = AppState::global(cx).read(cx).core().clone();
                if settings::get(cx).show_notifications && !core.is_dnd() {
                    let title = format!("{}: {title}", action.plugin_name);
                    desktop::show_notification(
                        &core.account_id(),
                        room_id.to_owned(),
                        title,
                        body,
                        desktop::Alert::default(),
                        cx,
                    );
                }
            }
            effect => crate::plugin_calls::perform(&action.plugin_id, effect, cx),
        }
    }
}

fn send(room_id: String, body: String, cx: &mut App) {
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .send_text(room_id, body);
    crate::spawn_request(cx, async move {
        if let Err(err) = request.await {
            tracing::warn!("sending a plugin's message failed: {err:#}");
        }
    })
    .detach();
}

/// Splits `/name args` if it has the form of a slash command.
fn parse_command(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    validate_command_name(name).then_some((name, args.trim()))
}

/// Whether [`run_command`] would take `text`.
pub(crate) fn has_command(text: &str, cx: &App) -> bool {
    parse_command(text).is_some_and(|(name, _)| {
        let plugins = Plugins::global(cx);
        plugins.read(cx).manager.has_command(name)
    })
}

/// Runs `text` as a slash command in `room_id` if a plugin registered it;
/// `None` means it is an ordinary message. The task resolves to the message to
/// show the user if the command failed.
pub(crate) fn run_command(
    text: &str,
    room_id: &str,
    cx: &mut App,
) -> Option<Task<Result<(), String>>> {
    let (name, args) = parse_command(text)?;
    let plugins = Plugins::global(cx);
    let manager = plugins.read(cx).manager.clone();
    if !manager.has_command(name) {
        return None;
    }
    let (name, args, text) = (name.to_owned(), args.to_owned(), text.to_owned());
    let room_id = room_id.to_owned();
    let call = {
        let room_id = room_id.clone();
        cx.background_spawn(async move { manager.run_command(&room_id, &name, &args) })
    };
    Some(cx.spawn(async move |cx| {
        let outcome = call.await;
        cx.update(|cx| {
            plugins.update(cx, |plugins, cx| plugins.reload(cx));
            let (actions, result) = match outcome {
                // Switched off since we asked: it is just a message then.
                CommandOutcome::Unknown => {
                    send(room_id.clone(), text, cx);
                    (Vec::new(), Ok(()))
                }
                CommandOutcome::Send { body, actions } => {
                    if !body.trim().is_empty() {
                        send(room_id.clone(), body, cx);
                    }
                    (actions, Ok(()))
                }
                CommandOutcome::Handled { actions } => (actions, Ok(())),
                CommandOutcome::Failed { message, actions } => (actions, Err(message)),
            };
            perform(&room_id, actions, cx);
            result
        })
    }))
}

use diddy_core::retention::now_ms;

/// Picks the messages that are news out of the timeline updates: sent
/// recently, accepted by the server and not delivered before. Opening a room,
/// loading history, edits and read receipts deliver nothing.
struct MessageFeed {
    started_ms: u64,
    seen: HashSet<String>,
    /// `seen` in the order of arrival, to forget the oldest.
    order: VecDeque<String>,
}

impl MessageFeed {
    fn new(started_ms: u64) -> Self {
        Self {
            started_ms,
            seen: HashSet::new(),
            order: VecDeque::new(),
        }
    }

    fn new_messages(
        &mut self,
        room_id: &str,
        update: &TimelineUpdate,
        now_ms: u64,
    ) -> Vec<MessageEvent> {
        let mut messages = Vec::new();
        match update {
            TimelineUpdate::Snapshot { items, .. } => self.remember_all(items),
            TimelineUpdate::Retention(_) => {}
            TimelineUpdate::Diffs(diffs) => {
                for diff in diffs {
                    match diff {
                        TimelineDiff::Append(items) => {
                            for item in items {
                                messages.extend(self.take(room_id, item, now_ms));
                            }
                        }
                        TimelineDiff::PushBack(item)
                        | TimelineDiff::Insert { item, .. }
                        | TimelineDiff::Set { item, .. } => {
                            messages.extend(self.take(room_id, item, now_ms));
                        }
                        TimelineDiff::Reset(items) => self.remember_all(items),
                        TimelineDiff::PushFront(item) => {
                            self.remember_all(std::slice::from_ref(item));
                        }
                        TimelineDiff::Clear
                        | TimelineDiff::PopFront
                        | TimelineDiff::PopBack
                        | TimelineDiff::Remove { .. }
                        | TimelineDiff::Truncate { .. } => {}
                    }
                }
            }
        }
        messages
    }

    fn remember_all(&mut self, items: &[TimelineItem]) {
        for item in items {
            if let ItemKind::Event(event) = &item.kind
                && let Some(id) = &event.event_id
            {
                self.remember(id);
            }
        }
    }

    /// Returns false if `id` was already known.
    fn remember(&mut self, id: &str) -> bool {
        if !self.seen.insert(id.to_owned()) {
            return false;
        }
        self.order.push_back(id.to_owned());
        if self.order.len() > REMEMBERED_EVENTS
            && let Some(oldest) = self.order.pop_front()
        {
            self.seen.remove(&oldest);
        }
        true
    }

    fn take(&mut self, room_id: &str, item: &TimelineItem, now_ms: u64) -> Option<MessageEvent> {
        let ItemKind::Event(event) = &item.kind else {
            return None;
        };
        let event_id = event.event_id.as_ref()?;
        // Undecrypted events are not remembered: they come again with text.
        let EventContent::Message { style, body, .. } = &event.content else {
            return None;
        };
        let recent = event.timestamp_ms.saturating_add(MAX_AGE_MS) >= now_ms
            && event.timestamp_ms.saturating_add(CLOCK_SKEW_MS) >= self.started_ms;
        if event.send_state != SendState::Sent || !recent || !self.remember(event_id) {
            return None;
        }
        Some(MessageEvent {
            room_id: room_id.to_owned(),
            event_id: Some(event_id.clone()),
            sender: event.sender.id.clone(),
            sender_name: event.sender.name.clone(),
            kind: match style {
                MessageStyle::Text => "text",
                MessageStyle::Notice => "notice",
                MessageStyle::Emote => "emote",
            }
            .to_owned(),
            body: body.clone(),
            timestamp_ms: event.timestamp_ms,
            is_own: event.is_own,
        })
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::{EventItem, UserRef};

    use super::*;

    const START: u64 = 1_000_000_000;

    fn item(id: Option<&str>, timestamp_ms: u64) -> TimelineItem {
        TimelineItem {
            id: id.unwrap_or("local").into(),
            kind: ItemKind::Event(EventItem {
                event_id: id.map(str::to_owned),
                transaction_id: None,
                sender: UserRef {
                    id: "@al:example.org".into(),
                    name: "Al".into(),
                    avatar_url: None,
                },
                timestamp_ms,
                is_own: false,
                send_state: SendState::Sent,
                read_receipts: Vec::new(),
                content: EventContent::Message {
                    style: MessageStyle::Emote,
                    body: "waves".into(),
                    formatted_html: None,
                    edited: false,
                },
                category: Default::default(),
                is_state: false,
                mentions_me: false,
                card: None,
                card_action: false,
                trust: None,
                turns_on_encryption: false,
                encrypted: false,
                relations: Default::default(),
            }),
        }
    }

    fn ids(feed: &mut MessageFeed, diffs: Vec<TimelineDiff>) -> Vec<String> {
        feed.new_messages("!r:x", &TimelineUpdate::Diffs(diffs), START + 1000)
            .into_iter()
            .filter_map(|m| m.event_id)
            .collect()
    }

    #[test]
    fn a_new_message_is_delivered_once() {
        let mut feed = MessageFeed::new(START);
        let update = TimelineUpdate::Diffs(vec![TimelineDiff::PushBack(item(Some("$a"), START))]);
        let messages = feed.new_messages("!r:x", &update, START);
        assert_eq!(
            messages,
            [MessageEvent {
                room_id: "!r:x".into(),
                event_id: Some("$a".into()),
                sender: "@al:example.org".into(),
                sender_name: "Al".into(),
                kind: "emote".into(),
                body: "waves".into(),
                timestamp_ms: START,
                is_own: false,
            }]
        );
        // A read receipt or an edit sets the same event again.
        let again = vec![TimelineDiff::Set {
            index: 0,
            item: item(Some("$a"), START),
        }];
        assert!(ids(&mut feed, again).is_empty());
    }

    #[test]
    fn opening_a_room_and_loading_history_deliver_nothing() {
        let mut feed = MessageFeed::new(START);
        let snapshot = TimelineUpdate::Snapshot {
            items: vec![item(Some("$a"), START)],
            around: false,
            read_up_to: None,
        };
        assert!(feed.new_messages("!r:x", &snapshot, START).is_empty());
        let diffs = vec![
            TimelineDiff::PushFront(item(Some("$b"), START)),
            TimelineDiff::Reset(vec![item(Some("$c"), START)]),
        ];
        assert!(ids(&mut feed, diffs).is_empty());
        // Later changes to those events are not news either.
        let diffs = ["$a", "$b", "$c"]
            .map(|id| TimelineDiff::PushBack(item(Some(id), START)))
            .to_vec();
        assert!(ids(&mut feed, diffs).is_empty());
    }

    #[test]
    fn old_messages_are_skipped() {
        let mut feed = MessageFeed::new(START);
        let diffs = vec![TimelineDiff::Append(vec![
            item(Some("$before-start"), START - CLOCK_SKEW_MS - 1),
            item(Some("$skewed"), START - CLOCK_SKEW_MS),
            item(Some("$new"), START),
        ])];
        assert_eq!(ids(&mut feed, diffs), ["$skewed", "$new"]);

        let late = TimelineUpdate::Diffs(vec![TimelineDiff::PushBack(item(Some("$stale"), START))]);
        assert!(
            feed.new_messages("!r:x", &late, START + MAX_AGE_MS + 1)
                .is_empty()
        );
    }

    #[test]
    fn a_local_echo_is_delivered_when_the_server_has_it() {
        let mut feed = MessageFeed::new(START);
        let echo = vec![TimelineDiff::PushBack(item(None, START))];
        assert!(ids(&mut feed, echo).is_empty());
        let sent = vec![TimelineDiff::Set {
            index: 0,
            item: item(Some("$a"), START),
        }];
        assert_eq!(ids(&mut feed, sent), ["$a"]);
    }

    #[test]
    fn only_the_latest_event_ids_are_remembered() {
        let mut feed = MessageFeed::new(START);
        for i in 0..=REMEMBERED_EVENTS {
            assert!(feed.remember(&i.to_string()));
        }
        assert_eq!(feed.seen.len(), REMEMBERED_EVENTS);
        assert!(feed.remember("0"), "the oldest was forgotten");
        assert!(!feed.remember(&REMEMBERED_EVENTS.to_string()));
    }

    #[test]
    fn slash_commands_are_split_into_name_and_arguments() {
        assert_eq!(parse_command("/shrug"), Some(("shrug", "")));
        assert_eq!(
            parse_command("/shrug  oh well "),
            Some(("shrug", "oh well"))
        );
        assert_eq!(parse_command("/shrug\nsecond"), Some(("shrug", "second")));
        for text in ["shrug", "/", "//shrug", "/Shrug", "/usr/bin", "/ shrug", ""] {
            assert_eq!(parse_command(text), None, "{text:?}");
        }
    }
}

/// Watch together's choices from settings files before they were the built-in plugin's
/// settings (#758), as values of its settings (`plugin.json`; the manifest checks them).
pub(crate) fn legacy_watch_settings(
    settings: &diddy_core::settings::Settings,
) -> Vec<(&'static str, diddy_plugins::SettingValue)> {
    use diddy_plugins::SettingValue;
    let mut values = Vec::new();
    if let Some(on) = settings.watch_together_sponsorblock {
        values.push(("sponsorblock", SettingValue::Toggle(on)));
    }
    if let Some(volume) = settings.watch_together_volume {
        values.push(("volume", SettingValue::Number(volume.clamp(0, 100))));
    }
    if let Some(muted) = settings.watch_together_muted {
        values.push(("muted", SettingValue::Toggle(muted)));
    }
    if let Some(quality) = &settings.watch_together_quality {
        values.push(("quality", SettingValue::Choice(quality.clone())));
    }
    values
}

#[cfg(test)]
mod localized_tests {
    use diddy_plugins::Manifest;
    use diddy_plugins::manager::PluginStatus;

    use super::*;

    /// Every text of a manifest that the app shows.
    fn texts_of(manifest: &Manifest) -> Vec<&str> {
        let mut texts = vec![manifest.name.as_str(), manifest.description.as_str()];
        for setting in &manifest.settings {
            texts.extend([setting.label.as_str(), setting.description.as_str()]);
            if let SettingKind::Choice { options, .. } = &setting.kind {
                texts.extend(options.iter().map(|option| option.label.as_str()));
            }
        }
        texts
    }

    /// "240p" and the like.
    fn is_resolution(text: &str) -> bool {
        text.strip_suffix('p')
            .is_some_and(|lines| lines.parse::<u32>().is_ok())
    }

    #[test]
    fn every_text_of_a_built_in_manifest_can_be_translated() {
        let known: HashSet<&str> = diddy_i18n::source()
            .entries
            .iter()
            .map(|(key, _)| key.text.as_str())
            .collect();
        let built_in = builtins();
        assert_eq!(built_in.len(), 2);
        for builtin in &built_in {
            for text in texts_of(&builtin.manifest) {
                assert!(
                    text.is_empty() || is_resolution(text) || known.contains(text),
                    "{}: name {text:?} with t_mark! and run `cargo xtask i18n`",
                    builtin.manifest.id
                );
            }
        }
    }

    #[test]
    fn only_built_in_plugins_are_translated() {
        let summary = PluginSummary {
            id: "other".into(),
            name: "Watch together".into(),
            version: "1.0.0".into(),
            author: "Somebody".into(),
            description: "Mute video".into(),
            permissions: Vec::new(),
            needs_consent: false,
            enabled: true,
            built_in: false,
            status: PluginStatus::Enabled,
            commands: Vec::new(),
            call_events: Vec::new(),
            hosts: Vec::new(),
            frame_hosts: Vec::new(),
            settings: Vec::new(),
        };
        assert_eq!(localized(summary.clone()), summary);
    }
}

#[cfg(test)]
mod legacy_tests {
    use diddy_core::settings::Settings;
    use diddy_plugins::SettingValue;

    use super::legacy_watch_settings;

    #[test]
    fn old_watch_together_choices_become_the_plugins_settings() {
        assert!(legacy_watch_settings(&Settings::default()).is_empty());
        let old = Settings {
            watch_together_sponsorblock: Some(true),
            watch_together_volume: Some(400),
            watch_together_muted: Some(false),
            watch_together_quality: Some("hd720".into()),
            ..Settings::default()
        };
        assert_eq!(
            legacy_watch_settings(&old),
            [
                ("sponsorblock", SettingValue::Toggle(true)),
                ("volume", SettingValue::Number(100)),
                ("muted", SettingValue::Toggle(false)),
                ("quality", SettingValue::Choice("hd720".into())),
            ]
        );
    }

    #[test]
    fn the_ids_are_the_manifests() {
        let manifest: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../assets/plugins/watch-together.json"
        ))
        .unwrap();
        let ids: Vec<&str> = manifest["settings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        for (id, _) in legacy_watch_settings(&Settings {
            watch_together_sponsorblock: Some(true),
            watch_together_volume: Some(1),
            watch_together_muted: Some(true),
            watch_together_quality: Some("auto".into()),
            ..Settings::default()
        }) {
            assert!(ids.contains(&id), "{id}");
        }
    }
}
