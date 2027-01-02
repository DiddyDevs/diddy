//! Warnings about who a message in an encrypted room really comes from: the
//! SDK's lax shield as plain data, which of them are drawn, and their words.
//!
//! The SDK calls every message without encryption "sent in clear" if the room
//! is encrypted now, also those from before encryption was turned on. Which of
//! the two it is, is decided by what is certain, in this order:
//!
//! 1. The place in the list ([`warning_at`]). Above the line that turned
//!    encryption on: from before, no warning. Below that line or below an
//!    encrypted message: sent in clear.
//! 2. The place in the room's main timeline ([`places`]), for a thread or the
//!    view around a linked message, which have only a part of the history. The
//!    main timeline has everything from some point up to now, so a message in
//!    it with no such line below was sent in clear.
//! 3. The time ([`sent_by_time`]), which the sender's server picks. It counts
//!    only against the message: one that claims to be from after the room was
//!    encrypted was sent in clear. One that claims to be older may be, or may
//!    be backdated, so it gets a grey warning that says so, without a mark.
//!
//! A message shown away from its timeline (a quote of one that is not loaded, a
//! pin, a search result, the last message in the room list, …) has only its
//! time ([`of_event`]).

pub(crate) mod refresh;

use std::collections::HashMap;

use diddy_i18n::t;
use matrix_sdk::Room;
use matrix_sdk::deserialized_responses::{EncryptionInfo, SyncOrStrippedState, TimelineEvent};
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedUserId};
use matrix_sdk_ui::timeline::{
    TimelineEventShieldState as Shield, TimelineEventShieldStateCode as Code,
};
use serde_json::Value;

use crate::timeline::{EventContent, EventItem, ItemKind, TimelineItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrustSeverity {
    /// Something is wrong with this message.
    Red,
    /// Nothing is known to be wrong, but nothing can be checked either.
    Grey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrustReason {
    AuthenticityNotGuaranteed,
    UnknownDevice,
    UnsignedDevice,
    UnverifiedIdentity,
    VerificationViolation,
    MismatchedSender,
    SentInClear,
    /// Not encrypted, and nothing tells whether the room was at that time.
    MaybeBeforeEncryption,
}

impl TrustReason {
    pub fn text(self) -> &'static str {
        match self {
            Self::AuthenticityNotGuaranteed => t!(
                "Who sent this can't be confirmed on this device, for example because the key came from your backup"
            ),
            Self::UnknownDevice => {
                t!("Sent from an unknown or deleted device, so the sender can't be checked")
            }
            Self::UnsignedDevice => t!("Sent from a device its owner has not verified"),
            Self::UnverifiedIdentity => t!("Sent by someone you have not verified"),
            Self::VerificationViolation => {
                t!("The sender's identity changed after you verified them")
            }
            Self::MismatchedSender => t!(
                "The sender does not match the device that encrypted this message, so it may be forged"
            ),
            Self::SentInClear => t!("Not encrypted, although this room is"),
            Self::MaybeBeforeEncryption => t!(
                "Not encrypted. It may be from before this room was encrypted, which can't be checked here"
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TrustWarning {
    pub severity: TrustSeverity,
    pub reason: TrustReason,
}

impl TrustWarning {
    /// Whether the message itself carries a mark. A grey warning is what every
    /// message restored from key backup gets, so a mark would cover whole
    /// histories and teach people to ignore the red ones. Element Web draws a
    /// grey padlock on each; we only explain it in the message's menu.
    pub fn marks_message(self) -> bool {
        self.severity == TrustSeverity::Red
    }
}

/// The warning for a message with `shield`. The severity is the SDK's.
pub(crate) fn warning(
    shield: Shield,
    is_state: bool,
    content: &EventContent,
) -> Option<TrustWarning> {
    // State events are never encrypted, so "sent in clear" would be wrong for
    // them (the SDK does not exempt them), and a deleted or unreadable message
    // has nothing left to vouch for.
    let exempt = is_state
        || matches!(
            content,
            EventContent::State(_)
                | EventContent::Redacted { .. }
                | EventContent::UnableToDecrypt { .. }
        );
    if exempt { None } else { of_shield(shield) }
}

/// The warning for what the SDK says about how a message was encrypted. Lax
/// mode: none for people we never tried to verify.
pub(crate) fn of_encryption(info: &EncryptionInfo) -> Option<TrustWarning> {
    of_shield(info.verification_state.to_shield_state_lax().into())
}

pub(crate) fn of_shield(shield: Shield) -> Option<TrustWarning> {
    let (severity, code) = match shield {
        Shield::Red { code } => (TrustSeverity::Red, code),
        Shield::Grey { code } => (TrustSeverity::Grey, code),
        Shield::None => return None,
    };
    let reason = match code {
        Code::AuthenticityNotGuaranteed => TrustReason::AuthenticityNotGuaranteed,
        Code::UnknownDevice => TrustReason::UnknownDevice,
        Code::UnsignedDevice => TrustReason::UnsignedDevice,
        Code::UnverifiedIdentity => TrustReason::UnverifiedIdentity,
        Code::VerificationViolation => TrustReason::VerificationViolation,
        Code::MismatchedSender => TrustReason::MismatchedSender,
        Code::SentInClear => TrustReason::SentInClear,
    };
    Some(TrustWarning { severity, reason })
}

/// How a message came, read from the event alone.
#[derive(Debug, PartialEq, Eq)]
enum Came {
    Encrypted {
        warning: Option<TrustWarning>,
        session: Option<String>,
        sender: OwnedUserId,
    },
    Clear {
        sent_ms: u64,
    },
    /// It is never encrypted, or there is nothing left to vouch for; see
    /// [`warning`].
    Exempt,
}

impl Came {
    fn of(event: &TimelineEvent) -> Self {
        let raw = event.raw();
        let redacted = matches!(
            raw.get_field::<Value>("unsigned"),
            Ok(Some(unsigned)) if unsigned.get("redacted_because").is_some()
        );
        if redacted || event.kind.is_utd() {
            return Self::Exempt;
        }
        if let Some(info) = event.encryption_info() {
            return Self::Encrypted {
                warning: of_encryption(info),
                session: info.session_id().map(ToOwned::to_owned),
                sender: info.sender.clone(),
            };
        }
        let is_state = matches!(raw.get_field::<Value>("state_key"), Ok(Some(_)));
        let kind = raw.get_field::<String>("type").ok().flatten();
        // Without the key an encrypted event can come as if it were clear.
        let never_clear = ["m.room.encrypted", "m.reaction", "m.room.redaction"];
        match raw.get_field("origin_server_ts") {
            Ok(Some(sent_ms))
                if !is_state && kind.is_some_and(|kind| !never_clear.contains(&&*kind)) =>
            {
                Self::Clear { sent_ms }
            }
            _ => Self::Exempt,
        }
    }
}

/// What is known about the warning of a message outside of a timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Known {
    /// The SDK may say something else about the room key by now.
    Marked(refresh::Key),
    Fixed(Option<TrustWarning>),
}

/// The warning of a message without encryption, by its time alone.
pub(crate) async fn of_clear(room: &Room, sent_ms: u64) -> Option<TrustWarning> {
    if !room.encryption_state().is_encrypted() {
        return None;
    }
    clear_warning(sent_by_time(sent_ms, encrypted_since(room).await))
}

/// What `event` tells about its warning. Of its surroundings nothing is known,
/// so a message without encryption is judged by its time.
pub(crate) async fn known(room: &Room, event: &TimelineEvent) -> Known {
    match Came::of(event) {
        Came::Encrypted {
            warning: Some(came_with),
            session: Some(session),
            sender,
        } if came_with.marks_message() => Known::Marked(refresh::Key {
            sender,
            session,
            came_with,
        }),
        Came::Encrypted { warning, .. } => Known::Fixed(warning),
        Came::Clear { sent_ms } => Known::Fixed(of_clear(room, sent_ms).await),
        Came::Exempt => Known::Fixed(None),
    }
}

impl Known {
    /// The warning by now.
    pub(crate) async fn ask(&self, room: &Room) -> Option<TrustWarning> {
        match self {
            Self::Marked(key) => refresh::ask(room, key).await.unwrap_or(Some(key.came_with)),
            Self::Fixed(warning) => *warning,
        }
    }
}

/// The warning of a message outside of a timeline.
pub(crate) async fn of_event(room: &Room, event: &TimelineEvent) -> Option<TrustWarning> {
    known(room, event).await.ask(room).await
}

/// Whether `shield` is the SDK's "sent in clear".
pub(crate) fn is_clear(shield: Shield) -> bool {
    matches!(
        shield,
        Shield::Red {
            code: Code::SentInClear
        }
    )
}

/// What is known about when a message without encryption was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    BeforeEncryption,
    SinceEncryption,
    Unknown,
}

/// The warning for a message without encryption in a room that is encrypted.
pub(crate) fn clear_warning(sent: Sent) -> Option<TrustWarning> {
    let (severity, reason) = match sent {
        Sent::BeforeEncryption => return None,
        Sent::SinceEncryption => (TrustSeverity::Red, TrustReason::SentInClear),
        Sent::Unknown => (TrustSeverity::Grey, TrustReason::MaybeBeforeEncryption),
    };
    Some(TrustWarning { severity, reason })
}

/// The warning of a message that came after an encrypted one: without
/// encryption it was sent in clear, whatever time it claims.
pub(crate) fn after_encrypted(warning: TrustWarning) -> TrustWarning {
    match warning.reason {
        TrustReason::MaybeBeforeEncryption => {
            clear_warning(Sent::SinceEncryption).unwrap_or(warning)
        }
        _ => warning,
    }
}

/// When the messages of the room's main timeline were sent, by their place.
/// `newest_first` has the event ID and whether the event turned encryption on.
/// A message that is not in the result is not loaded there, which says nothing
/// about its age.
pub(crate) fn places<'a>(
    newest_first: impl IntoIterator<Item = (&'a EventId, bool)>,
) -> HashMap<OwnedEventId, Sent> {
    let mut sent = Sent::SinceEncryption;
    newest_first
        .into_iter()
        .map(|(id, turns_on_encryption)| {
            if turns_on_encryption {
                sent = Sent::BeforeEncryption;
            }
            (id.to_owned(), sent)
        })
        .collect()
}

/// When a message was sent, by its time alone. Nobody gains from dating a
/// message too late: that only earns it the mark.
pub(crate) fn sent_by_time(sent_ms: u64, encrypted_since_ms: Option<u64>) -> Sent {
    match encrypted_since_ms {
        Some(since) if sent_ms >= since => Sent::SinceEncryption,
        _ => Sent::Unknown,
    }
}

/// The time of the event the room's encryption settings come from. That is the
/// last change of them, so it can be later than the first encrypted message,
/// but never earlier.
pub(crate) async fn encrypted_since(room: &Room) -> Option<u64> {
    let event = room
        .get_state_event_static::<RoomEncryptionEventContent>()
        .await
        .ok()??;
    match event.deserialize().ok()? {
        SyncOrStrippedState::Sync(event) => Some(u64::from(event.origin_server_ts().0)),
        SyncOrStrippedState::Stripped(_) => None,
    }
}

/// The warning of the message at `ix` of a timeline, after what its place in
/// `items` says about a message without encryption.
///
/// This reads through `items`. What draws many rows keeps
/// [`EncryptionPlaces`] of them instead.
pub fn warning_at(items: &[TimelineItem], ix: usize) -> Option<TrustWarning> {
    let any = |items: &[TimelineItem], is: fn(&EventItem) -> bool| {
        items
            .iter()
            .any(|item| matches!(&item.kind, ItemKind::Event(event) if is(event)))
    };
    warning_by_place(
        items,
        ix,
        || any(&items[ix + 1..], |e| e.turns_on_encryption),
        || any(&items[..ix], |e| e.turns_on_encryption || e.encrypted),
    )
}

/// Where a list of items turns encryption on, so that the warning of a row is
/// found without reading through the list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncryptionPlaces {
    /// The last row that turns encryption on.
    last_turned_on: Option<usize>,
    /// The first row that is encrypted or turns encryption on.
    first_protected: Option<usize>,
}

impl EncryptionPlaces {
    /// Takes note of the event at `ix`. Rows are read from the top down.
    pub fn read(&mut self, ix: usize, turns_on_encryption: bool, encrypted: bool) {
        if turns_on_encryption {
            self.last_turned_on = Some(ix);
        }
        if (turns_on_encryption || encrypted) && self.first_protected.is_none() {
            self.first_protected = Some(ix);
        }
    }

    /// Drops what was found at `start` or below, which is to be read again. Of
    /// the rows that turn encryption on only the last is kept: if one no longer
    /// does, the whole list has to be read again.
    pub fn forget_from(&mut self, start: usize) {
        self.last_turned_on = self.last_turned_on.filter(|&at| at < start);
        self.first_protected = self.first_protected.filter(|&at| at < start);
    }

    /// [`warning_at`] for a list whose events were all read into `self`.
    pub fn warning_at(&self, items: &[TimelineItem], ix: usize) -> Option<TrustWarning> {
        warning_by_place(
            items,
            ix,
            || self.last_turned_on.is_some_and(|at| at > ix),
            || self.first_protected.is_some_and(|at| at < ix),
        )
    }
}

/// [`warning_at`], with the two questions about the list answered by the caller.
fn warning_by_place(
    items: &[TimelineItem],
    ix: usize,
    turned_on_below: impl FnOnce() -> bool,
    protected_above: impl FnOnce() -> bool,
) -> Option<TrustWarning> {
    let ItemKind::Event(shown) = &items.get(ix)?.kind else {
        return None;
    };
    let warning = shown.trust?;
    if !matches!(
        warning.reason,
        TrustReason::SentInClear | TrustReason::MaybeBeforeEncryption
    ) {
        return Some(warning);
    }
    if turned_on_below() {
        return clear_warning(Sent::BeforeEncryption);
    }
    if protected_above() {
        return clear_warning(Sent::SinceEncryption);
    }
    Some(warning)
}

#[cfg(test)]
pub(crate) mod server_tests;

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::serde::Raw;

    use super::*;
    use crate::state_text;

    const CODES: [(Code, TrustReason); 7] = [
        (
            Code::AuthenticityNotGuaranteed,
            TrustReason::AuthenticityNotGuaranteed,
        ),
        (Code::UnknownDevice, TrustReason::UnknownDevice),
        (Code::UnsignedDevice, TrustReason::UnsignedDevice),
        (Code::UnverifiedIdentity, TrustReason::UnverifiedIdentity),
        (
            Code::VerificationViolation,
            TrustReason::VerificationViolation,
        ),
        (Code::MismatchedSender, TrustReason::MismatchedSender),
        (Code::SentInClear, TrustReason::SentInClear),
    ];

    fn text() -> EventContent {
        EventContent::Unsupported
    }

    #[test]
    fn only_messages_that_should_be_encrypted_count_as_clear() {
        let came = |kind: &str, extra: (&str, Value)| {
            let mut event = serde_json::json!({
                "type": kind,
                "event_id": "$a",
                "sender": "@a:x",
                "origin_server_ts": 5,
                "content": {},
            });
            event[extra.0] = extra.1;
            let raw = Raw::new(&event).unwrap().cast_unchecked();
            Came::of(&TimelineEvent::from_plaintext(raw))
        };
        let nothing = || ("unsigned", serde_json::json!({}));
        let clear = Came::Clear { sent_ms: 5 };
        assert_eq!(came("m.room.message", nothing()), clear);
        assert_eq!(came("m.poll.start", nothing()), clear);
        for kind in ["m.room.encrypted", "m.reaction", "m.room.redaction"] {
            assert_eq!(came(kind, nothing()), Came::Exempt, "{kind}");
        }
        let state = ("state_key", Value::from(""));
        assert_eq!(came("m.room.name", state), Came::Exempt);
        let deleted = ("unsigned", serde_json::json!({ "redacted_because": {} }));
        assert_eq!(came("m.room.message", deleted), Came::Exempt);
    }

    #[test]
    fn every_code_keeps_the_sdks_severity_and_only_red_marks() {
        for (code, reason) in CODES {
            for (shield, severity) in [
                (Shield::Red { code }, TrustSeverity::Red),
                (Shield::Grey { code }, TrustSeverity::Grey),
            ] {
                let got = warning(shield, false, &text()).expect("a warning");
                assert_eq!(got, TrustWarning { severity, reason });
                assert_eq!(got.marks_message(), severity == TrustSeverity::Red);
            }
        }
        assert_eq!(warning(Shield::None, false, &text()), None);
    }

    #[test]
    fn every_reason_has_its_own_words() {
        let words: std::collections::HashSet<_> = CODES
            .iter()
            .map(|(_, reason)| reason.text())
            .chain([TrustReason::MaybeBeforeEncryption.text()])
            .collect();
        assert_eq!(words.len(), CODES.len() + 1);
        assert!(words.iter().all(|w| !w.is_empty()));
    }

    #[test]
    fn state_events_and_messages_without_content_get_none() {
        let shield = Shield::Red {
            code: Code::SentInClear,
        };
        assert_eq!(warning(shield, true, &text()), None);
        for content in [
            EventContent::State(state_text::call_started("x")),
            EventContent::Redacted { reason: None },
            EventContent::UnableToDecrypt {
                why: crate::timeline::Undecryptable::WaitingForKey,
            },
        ] {
            assert_eq!(warning(shield, false, &content), None, "{content:?}");
        }
    }

    /// What stands in a list, oldest first.
    #[derive(Clone, Copy)]
    enum Row {
        /// A message without encryption, and what its core knows of its age.
        Clear(Sent),
        Encrypted,
        /// An encrypted message with something else wrong.
        Forged,
        TurnsOn,
    }

    fn item(row: Row) -> TimelineItem {
        TimelineItem {
            id: String::new(),
            kind: ItemKind::Event(crate::EventItem {
                event_id: None,
                transaction_id: None,
                sender: crate::UserRef {
                    id: "@a:x".into(),
                    name: "a".into(),
                    avatar_url: None,
                },
                timestamp_ms: 0,
                is_own: false,
                send_state: crate::SendState::Sent,
                read_receipts: Vec::new(),
                content: text(),
                category: Default::default(),
                is_state: false,
                mentions_me: false,
                card: None,
                card_action: false,
                trust: match row {
                    Row::Clear(sent) => clear_warning(sent),
                    Row::Forged => Some(TrustWarning {
                        severity: TrustSeverity::Red,
                        reason: TrustReason::MismatchedSender,
                    }),
                    Row::Encrypted | Row::TurnsOn => None,
                },
                turns_on_encryption: matches!(row, Row::TurnsOn),
                encrypted: matches!(row, Row::Encrypted | Row::Forged),
                relations: Default::default(),
            }),
        }
    }

    fn reasons(rows: &[Row]) -> Vec<Option<TrustReason>> {
        let items: Vec<_> = rows.iter().copied().map(item).collect();
        let mut places = EncryptionPlaces::default();
        for (ix, item) in items.iter().enumerate() {
            if let ItemKind::Event(event) = &item.kind {
                places.read(ix, event.turns_on_encryption, event.encrypted);
            }
        }
        assert_eq!(warning_at(&items, items.len()), None);
        assert_eq!(places.warning_at(&items, items.len()), None);
        (0..items.len())
            .map(|ix| {
                let warning = warning_at(&items, ix);
                assert_eq!(places.warning_at(&items, ix), warning, "row {ix}");
                warning.map(|warning| warning.reason)
            })
            .collect()
    }

    const CLEAR: Option<TrustReason> = Some(TrustReason::SentInClear);
    const MAYBE: Option<TrustReason> = Some(TrustReason::MaybeBeforeEncryption);
    const FORGED: Option<TrustReason> = Some(TrustReason::MismatchedSender);

    #[test]
    fn messages_from_before_encryption_are_not_called_sent_in_clear() {
        use Row::{Clear, Forged, TurnsOn};
        use Sent::SinceEncryption;
        assert_eq!(
            reasons(&[
                Clear(SinceEncryption),
                Forged,
                TurnsOn,
                Clear(SinceEncryption)
            ]),
            [None, FORGED, None, CLEAR]
        );
        // The main timeline without that line: everything here came after it.
        assert_eq!(reasons(&[Clear(SinceEncryption)]), [CLEAR]);
    }

    #[test]
    fn a_part_of_the_history_marks_only_what_is_certain() {
        use Row::{Clear, Encrypted, TurnsOn};
        use Sent::Unknown;
        // A thread from before encryption that went on after it: what stands
        // below an encrypted reply is certain, whatever time it claims.
        assert_eq!(
            reasons(&[Clear(Unknown), Clear(Unknown), Encrypted, Clear(Unknown)]),
            [MAYBE, MAYBE, None, CLEAR]
        );
        assert_eq!(
            reasons(&[Clear(Unknown), TurnsOn, Clear(Unknown)]),
            [None, None, CLEAR]
        );
        // An encrypted message below says nothing: it may be years younger.
        assert_eq!(reasons(&[Clear(Unknown), Encrypted]), [MAYBE, None]);
        assert!(!clear_warning(Unknown).unwrap().marks_message());
    }

    #[test]
    fn the_places_of_a_list_answer_like_a_search_through_it() {
        use Row::{Clear, Encrypted, Forged, TurnsOn};
        use Sent::{SinceEncryption, Unknown};
        let kinds = [
            Clear(Unknown),
            Clear(SinceEncryption),
            Encrypted,
            Forged,
            TurnsOn,
        ];
        // Every list of up to five rows; `reasons` compares the two.
        for len in 0..=5u32 {
            for mut list in 0..kinds.len().pow(len) {
                let rows: Vec<_> = (0..len)
                    .map(|_| {
                        let row = kinds[list % kinds.len()];
                        list /= kinds.len();
                        row
                    })
                    .collect();
                reasons(&rows);
            }
        }
    }

    #[test]
    fn a_reply_to_an_encrypted_message_can_not_claim_to_be_older() {
        let warning = |sent| after_encrypted(clear_warning(sent).unwrap()).reason;
        assert_eq!(warning(Sent::Unknown), TrustReason::SentInClear);
        assert_eq!(warning(Sent::SinceEncryption), TrustReason::SentInClear);
        let unsigned = TrustWarning {
            severity: TrustSeverity::Red,
            reason: TrustReason::UnsignedDevice,
        };
        assert_eq!(after_encrypted(unsigned), unsigned);
    }

    #[test]
    fn the_main_timeline_tells_the_age_of_the_messages_it_has() {
        let [old, on, new, other] =
            ["$old:x", "$on:x", "$new:x", "$other:x"].map(|id| EventId::parse(id).unwrap());
        let all = places([(&*new, false), (&*on, true), (&*old, false)]);
        assert_eq!(all[&new], Sent::SinceEncryption);
        assert_eq!(all[&old], Sent::BeforeEncryption);
        // Not loaded there: that alone does not make it old.
        assert_eq!(all.get(&other), None);
        // Without the line everything loaded came after it.
        assert_eq!(places([(&*old, false)])[&old], Sent::SinceEncryption);
    }

    #[test]
    fn the_time_counts_only_against_a_message() {
        assert_eq!(sent_by_time(20, Some(20)), Sent::SinceEncryption);
        assert_eq!(sent_by_time(21, Some(20)), Sent::SinceEncryption);
        assert_eq!(sent_by_time(19, Some(20)), Sent::Unknown);
        assert_eq!(sent_by_time(19, None), Sent::Unknown);
    }
}
