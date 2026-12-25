//! Marks that follow a verification while the room is open.
//!
//! The SDK works out who a message comes from when it decrypts it, and keeps
//! that with the message, in its store too. It looks again when a device of
//! the sender is new or changed, but only at the messages in the room's own
//! timeline and in threads. Two things pass it by: a change of the identity
//! alone (verified again, or its verification withdrawn), and the messages it
//! only has around a linked one. It does tell what it thinks of a room key by
//! now, so the open timeline asks for that: when a message with a mark comes
//! in, and again when something changed about who sent it.
//!
//! Only messages with a mark are asked about. The SDK never trusts a room key
//! less than before (`SenderData::compare_trust_level`), so a message without
//! a mark keeps having none: what a person sends after their identity changed
//! has new room keys, and those have the mark from the start.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::{Stream, StreamExt as _, stream};
use matrix_sdk::ruma::{OwnedUserId, UserId};
use matrix_sdk::{Client, Room};

use super::TrustWarning;

/// What the messages with the same warning have in common: the SDK says the
/// same about all of them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    pub(crate) sender: OwnedUserId,
    /// The room key the message was encrypted with.
    pub(crate) session: String,
    /// The warning the message came with.
    pub(crate) came_with: TrustWarning,
}

/// Whose devices or identity changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Changed {
    Users(BTreeSet<OwnedUserId>),
    Everyone,
}

impl Changed {
    /// Whom others trust hangs on their own identity: once `own` changes,
    /// everyone may be verified or not.
    fn by<'a>(own: &UserId, users: impl IntoIterator<Item = &'a OwnedUserId>) -> Option<Self> {
        let users: BTreeSet<_> = users.into_iter().cloned().collect();
        if users.is_empty() {
            None
        } else if users.contains(own) {
            Some(Self::Everyone)
        } else {
            Some(Self::Users(users))
        }
    }

    /// Whether the SDK may say something else about `key` now.
    pub(crate) fn concerns(&self, key: &Key) -> bool {
        match self {
            Self::Users(users) => users.contains(&key.sender),
            Self::Everyone => true,
        }
    }
}

/// The marks of one open timeline: what the SDK said last about each of them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Marks(BTreeMap<Key, Option<TrustWarning>>);

impl Marks {
    /// Which of the `keys` that came in have to be asked about.
    pub(crate) fn unknown(&self, keys: impl IntoIterator<Item = Key>) -> BTreeSet<Key> {
        keys.into_iter()
            .filter(|key| !self.0.contains_key(key))
            .collect()
    }

    /// Which of the known keys have to be asked about again.
    pub(crate) fn concerned(&self, changed: &Changed) -> BTreeSet<Key> {
        let concerned = self.0.keys().filter(|key| changed.concerns(key));
        concerned.cloned().collect()
    }

    /// Takes down what the SDK says. Returns whether the messages of `key`
    /// have to be drawn again.
    pub(crate) fn note(&mut self, key: &Key, says: Option<TrustWarning>) -> bool {
        let before = self.warning(key);
        self.0.insert(key.clone(), says);
        before != says
    }

    /// The warning of the messages of `key`.
    pub(crate) fn warning(&self, key: &Key) -> Option<TrustWarning> {
        self.0.get(key).copied().unwrap_or(Some(key.came_with))
    }
}

/// What the SDK says about `key` by now. `None` if it does not know the room
/// key (any more).
pub(crate) async fn ask(room: &Room, key: &Key) -> Option<Option<TrustWarning>> {
    let info = room.get_encryption_info(&key.session, &key.sender).await?;
    Some(super::of_encryption(&info))
}

/// Whoever's devices or identity change from now on. The SDK has saved a
/// change by the time it is here. Never ends.
pub(crate) async fn changes(client: &Client) -> impl Stream<Item = Changed> + use<> {
    let encryption = client.encryption();
    let identities = stream::iter(encryption.user_identities_stream().await.ok())
        .flatten()
        .map(|update| {
            update
                .new
                .into_keys()
                .chain(update.changed.into_keys())
                .collect()
        });
    let devices = stream::iter(encryption.devices_stream().await.ok())
        .flatten()
        .map(|update| {
            update
                .new
                .into_keys()
                .chain(update.changed.into_keys())
                .collect()
        });
    let own = client.user_id().map(ToOwned::to_owned);
    stream::select(identities, devices)
        .filter_map(move |users: Vec<OwnedUserId>| {
            let changed = own.as_ref().and_then(|own| Changed::by(own, &users));
            std::future::ready(changed)
        })
        .chain(stream::pending())
}

#[cfg(test)]
mod spec;
