//! Sound, Silent or Off for each kind of message, as the previous client's
//! Settings → Notifications offers them: the actions of the account's
//! predefined push rules and of its keyword rules.
//!
//! "Sound" is `notify` with the `sound` tweak, "Silent" is `notify` alone and
//! "Off" no action at all. Mentions and keywords also set the `highlight`
//! tweak, so they keep counting as mentions on the badge.

use std::collections::HashMap;

use anyhow::{Context, Result};
use matrix_sdk::ruma::api::client::push::{set_pushrule_actions, set_pushrule_enabled};
use matrix_sdk::ruma::push::{
    Action, HighlightTweakValue, PredefinedContentRuleId, PredefinedOverrideRuleId,
    PredefinedUnderrideRuleId, RuleKind, Ruleset, SoundTweakValue, Tweak,
};

use crate::service::{Core, CoreFuture};

/// Which notifications a [`NotifyMode`] applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotifyTarget {
    DirectChats,
    DirectChatsEncrypted,
    Rooms,
    RoomsEncrypted,
    MentionUserId,
    ContainsDisplayName,
    ContainsUsername,
    MentionRoom,
    ContainsRoom,
}

impl NotifyTarget {
    pub const ALL: [Self; 9] = [
        Self::DirectChats,
        Self::DirectChatsEncrypted,
        Self::Rooms,
        Self::RoomsEncrypted,
        Self::MentionUserId,
        Self::ContainsDisplayName,
        Self::ContainsUsername,
        Self::MentionRoom,
        Self::ContainsRoom,
    ];

    /// The predefined push rule behind it. Three of them are deprecated since
    /// Matrix 1.7 in favour of `m.mentions` and some servers (Synapse among
    /// them) no longer have them, but the previous client offers them.
    #[allow(deprecated)]
    pub fn rule(self) -> (RuleKind, &'static str) {
        use PredefinedOverrideRuleId as Override;
        use PredefinedUnderrideRuleId as Underride;
        match self {
            Self::DirectChats => (RuleKind::Underride, Underride::RoomOneToOne.as_str()),
            Self::DirectChatsEncrypted => (
                RuleKind::Underride,
                Underride::EncryptedRoomOneToOne.as_str(),
            ),
            Self::Rooms => (RuleKind::Underride, Underride::Message.as_str()),
            Self::RoomsEncrypted => (RuleKind::Underride, Underride::Encrypted.as_str()),
            Self::MentionUserId => (RuleKind::Override, Override::IsUserMention.as_str()),
            Self::ContainsDisplayName => {
                (RuleKind::Override, Override::ContainsDisplayName.as_str())
            }
            Self::ContainsUsername => (
                RuleKind::Content,
                PredefinedContentRuleId::ContainsUserName.as_str(),
            ),
            Self::MentionRoom => (RuleKind::Override, Override::IsRoomMention.as_str()),
            Self::ContainsRoom => (RuleKind::Override, Override::RoomNotif.as_str()),
        }
    }

    /// What the previous client shows while the server has no rule for it:
    /// the spec's default actions.
    pub fn default_mode(self) -> NotifyMode {
        match self {
            Self::MentionRoom | Self::ContainsRoom => NotifyMode::Silent,
            _ => NotifyMode::Sound,
        }
    }

    /// Mentions highlight; plain messages do not.
    pub fn highlights(self) -> bool {
        !matches!(
            self,
            Self::DirectChats | Self::DirectChatsEncrypted | Self::Rooms | Self::RoomsEncrypted
        )
    }
}

/// How a kind of message notifies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyMode {
    Sound,
    /// Notifies without a sound.
    Silent,
    Off,
}

impl NotifyMode {
    /// In the order the switcher shows them.
    pub const ALL: [Self; 3] = [Self::Sound, Self::Silent, Self::Off];
}

/// The current mode of every target and of each keyword. A target whose rule
/// the server does not have shows its [`NotifyTarget::default_mode`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotifyModes {
    pub targets: HashMap<NotifyTarget, NotifyMode>,
    pub keywords: HashMap<String, NotifyMode>,
}

impl NotifyModes {
    pub fn get(&self, target: NotifyTarget) -> Option<NotifyMode> {
        self.targets.get(&target).copied()
    }

    pub fn keyword(&self, keyword: &str) -> Option<NotifyMode> {
        self.keywords.get(keyword).copied()
    }
}

/// The actions a rule gets for a mode, as the previous client writes them.
pub fn actions_for(mode: NotifyMode, highlight: bool) -> Vec<Action> {
    let mut actions = match mode {
        NotifyMode::Off => return Vec::new(),
        NotifyMode::Silent => vec![Action::Notify],
        NotifyMode::Sound => vec![
            Action::Notify,
            Action::SetTweak(Tweak::Sound(SoundTweakValue::Default)),
        ],
    };
    if highlight {
        actions.push(Action::SetTweak(Tweak::Highlight(HighlightTweakValue::Yes)));
    }
    actions
}

/// The mode a rule is in. A disabled rule does nothing, so it is off.
pub fn mode_of(enabled: bool, actions: &[Action]) -> NotifyMode {
    let notifies = actions
        .iter()
        .any(|action| matches!(action, Action::Notify));
    let sound = actions.iter().any(|action| action.sound().is_some());
    match (enabled, notifies, sound) {
        (true, true, true) => NotifyMode::Sound,
        (true, true, false) => NotifyMode::Silent,
        _ => NotifyMode::Off,
    }
}

/// The keyword rules: content rules the user added (Diddy, Element and the
/// previous client name them after their keyword).
fn keyword_rules(ruleset: &Ruleset) -> impl Iterator<Item = (&str, &str, bool, &[Action])> {
    ruleset
        .content
        .iter()
        .filter(|rule| !rule.default)
        .map(|rule| {
            (
                rule.pattern.as_str(),
                rule.rule_id.as_str(),
                rule.enabled,
                rule.actions.as_slice(),
            )
        })
}

/// Reads every mode from the account's push rules.
pub fn read_modes(ruleset: &Ruleset) -> NotifyModes {
    let mut modes = NotifyModes::default();
    for target in NotifyTarget::ALL {
        let (kind, rule_id) = target.rule();
        let mode = match ruleset.get(kind, rule_id) {
            Some(rule) => mode_of(rule.enabled(), rule.actions()),
            None => target.default_mode(),
        };
        modes.targets.insert(target, mode);
    }
    for (keyword, _, enabled, actions) in keyword_rules(ruleset) {
        let mode = mode_of(enabled, actions);
        // Two rules for one keyword: the louder one wins, as it would on a
        // message.
        let entry = modes.keywords.entry(keyword.to_owned()).or_insert(mode);
        if loudness(mode) > loudness(*entry) {
            *entry = mode;
        }
    }
    modes
}

/// How many rooms have a notification mode of their own: their `room` rules
/// and the `override` rules named after a room ID (what a muted room gets),
/// as the previous client's "Per-room overrides" counts them.
pub fn room_override_count(ruleset: &Ruleset) -> usize {
    ruleset.room.len()
        + ruleset
            .override_
            .iter()
            .filter(|rule| rule.rule_id.starts_with('!'))
            .count()
}

fn loudness(mode: NotifyMode) -> u8 {
    match mode {
        NotifyMode::Off => 0,
        NotifyMode::Silent => 1,
        NotifyMode::Sound => 2,
    }
}

/// What a change writes: new actions, and the rule enabled if it notifies.
#[derive(Clone, Debug)]
pub struct RuleChange {
    pub kind: RuleKind,
    pub rule_id: String,
    pub actions: Vec<Action>,
    /// A disabled rule has to be switched on for the mode to take effect.
    pub enable: bool,
}

/// The changes that put `target` into `mode`, or an error if the server does
/// not have its rule.
pub fn target_change(
    ruleset: &Ruleset,
    target: NotifyTarget,
    mode: NotifyMode,
) -> Result<RuleChange> {
    let (kind, rule_id) = target.rule();
    let rule = ruleset
        .get(kind.clone(), rule_id)
        .context("Your homeserver does not offer this setting.")?;
    Ok(RuleChange {
        kind,
        rule_id: rule_id.to_owned(),
        actions: actions_for(mode, target.highlights()),
        enable: mode != NotifyMode::Off && !rule.enabled(),
    })
}

/// The changes that put every rule of `keyword` into `mode`.
pub fn keyword_changes(ruleset: &Ruleset, keyword: &str, mode: NotifyMode) -> Vec<RuleChange> {
    keyword_rules(ruleset)
        .filter(|(pattern, ..)| *pattern == keyword)
        .map(|(_, rule_id, enabled, _)| RuleChange {
            kind: RuleKind::Content,
            rule_id: rule_id.to_owned(),
            actions: actions_for(mode, true),
            enable: mode != NotifyMode::Off && !enabled,
        })
        .collect()
}

impl Core {
    /// Sets how a kind of message notifies, silent mode included (#79).
    pub fn set_notify_mode(&self, target: NotifyTarget, mode: NotifyMode) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let settings = core.push_settings()?;
            let _write = core.notification_rules().writes.lock().await;
            let change = target_change(&settings.ruleset().await, target, mode)?;
            core.write_rule_changes(vec![change]).await
        })
    }

    /// Sets how messages with one of the user's keywords notify.
    pub fn set_keyword_notify_mode(&self, keyword: String, mode: NotifyMode) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let settings = core.push_settings()?;
            let _write = core.notification_rules().writes.lock().await;
            let changes = keyword_changes(&settings.ruleset().await, &keyword, mode);
            anyhow::ensure!(!changes.is_empty(), "This keyword is no longer there.");
            core.write_rule_changes(changes).await
        })
    }

    /// Sends the changes to the homeserver. The SDK's copy of the rules
    /// follows with the next sync, which reports the new modes.
    pub(crate) async fn write_rule_changes(&self, changes: Vec<RuleChange>) -> Result<()> {
        let client = self.client().await?;
        for change in changes {
            client
                .send(set_pushrule_actions::v3::Request::new(
                    change.kind.clone(),
                    change.rule_id.clone(),
                    change.actions,
                ))
                .await
                .context("Could not change the notification setting.")?;
            if change.enable {
                client
                    .send(set_pushrule_enabled::v3::Request::enable(
                        change.kind,
                        change.rule_id,
                    ))
                    .await
                    .context("Could not change the notification setting.")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::push::Ruleset;
    use matrix_sdk::ruma::user_id;

    use super::*;

    fn defaults() -> Ruleset {
        Ruleset::server_default(user_id!("@ava:example.org"))
    }

    fn json(actions: &[Action]) -> serde_json::Value {
        serde_json::to_value(actions).unwrap()
    }

    #[test]
    fn room_overrides_count_room_rules_and_room_override_rules() {
        use matrix_sdk::ruma::push::{ConditionalPushRuleInit, NewPushRule, NewSimplePushRule};
        use matrix_sdk::ruma::room_id;

        let mut ruleset = defaults();
        assert_eq!(room_override_count(&ruleset), 0);
        ruleset
            .insert(
                NewPushRule::Room(NewSimplePushRule::new(
                    room_id!("!a:example.org").to_owned(),
                    vec![Action::Notify],
                )),
                None,
                None,
            )
            .unwrap();
        ruleset.override_.insert(
            ConditionalPushRuleInit {
                actions: vec![],
                default: false,
                enabled: true,
                rule_id: "!b:example.org".into(),
                conditions: vec![],
            }
            .into(),
        );
        ruleset.override_.insert(
            ConditionalPushRuleInit {
                actions: vec![],
                default: false,
                enabled: true,
                rule_id: "some.other.rule".into(),
                conditions: vec![],
            }
            .into(),
        );
        assert_eq!(room_override_count(&ruleset), 2);
    }

    #[test]
    fn modes_write_the_previous_clients_actions() {
        use serde_json::json;
        assert_eq!(json(&actions_for(NotifyMode::Off, true)), json!([]));
        assert_eq!(
            json(&actions_for(NotifyMode::Silent, false)),
            json!(["notify"])
        );
        assert_eq!(
            json(&actions_for(NotifyMode::Sound, false)),
            json!(["notify", {"set_tweak": "sound", "value": "default"}])
        );
        assert_eq!(
            json(&actions_for(NotifyMode::Sound, true)),
            json!([
                "notify",
                {"set_tweak": "sound", "value": "default"},
                {"set_tweak": "highlight"}
            ])
        );
    }

    #[test]
    fn modes_read_back_from_their_actions() {
        for mode in NotifyMode::ALL {
            for highlight in [false, true] {
                assert_eq!(mode_of(true, &actions_for(mode, highlight)), mode);
            }
        }
        // A disabled rule notifies about nothing.
        assert_eq!(
            mode_of(false, &actions_for(NotifyMode::Sound, false)),
            NotifyMode::Off
        );
    }

    #[test]
    fn server_defaults_read_as_the_previous_client_shows_them() {
        let modes = read_modes(&defaults());
        assert_eq!(
            modes.get(NotifyTarget::DirectChats),
            Some(NotifyMode::Sound)
        );
        assert_eq!(modes.get(NotifyTarget::Rooms), Some(NotifyMode::Silent));
        assert_eq!(
            modes.get(NotifyTarget::MentionUserId),
            Some(NotifyMode::Sound)
        );
        assert_eq!(
            modes.get(NotifyTarget::MentionRoom),
            Some(NotifyMode::Silent)
        );
        assert!(modes.keywords.is_empty());
    }

    #[test]
    fn rules_the_server_dropped_read_as_their_defaults() {
        let modes = read_modes(&Ruleset::new());
        assert_eq!(
            modes.get(NotifyTarget::ContainsDisplayName),
            Some(NotifyMode::Sound)
        );
        assert_eq!(
            modes.get(NotifyTarget::ContainsRoom),
            Some(NotifyMode::Silent)
        );
        assert!(
            target_change(&Ruleset::new(), NotifyTarget::ContainsRoom, NotifyMode::Off).is_err()
        );
    }

    #[test]
    fn a_change_enables_a_disabled_rule_only_when_it_notifies() {
        let mut ruleset = defaults();
        let (kind, rule_id) = NotifyTarget::MentionRoom.rule();
        ruleset.set_enabled(kind, rule_id, false).unwrap();
        let silent =
            target_change(&ruleset, NotifyTarget::MentionRoom, NotifyMode::Silent).unwrap();
        assert!(silent.enable);
        assert_eq!(silent.rule_id, ".m.rule.is_room_mention");
        let off = target_change(&ruleset, NotifyTarget::MentionRoom, NotifyMode::Off).unwrap();
        assert!(!off.enable);
        assert!(off.actions.is_empty());
    }

    #[test]
    fn keywords_change_every_rule_with_their_pattern() {
        let mut ruleset = defaults();
        for (id, pattern) in [
            ("deploy", "deploy"),
            ("deploy2", "deploy"),
            ("lunch", "lunch"),
        ] {
            ruleset
                .content
                .insert(matrix_sdk::ruma::push::PatternedPushRule::from(
                    matrix_sdk::ruma::push::PatternedPushRuleInit {
                        actions: actions_for(NotifyMode::Silent, true),
                        default: false,
                        enabled: true,
                        rule_id: id.to_owned(),
                        pattern: pattern.to_owned(),
                    },
                ));
        }
        let changes = keyword_changes(&ruleset, "deploy", NotifyMode::Sound);
        let ids: Vec<_> = changes.iter().map(|c| c.rule_id.as_str()).collect();
        assert_eq!(ids, ["deploy", "deploy2"]);
        assert!(changes.iter().all(|c| c.kind == RuleKind::Content));
        assert_eq!(
            read_modes(&ruleset).keyword("lunch"),
            Some(NotifyMode::Silent)
        );
        assert!(keyword_changes(&ruleset, "missing", NotifyMode::Off).is_empty());
    }
}
