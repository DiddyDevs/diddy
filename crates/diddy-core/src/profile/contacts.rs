//! A Diddy profile for contacts only: the people one has a direct chat with.
//!
//! Servers show a profile field to everybody, so the field holds the profile
//! encrypted ([`seal`]), and the contacts get the key. The key and who has it
//! are in the account data [`SHARING_EVENT`](super::sharing::SHARING_EVENT):
//! ```json
//! { "audience": "contacts", "contacts": { "key": "…", "members": ["@bob:x"] } }
//! ```
//! Whoever is no contact any more keeps the key they have, so then there is a
//! new one ([`refresh`]).
//!
//! Keys travel as encrypted to-device messages ([`KEY_EVENT`]): to all contacts
//! when there is a new key, and to whoever asks for it ([`KEY_REQUEST_EVENT`])
//! because their device was not there or they are a new contact.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use chacha20poly1305::aead::{Aead as _, KeyInit as _, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac as _};
use serde_json::{Map, Value, json};
use sha2::Sha256;

use super::sharing::{Audience, with};

/// To-device, encrypted: `{ user, key }`, the key of `user`'s profile.
pub const KEY_EVENT: &str = "app.diddy.profile_key";
/// To-device: `{ user, id }`, whoever sends this has no key `id` of `user`.
pub const KEY_REQUEST_EVENT: &str = "app.diddy.profile_key_request";

/// The version of a field that is encrypted.
const SEALED: i64 = 2;
const NONCE: usize = 24;
/// Both public fields together, encrypted. A profile has room for 64 KiB.
const MAX_SEALED_CHARS: usize = 44 * 1024;
/// So many keys of one person are kept: the one in use and the one before,
/// for the moment in which their server still shows the old field.
const KEYS_KEPT: usize = 2;
/// Of so many people.
const MAX_OWNERS: usize = 1000;

/// What encrypts one person's profile.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ProfileKey([u8; 32]);

/// Without the key: `Debug` output ends up in logs.
impl std::fmt::Debug for ProfileKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ProfileKey({})", self.id())
    }
}

impl ProfileKey {
    pub(crate) fn new(random: [u8; 32]) -> Self {
        Self(random)
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let bytes = STANDARD_NO_PAD.decode(text).ok()?;
        Some(Self(bytes.try_into().ok()?))
    }

    pub(crate) fn to_text(&self) -> String {
        STANDARD_NO_PAD.encode(self.0)
    }

    /// Names the key without giving it away.
    pub(crate) fn id(&self) -> String {
        hex::encode(&self.derive(&[b"id"])[..8])
    }

    fn derive(&self, parts: &[&[u8]]) -> [u8; 32] {
        #[expect(clippy::expect_used, reason = "HMAC takes keys of any length")]
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&self.0).expect("a key");
        for part in parts {
            mac.update(part);
        }
        mac.finalize().into_bytes().into()
    }
}

/// `content` of `user` for whoever has `key`. The same content gives the same
/// field, so that nothing is written when nothing changed: the nonce is made
/// from the content, and so differs for contents that differ.
pub(crate) fn seal(key: &ProfileKey, user: &str, content: &Value) -> Option<Value> {
    let plain = content.to_string();
    let nonce = key.derive(&[b"nonce", plain.as_bytes()]);
    let nonce = &nonce[..NONCE];
    let payload = Payload {
        msg: plain.as_bytes(),
        aad: user.as_bytes(),
    };
    let cipher = XChaCha20Poly1305::new_from_slice(&key.0).ok()?;
    let sealed = cipher
        .encrypt(&XNonce::try_from(nonce).ok()?, payload)
        .ok()?;
    let sealed = STANDARD_NO_PAD.encode([nonce, &sealed].concat());
    Some(json!({ "v": SEALED, "key": key.id(), "sealed": sealed }))
}

/// The ID of the key that opens `field`; `None` if it is not encrypted.
pub(crate) fn sealed_with(field: &Value) -> Option<&str> {
    (field.get("v")?.as_i64()? == SEALED).then_some(())?;
    field.get("key")?.as_str().filter(|id| id.len() == 16)
}

/// What [`seal`] has put into `field` of `user`.
pub(crate) fn open(key: &ProfileKey, user: &str, field: &Value) -> Option<Value> {
    let sealed = field.get("sealed")?.as_str()?;
    if sealed.len() > MAX_SEALED_CHARS {
        return None;
    }
    let sealed = STANDARD_NO_PAD.decode(sealed).ok()?;
    let (nonce, sealed) = sealed.split_at_checked(NONCE)?;
    let payload = Payload {
        msg: sealed,
        aad: user.as_bytes(),
    };
    let cipher = XChaCha20Poly1305::new_from_slice(&key.0).ok()?;
    let plain = cipher
        .decrypt(&XNonce::try_from(nonce).ok()?, payload)
        .ok()?;
    serde_json::from_slice(&plain).ok()
}

/// The people in the account's direct chats, as far as this device can tell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Contacts {
    pub(crate) people: BTreeSet<String>,
    /// Sync has not brought their rooms yet, or not who is in them.
    pub(crate) unclear: BTreeSet<String>,
}

/// The key in use and who it was given to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Circle {
    pub(crate) key: ProfileKey,
    pub(crate) members: BTreeSet<String>,
}

impl Circle {
    /// The one in the account data; `None` without, or if it is broken.
    pub(crate) fn of(sharing: &Value) -> Option<Self> {
        let circle = sharing.get("contacts")?;
        let members = circle.get("members").and_then(Value::as_array);
        Some(Self {
            key: ProfileKey::parse(circle.get("key")?.as_str()?)?,
            members: (members.into_iter().flatten())
                .filter_map(|user| user.as_str().map(str::to_owned))
                .collect(),
        })
    }

    fn to_json(&self) -> Value {
        json!({ "key": self.key.to_text(), "members": self.members })
    }
}

/// The account data `sharing` with a key for exactly the `contacts`; `None` if
/// it has that. `new` is the key to take if there has to be another one.
pub(crate) fn refresh(sharing: &Value, contacts: &Contacts, new: &ProfileKey) -> Option<Value> {
    if Audience::of(sharing) != Audience::Contacts {
        // Whoever has the key would open what is sealed with it later.
        sharing.get("contacts")?;
        let mut next = sharing.as_object().cloned()?;
        next.remove("contacts");
        return Some(Value::Object(next));
    }
    let known = |user: &String| contacts.people.contains(user) || contacts.unclear.contains(user);
    let next = match Circle::of(sharing) {
        Some(circle) if circle.members.iter().all(known) => {
            let mut members = circle.members.clone();
            members.extend(contacts.people.iter().cloned());
            if members == circle.members {
                return None;
            }
            Circle { members, ..circle }
        }
        old => {
            // Those who are unclear had the last one.
            let still = old.into_iter().flat_map(|circle| circle.members);
            let still = still.filter(known);
            Circle {
                key: new.clone(),
                members: still.chain(contacts.people.iter().cloned()).collect(),
            }
        }
    };
    Some(with(sharing, "contacts", next.to_json()))
}

/// Who needs to be sent the key after the account data went from `before` to
/// `after`.
pub(crate) fn to_tell(before: &Value, after: &Value) -> BTreeSet<String> {
    let Some(circle) = Circle::of(after) else {
        return BTreeSet::new();
    };
    match Circle::of(before) {
        Some(old) if old.key == circle.key => &circle.members - &old.members,
        _ => circle.members,
    }
}

/// The profile keys this device has, by whose they are, the newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KnownKeys(BTreeMap<String, Vec<ProfileKey>>);

impl KnownKeys {
    pub(crate) fn from_json(raw: &Value) -> Self {
        let owners = raw.as_object().into_iter().flatten();
        let keys = |keys: &Value| -> Vec<ProfileKey> {
            let keys = keys.as_array().into_iter().flatten();
            keys.filter_map(|key| ProfileKey::parse(key.as_str()?))
                .collect()
        };
        Self(owners.map(|(user, k)| (user.clone(), keys(k))).collect())
    }

    pub(crate) fn to_json(&self) -> Value {
        let keys = |keys: &Vec<ProfileKey>| keys.iter().map(ProfileKey::to_text).collect();
        let owners = self.0.iter().map(|(user, k)| (user.clone(), keys(k)));
        Value::Object(owners.collect::<Map<_, _>>())
    }

    pub(crate) fn get(&self, user: &str, id: &str) -> Option<&ProfileKey> {
        self.0.get(user)?.iter().find(|key| key.id() == id)
    }

    /// `false` if it was known.
    pub(crate) fn add(&mut self, user: &str, key: ProfileKey) -> bool {
        if self.0.len() >= MAX_OWNERS && !self.0.contains_key(user) {
            return false;
        }
        let keys = self.0.entry(user.to_owned()).or_default();
        if keys.contains(&key) {
            return false;
        }
        keys.push(key);
        keys.drain(..keys.len().saturating_sub(KEYS_KEPT));
        true
    }
}

/// Whose key it is and the key, from a [`KEY_EVENT`] that `sender` has
/// encrypted. People give out the key of their own profile; the own other
/// devices also pass on those of others.
pub(crate) fn received_key(
    content: &Value,
    sender: &str,
    me: &str,
) -> Option<(String, ProfileKey)> {
    let user = content.get("user")?.as_str()?;
    if user == me || (sender != user && sender != me) {
        return None;
    }
    let key = ProfileKey::parse(content.get("key")?.as_str()?)?;
    Some((user.to_owned(), key))
}

pub(crate) fn key_content(user: &str, key: &ProfileKey) -> Value {
    json!({ "user": user, "key": key.to_text() })
}

/// The key to send to all devices of `sender`, who asks for it with a
/// [`KEY_REQUEST_EVENT`]: that of the own profile to those in the circle, those
/// of others only to the own devices.
pub(crate) fn answer(
    content: &Value,
    sender: &str,
    me: &str,
    sharing: &Value,
    known: &KnownKeys,
) -> Option<(String, ProfileKey)> {
    let user = content.get("user")?.as_str()?;
    let id = content.get("id")?.as_str()?;
    let key = if user == me {
        let circle = Circle::of(sharing).filter(|circle| circle.members.contains(sender))?;
        (Audience::of(sharing) == Audience::Contacts && circle.key.id() == id)
            .then_some(circle.key)?
    } else {
        known.get(user, id).filter(|_| sender == me)?.clone()
    };
    Some((user.to_owned(), key))
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "@alice:example.org";
    const BOB: &str = "@bob:example.org";
    const EVE: &str = "@eve:example.org";

    fn key(n: u8) -> ProfileKey {
        ProfileKey::new([n; 32])
    }

    fn contacts(people: &[&str], unclear: &[&str]) -> Contacts {
        let set = |users: &[&str]| users.iter().map(|user| (*user).to_owned()).collect();
        Contacts {
            people: set(people),
            unclear: set(unclear),
        }
    }

    fn for_contacts() -> Value {
        json!({ "v": 1, "audience": "contacts" })
    }

    #[test]
    fn only_the_key_opens_a_profile() {
        let content = json!({ "profile": { "v": 1, "bio": "hi" } });
        let field = seal(&key(1), ME, &content).unwrap();
        assert_eq!(sealed_with(&field), Some(key(1).id().as_str()));
        assert!(!field.to_string().contains("bio"));
        assert_eq!(open(&key(1), ME, &field), Some(content.clone()));
        assert_eq!(open(&key(2), ME, &field), None);
        // Nobody can show it as their own.
        assert_eq!(open(&key(1), EVE, &field), None);
        // The same again is no change, something else looks different.
        assert_eq!(seal(&key(1), ME, &content).unwrap(), field);
        let other = seal(&key(1), ME, &json!({ "profile": { "v": 1, "bio": "ho" } })).unwrap();
        assert_ne!(
            other["sealed"].as_str().unwrap()[..32],
            field["sealed"].as_str().unwrap()[..32]
        );
    }

    #[test]
    fn broken_fields_do_not_open() {
        for field in [
            json!({}),
            json!({ "v": 2, "key": key(1).id(), "sealed": "" }),
            json!({ "v": 2, "key": key(1).id(), "sealed": "AAAA" }),
            json!({ "v": 2, "key": key(1).id(), "sealed": "%" }),
            json!({ "v": 2, "key": key(1).id(), "sealed": "A".repeat(MAX_SEALED_CHARS + 1) }),
        ] {
            assert_eq!(open(&key(1), ME, &field), None);
        }
        assert_eq!(sealed_with(&json!({ "v": 1, "bio": "x" })), None);
        assert_eq!(sealed_with(&json!({ "v": 2, "key": "short" })), None);
    }

    #[test]
    fn a_new_contact_gets_the_key_and_a_former_one_no_new_one() {
        let first = refresh(&for_contacts(), &contacts(&[BOB], &[]), &key(1)).unwrap();
        assert_eq!(
            to_tell(&for_contacts(), &first),
            contacts(&[BOB], &[]).people
        );
        assert_eq!(refresh(&first, &contacts(&[BOB], &[]), &key(2)), None);

        let more = refresh(&first, &contacts(&[BOB, EVE], &[]), &key(2)).unwrap();
        assert_eq!(Circle::of(&more).unwrap().key, key(1));
        assert_eq!(to_tell(&first, &more), contacts(&[EVE], &[]).people);

        let less = refresh(&more, &contacts(&[BOB], &[]), &key(2)).unwrap();
        assert_eq!(Circle::of(&less).unwrap().key, key(2));
        assert_eq!(to_tell(&more, &less), contacts(&[BOB], &[]).people);
    }

    #[test]
    fn whoever_is_unclear_stays() {
        let both = refresh(&for_contacts(), &contacts(&[BOB, EVE], &[]), &key(1)).unwrap();
        assert_eq!(refresh(&both, &contacts(&[], &[BOB, EVE]), &key(2)), None);
        // Eve is gone for sure, Bob is not.
        let next = refresh(&both, &contacts(&[], &[BOB]), &key(2)).unwrap();
        let circle = Circle::of(&next).unwrap();
        assert_eq!(
            (circle.key, circle.members),
            (key(2), contacts(&[BOB], &[]).people)
        );
        // A stranger does not come in that way.
        let circle = refresh(&for_contacts(), &contacts(&[], &[EVE]), &key(1)).unwrap();
        assert!(Circle::of(&circle).unwrap().members.is_empty());
    }

    #[test]
    fn another_audience_forgets_the_key() {
        let sharing = refresh(&for_contacts(), &contacts(&[BOB], &[]), &key(1)).unwrap();
        let nobody = Audience::Nobody.put_into(&sharing).unwrap();
        let next = refresh(&nobody, &contacts(&[BOB], &[]), &key(2)).unwrap();
        assert_eq!(next, json!({ "v": 1, "audience": "nobody" }));
        assert_eq!(refresh(&next, &contacts(&[BOB], &[]), &key(2)), None);
    }

    #[test]
    fn keys_are_taken_from_their_owner_and_the_own_devices() {
        let content = key_content(BOB, &key(1));
        assert_eq!(received_key(&content, BOB, ME), Some((BOB.into(), key(1))));
        assert_eq!(received_key(&content, ME, ME), Some((BOB.into(), key(1))));
        assert_eq!(received_key(&content, EVE, ME), None);
        // The own key is in the account data.
        assert_eq!(received_key(&key_content(ME, &key(1)), ME, ME), None);
        assert_eq!(
            received_key(&json!({ "user": BOB, "key": "x" }), BOB, ME),
            None
        );
    }

    #[test]
    fn only_contacts_get_an_answer() {
        let sharing = refresh(&for_contacts(), &contacts(&[BOB], &[]), &key(1)).unwrap();
        let mut known = KnownKeys::default();
        known.add(EVE, key(5));
        let ask = |user: &str, id: String, sender: &str| {
            answer(
                &json!({ "user": user, "id": id }),
                sender,
                ME,
                &sharing,
                &known,
            )
        };
        assert_eq!(ask(ME, key(1).id(), BOB), Some((ME.into(), key(1))));
        assert_eq!(ask(ME, key(1).id(), EVE), None);
        assert_eq!(ask(ME, key(2).id(), BOB), None);
        // Eve's key is hers to give out, except to the own devices.
        assert_eq!(ask(EVE, key(5).id(), BOB), None);
        assert_eq!(ask(EVE, key(5).id(), ME), Some((EVE.into(), key(5))));
    }

    #[test]
    fn the_last_keys_of_a_person_are_kept() {
        let mut known = KnownKeys::default();
        assert!(known.add(BOB, key(1)));
        assert!(!known.add(BOB, key(1)));
        assert!(known.add(BOB, key(2)) && known.add(BOB, key(3)));
        assert_eq!(known.get(BOB, &key(1).id()), None);
        assert_eq!(known.get(BOB, &key(3).id()), Some(&key(3)));
        assert_eq!(KnownKeys::from_json(&known.to_json()), known);
        assert!(!format!("{known:?}").contains(&key(3).to_text()));
    }
}
