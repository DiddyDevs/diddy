//! Media keys: ours, which others need to hear and see us, and theirs.
//!
//! Everybody encrypts what they send with a key of their own and gives it to each device in the
//! call. Ours changes when somebody leaves, so that they cannot listen on, and when somebody
//! joins later, so that they cannot decrypt what was said before.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose};
use serde_json::{Value, json};

use crate::identity;
use crate::lifeline::pause;
use crate::members::{Format, Member};
use crate::names;
use crate::port::{
    DeviceAddress, Failure, KeyMessage, MediaKey, Now, Output, Reply, SecretContent,
};
use crate::view::{CallEvent, KeyRefusal};

/// A key younger than this is given to newcomers as it is.
pub const GRACE: Duration = Duration::from_secs(10);
/// How long others have to take a new key in before we encrypt with it.
pub const DELAY: Duration = Duration::from_secs(5);
/// How long we wait with sound and pictures for others to get our first key.
pub const FIRST_KEY_WITHIN: Duration = Duration::from_secs(2);
/// A new key is used even if sending it takes longer than this, or whoever left could listen on.
const SENT_WITHIN: Duration = Duration::from_secs(10);

/// How long a key waits for the membership of its sender.
const EARLY_KEPT: Duration = Duration::from_secs(120);
const EARLY_PER_DEVICE: usize = 8;
const EARLY_IN_ALL: usize = 512;
const KEY_BYTES: std::ops::RangeInclusive<usize> = 16..=256;
const LONGEST_ID: usize = 1024;

/// Makes the key of the rotation with this number. The driver's takes 32 random bytes.
pub type MakeKey = fn(u32) -> MediaKey;

/// Who we are in this call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Us {
    pub room_id: String,
    pub member_id: String,
    pub device: DeviceAddress,
}

/// Names a [`KeyStep::Send`] until it is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SendId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyStep {
    /// [`Output::SetKey`]
    Set {
        identity: String,
        index: u8,
        key: MediaKey,
    },
    /// [`Output::UseKey`]
    Use { identity: String, index: u8 },
    /// [`Request::SendKey`](crate::port::Request::SendKey), answered with [`OurKeys::answer`].
    Send {
        id: SendId,
        event_type: &'static str,
        content: SecretContent,
        to: Vec<DeviceAddress>,
    },
}

/// When our key changes and who gets it. Does nothing in a call without encryption.
#[derive(Clone, Debug)]
pub struct OurKeys(Option<Distribution>);

#[derive(Clone, Debug)]
struct Distribution {
    us: Us,
    make: MakeKey,
    identities: BTreeSet<String>,
    /// The key that others are given.
    newest: Key,
    /// The key that we encrypt with: the newest, or the one before while a rollout lasts.
    in_use: Key,
    rollout: Option<Rollout>,
    /// Somebody left who was given the newest key.
    spoiled: bool,
    /// `None` until we are told who is in the call.
    others: Option<BTreeMap<DeviceAddress, Other>>,
    sending: BTreeMap<SendId, Vec<DeviceAddress>>,
    sent: u32,
    began: Duration,
    ready: bool,
    wake: Option<Duration>,
}

#[derive(Clone, Debug)]
struct Key {
    number: u32,
    key: MediaKey,
    made_at: Duration,
}

impl Key {
    /// Counts up to 255 and starts over.
    fn index(&self) -> u8 {
        self.number.to_le_bytes()[0]
    }
}

/// A new key on its way to everybody.
#[derive(Clone, Debug)]
struct Rollout {
    waiting: BTreeSet<SendId>,
    wait_until: Duration,
    delay: Duration,
    switch_at: Option<Duration>,
}

/// A device that needs our key.
#[derive(Clone, Debug)]
struct Other {
    /// Its membership: with another one it may have lost our key.
    membership: (String, Option<u64>),
    event_type: &'static str,
    /// The number of the last key that went out to it.
    given: Option<u32>,
    /// How far the newest key is.
    delivery: Delivery,
    failures: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Delivery {
    Due,
    Sending(SendId),
    Done,
    Failed { again_at: Duration },
}

impl OurKeys {
    /// Makes the first key, if the call is encrypted.
    pub fn new(encrypted: bool, us: Us, make: MakeKey, now: Now) -> Self {
        Self(encrypted.then(|| {
            let first = Key {
                number: 0,
                key: make(0),
                made_at: now.running,
            };
            Distribution {
                us,
                make,
                identities: BTreeSet::new(),
                newest: first.clone(),
                in_use: first,
                rollout: None,
                spoiled: false,
                others: None,
                sending: BTreeMap::new(),
                sent: 0,
                began: now.running,
                ready: false,
                wake: Some(now.running + FIRST_KEY_WITHIN),
            }
        }))
    }

    /// The identities that we may have on media servers. Those that are new get our keys.
    pub fn identities(&mut self, ours: BTreeSet<String>) -> Vec<KeyStep> {
        let Some(keys) = &mut self.0 else {
            return Vec::new();
        };
        let mut steps = Vec::new();
        for identity in ours.difference(&keys.identities) {
            // The one in use comes last, as in the browser setting a key also selects it.
            for key in [&keys.newest, &keys.in_use] {
                steps.push(KeyStep::Set {
                    identity: identity.clone(),
                    index: key.index(),
                    key: key.key.clone(),
                });
            }
            if keys.newest.number == keys.in_use.number {
                steps.pop();
            }
            steps.push(KeyStep::Use {
                identity: identity.clone(),
                index: keys.in_use.index(),
            });
        }
        keys.identities = ours;
        steps
    }

    /// Who is in the call now, with or without ourselves.
    pub fn members(&mut self, members: &[Member], now: Now) -> Vec<KeyStep> {
        let Some(keys) = &mut self.0 else {
            return Vec::new();
        };
        keys.set_members(members);
        keys.go(now.running)
    }

    /// The answer to a [`KeyStep::Send`].
    pub fn answer(&mut self, id: SendId, result: Result<Reply, Failure>, now: Now) -> Vec<KeyStep> {
        let Some(keys) = &mut self.0 else {
            return Vec::new();
        };
        keys.delivered(id, result, now.running);
        keys.go(now.running)
    }

    /// Time has passed, see [`OurKeys::next_change`].
    pub fn time(&mut self, now: Now) -> Vec<KeyStep> {
        self.0
            .as_mut()
            .map_or_else(Vec::new, |keys| keys.go(now.running))
    }

    /// Whether to start sending sound and pictures: all we know of have our key, or had long
    /// enough to get it. Stays true.
    pub fn is_ready(&self) -> bool {
        self.0.as_ref().is_none_or(|keys| keys.ready)
    }

    pub fn next_change(&self) -> Option<Duration> {
        self.0.as_ref()?.wake
    }
}

impl Distribution {
    fn set_members(&mut self, members: &[Member]) {
        // After a crash a device may have two memberships for a while. The newer one is alive.
        let mut newest: BTreeMap<DeviceAddress, &Member> = BTreeMap::new();
        for member in members {
            let Some(address) = member.address().filter(|it| *it != self.us.device) else {
                continue;
            };
            let known = newest.entry(address).or_insert(member);
            if (member.joined_at_ms, &member.id) > (known.joined_at_ms, &known.id) {
                *known = member;
            }
        }
        let mut before = self.others.take().unwrap_or_default();
        let others = newest
            .into_iter()
            .map(|(address, member)| {
                // A sticky membership has an id of its own for each join; in the old format only
                // the time tells one join from the next.
                let joined = (member.format == Format::State).then_some(member.joined_at_ms);
                let membership = (member.id.clone(), joined);
                let known = before.remove(&address);
                let other = match known {
                    Some(known)
                        if known.membership == membership
                            && known.event_type == member.key_type =>
                    {
                        known
                    }
                    known => Other {
                        membership,
                        event_type: member.key_type,
                        given: known.and_then(|known| known.given),
                        delivery: Delivery::Due,
                        failures: 0,
                    },
                };
                (address, other)
            })
            .collect();
        self.others = Some(others);
        self.spoiled |= before
            .values()
            .any(|gone| gone.given == Some(self.newest.number));
    }

    fn delivered(&mut self, id: SendId, result: Result<Reply, Failure>, now: Duration) {
        let Some(to) = self.sending.remove(&id) else {
            return;
        };
        if let Some(rollout) = &mut self.rollout {
            rollout.waiting.remove(&id);
        }
        let (failed, why) = match result {
            Ok(Reply::Delivered { failed }) => (failed.into_iter().collect(), None),
            Ok(_) => (to.iter().cloned().collect::<BTreeSet<_>>(), None),
            Err(why) => (to.iter().cloned().collect(), Some(why)),
        };
        for address in to {
            let other = self.others.as_mut().and_then(|all| all.get_mut(&address));
            // Another key may be on its way to them by now, or they joined anew.
            let Some(other) = other.filter(|it| it.delivery == Delivery::Sending(id)) else {
                continue;
            };
            if failed.contains(&address) {
                other.failures += 1;
                other.delivery = Delivery::Failed {
                    again_at: now + pause(other.failures, why.as_ref()),
                };
            } else {
                other.failures = 0;
                other.delivery = Delivery::Done;
            }
        }
    }

    /// Does what is due, and notes when to look again.
    fn go(&mut self, now: Duration) -> Vec<KeyStep> {
        let mut steps = Vec::new();
        self.switch(now, &mut steps);
        let young = now < self.newest.made_at + GRACE;
        let newcomers = self.any(|other| other.delivery == Delivery::Due);
        // One rollout at a time: what happens during one makes a single one afterwards.
        if self.rollout.is_none() && (self.spoiled || (newcomers && !young)) {
            self.rotate(now, &mut steps);
            // With nobody to wait for the new key is used at once.
            self.switch(now, &mut steps);
        } else {
            self.send(&mut steps, |delivery| match delivery {
                Delivery::Due => young,
                Delivery::Failed { again_at } => *again_at <= now,
                Delivery::Sending(_) | Delivery::Done => false,
            });
        }
        self.ready |= now >= self.began + FIRST_KEY_WITHIN
            || (self.others.is_some() && !self.any(|other| other.delivery != Delivery::Done));
        self.wake = self.next_wake();
        steps
    }

    fn any(&self, is: impl Fn(&Other) -> bool) -> bool {
        self.others.iter().flat_map(BTreeMap::values).any(is)
    }

    fn rotate(&mut self, now: Duration, steps: &mut Vec<KeyStep>) {
        // The wait is for those who hear us with the old key. If there are none, for example
        // when the first one joins somebody who waited alone, they would only miss the start.
        let heard = self.any(|other| {
            other.given == Some(self.in_use.number) && other.delivery != Delivery::Due
        });
        let number = self.newest.number.wrapping_add(1);
        self.newest = Key {
            number,
            key: (self.make)(number),
            made_at: now,
        };
        self.spoiled = false;
        for identity in &self.identities {
            steps.push(KeyStep::Set {
                identity: identity.clone(),
                index: self.newest.index(),
                key: self.newest.key.clone(),
            });
        }
        self.rollout = Some(Rollout {
            waiting: self.send(steps, |_| true),
            wait_until: now + SENT_WITHIN,
            delay: if heard { DELAY } else { Duration::ZERO },
            switch_at: None,
        });
    }

    /// Goes on in a rollout: once the key was sent and the delay is over, we encrypt with it.
    fn switch(&mut self, now: Duration, steps: &mut Vec<KeyStep>) {
        let Some(rollout) = &mut self.rollout else {
            return;
        };
        if rollout.switch_at.is_none() && (rollout.waiting.is_empty() || now >= rollout.wait_until)
        {
            rollout.switch_at = Some(now + rollout.delay);
        }
        if rollout.switch_at.is_some_and(|at| at <= now) {
            self.rollout = None;
            self.in_use = self.newest.clone();
            for identity in &self.identities {
                steps.push(KeyStep::Use {
                    identity: identity.clone(),
                    index: self.in_use.index(),
                });
            }
        }
    }

    /// Sends the newest key to all whose delivery is `due`, one message for each event type.
    fn send(
        &mut self,
        steps: &mut Vec<KeyStep>,
        due: impl Fn(&Delivery) -> bool,
    ) -> BTreeSet<SendId> {
        let mut by_type: BTreeMap<&'static str, (SendId, Vec<DeviceAddress>)> = BTreeMap::new();
        for (address, other) in self.others.iter_mut().flatten() {
            if !due(&other.delivery) {
                continue;
            }
            let (id, to) = by_type.entry(other.event_type).or_insert_with(|| {
                self.sent += 1;
                (SendId(self.sent), Vec::new())
            });
            to.push(address.clone());
            other.delivery = Delivery::Sending(*id);
            other.given = Some(self.newest.number);
        }
        let mut ids = BTreeSet::new();
        for (event_type, (id, to)) in by_type {
            ids.insert(id);
            self.sending.insert(id, to.clone());
            steps.push(KeyStep::Send {
                id,
                event_type,
                content: content(&self.us, event_type, &self.newest),
                to,
            });
        }
        ids
    }

    fn next_wake(&self) -> Option<Duration> {
        let rollout = self
            .rollout
            .as_ref()
            .map(|rollout| rollout.switch_at.unwrap_or(rollout.wait_until));
        let retries = self.others.iter().flat_map(BTreeMap::values);
        let retries = retries.filter_map(|other| match other.delivery {
            Delivery::Failed { again_at } => Some(again_at),
            _ => None,
        });
        let ready = (!self.ready).then_some(self.began + FIRST_KEY_WITHIN);
        retries.chain(rollout).chain(ready).min()
    }
}

/// What others read of our key (PROTOCOL.md 3.1). The device is there for clients that take it
/// from here instead of from the encryption.
fn content(us: &Us, event_type: &str, key: &Key) -> SecretContent {
    let media_key = json!({
        "index": key.index(),
        "key": general_purpose::STANDARD_NO_PAD.encode(&key.key.0),
    });
    let mut content = json!({
        "room_id": us.room_id,
        "member_id": us.member_id,
        "member": { "claimed_device_id": us.device.device_id },
    });
    if event_type != names::KEY {
        content["keys"] = media_key.clone();
        content["member"]["id"] = json!(us.member_id);
    }
    content["media_key"] = media_key;
    SecretContent(content)
}

/// The media keys of the others: whose we take, and for which participants.
#[derive(Clone, Debug)]
pub struct TheirKeys {
    encrypted: bool,
    us: Us,
    members: BTreeMap<MemberName, Holder>,
    /// What came before the membership of its sender, oldest first.
    early: Vec<Early>,
}

/// The user and the member id, as anybody may use an id that is somebody else's.
type MemberName = (String, String);

#[derive(Clone, Debug, Default)]
struct Holder {
    device: Option<String>,
    identities: BTreeSet<String>,
    keys: BTreeMap<u8, MediaKey>,
}

#[derive(Clone, Debug)]
struct Early {
    name: MemberName,
    what: Result<Received, KeyRefusal>,
    at: Duration,
}

#[derive(Clone, Debug)]
struct Received {
    device: String,
    index: u8,
    key: MediaKey,
}

impl TheirKeys {
    pub fn new(encrypted: bool, us: Us) -> Self {
        Self {
            encrypted,
            us,
            members: BTreeMap::new(),
            early: Vec::new(),
        }
    }

    /// Who is in the call now, with or without ourselves. Takes the keys that waited for them.
    pub fn members(&mut self, members: &[Member], now: Now) -> Vec<Output> {
        if !self.encrypted {
            return Vec::new();
        }
        self.forget(now.running);
        let mut sorted: Vec<_> = members
            .iter()
            .filter(|member| member.address().as_ref() != Some(&self.us.device))
            .collect();
        // If two could be the same participant, the newer one is.
        sorted.sort_by_key(|member| (member.joined_at_ms, &member.id));
        let mut whose: BTreeMap<String, MemberName> = BTreeMap::new();
        let mut before = std::mem::take(&mut self.members);
        for member in sorted {
            let name = (member.user_id.clone(), member.id.clone());
            for identity in identity::candidates(member) {
                whose.insert(identity, name.clone());
            }
            let known = before.remove(&name);
            let known = known.filter(|holder| holder.device == member.device_id);
            self.members.insert(
                name,
                known.unwrap_or_else(|| Holder {
                    device: member.device_id.clone(),
                    ..Holder::default()
                }),
            );
        }
        let mut steps = Vec::new();
        for (name, holder) in &mut self.members {
            let identities: BTreeSet<_> = whose
                .iter()
                .filter(|(_, owner)| *owner == name)
                .map(|(identity, _)| identity.clone())
                .collect();
            for identity in identities.difference(&holder.identities) {
                steps.extend(holder.keys.iter().map(|(index, key)| Output::SetKey {
                    identity: identity.clone(),
                    index: *index,
                    key: key.clone(),
                }));
            }
            holder.identities = identities;
        }
        // A membership may lapse and come back, and nobody sends their key again for that.
        for (name, holder) in before {
            let Some(device) = holder.device else {
                continue;
            };
            for (index, key) in holder.keys {
                let device = device.clone();
                let key = Received { device, index, key };
                self.keep(name.clone(), Ok(key), now.running);
            }
        }
        let mut taken = BTreeSet::new();
        for early in std::mem::take(&mut self.early) {
            if self.members.contains_key(&early.name) {
                self.take(&early.name, early.what, &mut taken, &mut steps);
            } else {
                self.early.push(early);
            }
        }
        steps.extend(taken.into_iter().map(key_taken));
        steps
    }

    /// A key arrived. What is not understood or meant for another call is passed over.
    pub fn receive(&mut self, message: &KeyMessage, now: Now) -> Vec<Output> {
        self.forget(now.running);
        let content = &message.content.0;
        if !self.encrypted || content["room_id"].as_str() != Some(&self.us.room_id) {
            return Vec::new();
        }
        let device = message.from.as_deref().ok();
        let Some(member_id) = member_id(content, &message.sender, device) else {
            return Vec::new();
        };
        let what = match &message.from {
            Err(why) => Err(*why),
            Ok(device) => {
                let Some((index, key)) = read_key(content) else {
                    return Vec::new();
                };
                let device = device.clone();
                Ok(Received { device, index, key })
            }
        };
        let name = (message.sender.clone(), member_id);
        let mut steps = Vec::new();
        if self.members.contains_key(&name) {
            let mut taken = BTreeSet::new();
            self.take(&name, what, &mut taken, &mut steps);
            steps.extend(taken.into_iter().map(key_taken));
            return steps;
        }
        // The id is somebody else's, or theirs as well and their membership is still to come.
        let mut others = self.members.iter().filter(|((_, id), _)| *id == name.1);
        if others.any(|(_, holder)| holder.keys.is_empty()) {
            steps.push(key_refused(&name.1, KeyRefusal::NotTheirs));
        }
        self.keep(name, what, now.running);
        steps
    }

    /// Time has passed, see [`TheirKeys::next_change`].
    pub fn time(&mut self, now: Now) {
        self.forget(now.running);
    }

    /// When a key that waited in vain is forgotten.
    pub fn next_change(&self) -> Option<Duration> {
        self.early.iter().map(|early| early.at + EARLY_KEPT).min()
    }

    fn take(
        &mut self,
        name: &MemberName,
        what: Result<Received, KeyRefusal>,
        taken: &mut BTreeSet<String>,
        steps: &mut Vec<Output>,
    ) {
        let Some(holder) = self.members.get_mut(name) else {
            return;
        };
        let received = match what {
            Ok(received) => received,
            Err(why) => {
                steps.push(key_refused(&name.1, why));
                return;
            }
        };
        if holder.device.as_ref() != Some(&received.device) {
            // Somebody who is heard is not to look as if they were not.
            if holder.keys.is_empty() {
                steps.push(key_refused(&name.1, KeyRefusal::NotTheirs));
            }
            return;
        }
        if holder.keys.get(&received.index) == Some(&received.key) {
            return;
        }
        steps.extend(holder.identities.iter().map(|identity| Output::SetKey {
            identity: identity.clone(),
            index: received.index,
            key: received.key.clone(),
        }));
        holder.keys.insert(received.index, received.key);
        taken.insert(name.1.clone());
    }

    /// Anybody can send us keys, so what waits is limited, for each device and in all.
    fn keep(&mut self, name: MemberName, what: Result<Received, KeyRefusal>, now: Duration) {
        let from = |early: &Early| {
            let device = early.what.as_ref().ok().map(|it| it.device.clone());
            (early.name.0.clone(), device)
        };
        let new = Early {
            name,
            what,
            at: now,
        };
        let index = |early: &Early| early.what.as_ref().ok().map(|it| it.index);
        self.early.retain(|old| {
            old.name != new.name || from(old) != from(&new) || index(old) != index(&new)
        });
        let sender = from(&new);
        if self.early.iter().filter(|old| from(old) == sender).count() >= EARLY_PER_DEVICE
            && let Some(oldest) = self.early.iter().position(|old| from(old) == sender)
        {
            self.early.remove(oldest);
        }
        if self.early.len() >= EARLY_IN_ALL {
            // Whoever sends most loses first, or a flood would push out the keys of others.
            let mut by_user: BTreeMap<&str, usize> = BTreeMap::new();
            for early in &self.early {
                *by_user.entry(&early.name.0).or_default() += 1;
            }
            let most = by_user.into_iter().max_by_key(|(_, count)| *count);
            let oldest = most.and_then(|(user, _)| {
                let mut all = self.early.iter();
                all.position(|early| early.name.0 == user)
            });
            if let Some(oldest) = oldest {
                self.early.remove(oldest);
            }
        }
        self.early.push(new);
    }

    fn forget(&mut self, now: Duration) {
        self.early.retain(|early| now < early.at + EARLY_KEPT);
    }
}

fn key_taken(member_id: String) -> Output {
    Output::Tell(CallEvent::KeyTaken { member_id })
}

fn key_refused(member_id: &str, why: KeyRefusal) -> Output {
    Output::Tell(CallEvent::KeyRefused {
        member_id: member_id.to_owned(),
        why,
    })
}

/// Whose key it is, by what the message says.
fn member_id(content: &Value, sender: &str, device: Option<&str>) -> Option<String> {
    let said = [&content["member_id"], &content["member"]["id"]];
    let mut said = said.into_iter().filter_map(Value::as_str);
    let id = match said.find(|id| !id.is_empty()) {
        Some(id) => id.to_owned(),
        None => format!("{sender}:{}", device?),
    };
    (id.len() <= LONGEST_ID).then_some(id)
}

fn read_key(content: &Value) -> Option<(u8, MediaKey)> {
    let read = |key: &Value| {
        let index = u8::try_from(key["index"].as_u64()?).ok()?;
        Some((index, MediaKey(decode(key["key"].as_str()?)?)))
    };
    read(&content["media_key"]).or_else(|| read(&content["keys"]))
}

/// Clients differ in the alphabet and the padding.
fn decode(text: &str) -> Option<Vec<u8>> {
    const LENIENT: GeneralPurposeConfig = GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true);
    const STANDARD: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, LENIENT);
    const URL_SAFE: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, LENIENT);
    if text.len() > KEY_BYTES.end() * 2 {
        return None;
    }
    let bytes = STANDARD.decode(text).or_else(|_| URL_SAFE.decode(text));
    bytes.ok().filter(|bytes| KEY_BYTES.contains(&bytes.len()))
}

#[cfg(test)]
mod spec;
#[cfg(test)]
mod tests;
