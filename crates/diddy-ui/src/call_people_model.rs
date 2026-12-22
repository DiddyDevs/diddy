//! What Diddy knows for plugins about the people of the call: their names and which devices a
//! message can reach encrypted. It asks for both when somebody joins (or keys change), looks a
//! device's keys up once when they are not known, and keeps the answers in step with the call
//! although they come back late and in any order. The glue in `plugin_calls` asks `diddy-core`;
//! `diddy-plugins` answers plugins from [`People::known`].

use std::collections::BTreeSet;

use diddy_plugins::{CallDevice, CallInfo, CallPeople};

/// Which call the knowledge is about.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CallKey {
    account: String,
    room_id: String,
    own_device_id: String,
}

/// A question about the keys and names of the people in the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    call: u64,
    number: u64,
    /// Everybody in the call, we included.
    pub users: Vec<String>,
    /// The other devices in the call.
    pub devices: Vec<CallDevice>,
}

/// Keys to fetch from the homeserver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lookup {
    call: u64,
    pub users: BTreeSet<String>,
}

#[derive(Clone, Debug, Default)]
pub struct People {
    call: Option<CallKey>,
    /// Counts the calls, so that answers about an earlier one are dropped.
    calls: u64,
    devices: BTreeSet<CallDevice>,
    users: BTreeSet<String>,
    /// The number of the last check asked and of the newest one answered.
    asked: u64,
    applied: u64,
    /// The devices whose keys were looked up since they joined.
    looked_up: BTreeSet<CallDevice>,
    known: CallPeople,
}

impl People {
    /// What `diddy-plugins` answers from.
    pub fn known(&self) -> &CallPeople {
        &self.known
    }

    /// The call (with its account) is now this one. Forgets what belongs to somebody who
    /// left, or to another call, and returns what to ask about newcomers.
    pub fn set_call(&mut self, call: Option<(&str, &CallInfo)>) -> Option<Check> {
        let key = call.map(|(account, info)| CallKey {
            account: account.to_owned(),
            room_id: info.room_id.clone(),
            own_device_id: info.own_device_id.clone(),
        });
        if key != self.call {
            *self = Self {
                call: key,
                calls: self.calls + 1,
                ..Self::default()
            };
        }
        let (_, info) = call?;
        let devices: BTreeSet<CallDevice> = info
            .devices
            .iter()
            .filter(|d| d.user_id != info.own_user_id || d.device_id != info.own_device_id)
            .cloned()
            .collect();
        let users: BTreeSet<String> = info.devices.iter().map(|d| d.user_id.clone()).collect();
        let joined = !devices.is_subset(&self.devices) || !users.is_subset(&self.users);
        self.devices = devices;
        self.users = users;
        self.known
            .encrypted
            .retain(|stays| self.devices.contains(stays));
        self.known.names.retain(|user, _| self.users.contains(user));
        self.looked_up
            .retain(|device| self.devices.contains(device));
        joined.then(|| self.check())
    }

    /// Keys may have changed: ask again.
    pub fn recheck(&mut self) -> Option<Check> {
        self.call.is_some().then(|| self.check())
    }

    fn check(&mut self) -> Check {
        self.asked += 1;
        Check {
            call: self.calls,
            number: self.asked,
            users: self.users.iter().cloned().collect(),
            devices: self.devices.iter().cloned().collect(),
        }
    }

    /// The answer to `check`: the names found and the devices whose keys are known. Says
    /// whether what plugins can ask changed, and whose keys to fetch.
    pub fn answered(&mut self, check: &Check, answer: CallPeople) -> (bool, Option<Lookup>) {
        // About an earlier call, or older than what is already known.
        let earlier_call = check.call != self.calls;
        let overtaken = check.number <= self.applied;
        if earlier_call || overtaken {
            return (false, None);
        }
        self.applied = check.number;
        let before = self.known.clone();
        self.known.encrypted = answer
            .encrypted
            .into_iter()
            .filter(|device| self.devices.contains(device))
            .collect();
        self.known.names.extend(
            answer
                .names
                .into_iter()
                .filter(|(user, _)| self.users.contains(user)),
        );
        let mut users = BTreeSet::new();
        for device in &check.devices {
            let unknown = self.devices.contains(device) && !self.known.encrypted.contains(device);
            if unknown && self.looked_up.insert(device.clone()) {
                users.insert(device.user_id.clone());
            }
        }
        let lookup = (!users.is_empty()).then_some(Lookup {
            call: self.calls,
            users,
        });
        (before != self.known, lookup)
    }

    /// The keys of `lookup` were fetched (or could not be): ask once more.
    pub fn looked_up(&mut self, lookup: &Lookup) -> Option<Check> {
        if lookup.call == self.calls {
            self.recheck()
        } else {
            None
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn device(user: &str, device: &str) -> CallDevice {
        CallDevice {
            user_id: user.into(),
            device_id: device.into(),
        }
    }

    /// A call of `@me:x` with the own device and `others`.
    pub(crate) fn call(room: &str, others: &[CallDevice]) -> CallInfo {
        let mut devices = vec![device("@me:x", "ME")];
        devices.extend_from_slice(others);
        CallInfo {
            room_id: room.into(),
            own_user_id: "@me:x".into(),
            own_device_id: "ME".into(),
            devices,
        }
    }

    #[test]
    fn the_own_device_is_not_asked_about_but_the_own_name_is() {
        let mut people = People::default();
        let phone = device("@me:x", "PHONE");
        let check = people
            .set_call(Some(("a", &call("!r:x", std::slice::from_ref(&phone)))))
            .expect("asks");
        assert_eq!(check.devices, [phone]);
        assert_eq!(check.users, ["@me:x"]);
    }

    #[test]
    fn an_unchanged_call_and_a_leaver_ask_nothing() {
        let mut people = People::default();
        let al = device("@al:x", "AL");
        let both = call("!r:x", std::slice::from_ref(&al));
        assert!(people.set_call(Some(("a", &both))).is_some());
        assert!(people.set_call(Some(("a", &both))).is_none());
        assert!(people.set_call(Some(("a", &call("!r:x", &[])))).is_none());
        assert!(people.set_call(None).is_none());
        assert!(people.recheck().is_none(), "no call, nothing to ask");
    }

    #[test]
    fn keys_of_a_device_are_looked_up_once() {
        let mut people = People::default();
        let al = device("@al:x", "AL");
        let check = people
            .set_call(Some(("a", &call("!r:x", std::slice::from_ref(&al)))))
            .expect("asks");
        let (_, lookup) = people.answered(&check, CallPeople::default());
        let lookup = lookup.expect("unknown keys");
        assert_eq!(lookup.users, BTreeSet::from(["@al:x".to_owned()]));
        let again = people.looked_up(&lookup).expect("asks again");
        assert_eq!(
            people.answered(&again, CallPeople::default()),
            (false, None)
        );
    }
}

#[cfg(test)]
mod spec;
