//! Who sees the own Diddy profile, and what of it is public.
//!
//! The account data is the truth: `app.diddy.my_profile` holds the profile,
//! `app.diddy.profile_sharing` who may see it and the badges. Everybody else
//! reads two fields of the global Matrix profile (Matrix 1.16, MSC4133), which
//! are made from it: [`PROFILE_FIELD`] and [`BADGES_FIELD`]. Servers do not
//! guard single fields, so what is not for everyone must not be in them.
//!
//! The choice is an event of its own and not part of the profile: a version of
//! Diddy that does not know it writes the whole profile, and would drop it.

use matrix_sdk::ruma::api::client::profile::get_profile;
use serde_json::{Value, json};

use super::badges::Badges;
use super::contacts::{Circle, KnownKeys, open, seal, sealed_with};
use super::{BADGES_FIELD, DiddyProfile, PROFILE_FIELD};

/// Account data: `{ v: 1, audience, badges, declined, contacts }`.
pub const SHARING_EVENT: &str = "app.diddy.profile_sharing";

/// The names of the two parts in a field for contacts.
const PROFILE: &str = "profile";
const BADGES: &str = "badges";

/// Who can see the Diddy profile. Display name and picture are not part of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Audience {
    #[default]
    Everyone,
    /// The people one has a direct chat with, see [`super::contacts`].
    Contacts,
    Nobody,
}

impl Audience {
    /// Without a choice it is everyone. One this version does not know comes
    /// from a newer one and is narrower than that, so nothing is shared.
    pub fn of(sharing: &Value) -> Self {
        match sharing.get("audience") {
            None => Self::Everyone,
            Some(choice) if choice == "everyone" => Self::Everyone,
            Some(choice) if choice == "contacts" => Self::Contacts,
            Some(_) => Self::Nobody,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Everyone => "everyone",
            Self::Contacts => "contacts",
            Self::Nobody => "nobody",
        }
    }

    /// `sharing` with this choice; `None` if it has it.
    pub(crate) fn put_into(self, sharing: &Value) -> Option<Value> {
        (sharing.get("audience") != Some(&json!(self.as_str())))
            .then(|| with(sharing, "audience", json!(self.as_str())))
    }
}

/// `content` with `value` in `field`, everything else as it is.
pub(crate) fn with(content: &Value, field: &str, value: Value) -> Value {
    let mut next = content.as_object().cloned().unwrap_or_default();
    next.insert("v".into(), json!(1));
    next.insert(field.into(), value);
    Value::Object(next)
}

/// What becomes of a saved profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shared {
    /// Everyone can see it.
    Everyone,
    /// The user's contacts can.
    Contacts,
    /// The user shares it with nobody.
    Nobody,
    /// The homeserver has no such profile fields, or does not allow ours.
    Unsupported,
}

impl Shared {
    pub(crate) fn new(audience: Audience, supported: bool) -> Self {
        match (audience, supported) {
            (Audience::Nobody, _) => Self::Nobody,
            (_, false) => Self::Unsupported,
            (Audience::Everyone, true) => Self::Everyone,
            (Audience::Contacts, true) => Self::Contacts,
        }
    }
}

/// Who can see the own profile, for the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileSharing {
    pub audience: Audience,
    /// Whether the homeserver has profile fields and allows ours.
    pub supported: bool,
}

/// The two public fields; `None` for one that is not there.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Published {
    pub(crate) profile: Option<Value>,
    pub(crate) badges: Option<Value>,
}

impl Published {
    /// What is in somebody's profile.
    pub(crate) fn of(response: &get_profile::v3::Response) -> Self {
        Self {
            profile: response.data.get(PROFILE_FIELD).cloned(),
            badges: response.data.get(BADGES_FIELD).cloned(),
        }
    }

    /// What the account data of `me` asks for.
    pub(crate) fn wanted(me: &str, my_profile: &Value, sharing: &Value) -> Self {
        let audience = Audience::of(sharing);
        if audience == Audience::Nobody {
            return Self::default();
        }
        let badges = Badges::from_json(sharing.get("badges").unwrap_or(&Value::Null));
        let public = Self {
            profile: DiddyProfile::from_json(my_profile.get("profile").unwrap_or(&Value::Null))
                .map(|profile| profile.to_json()),
            badges: (!badges.is_empty()).then(|| badges.to_json()),
        };
        if audience == Audience::Contacts {
            return public.sealed(me, sharing);
        }
        public
    }

    /// Both fields in one that only contacts can read; nothing while there is
    /// no key yet.
    fn sealed(self, me: &str, sharing: &Value) -> Self {
        if self == Self::default() {
            return self;
        }
        let content = json!({ PROFILE: self.profile, BADGES: self.badges });
        Self {
            profile: Circle::of(sharing).and_then(|circle| seal(&circle.key, me, &content)),
            badges: None,
        }
    }

    /// What `user` has in the fields, those for contacts opened with `keys`.
    pub(crate) fn opened(self, user: &str, keys: &KnownKeys) -> Self {
        let opened = |field: &Value| {
            let mut content = open(keys.get(user, sealed_with(field)?)?, user, field)?;
            let mut take = |name| Some(content.get_mut(name)?.take()).filter(|v| !v.is_null());
            Some(Self {
                profile: take(PROFILE),
                badges: take(BADGES),
            })
        };
        let opened = self.profile.as_ref().and_then(opened);
        opened.unwrap_or(self)
    }

    /// The fields that differ from `other`, with their value here.
    fn changes_from(&self, other: &Self) -> Vec<(&'static str, Option<Value>)> {
        [
            (PROFILE_FIELD, &self.profile, &other.profile),
            (BADGES_FIELD, &self.badges, &other.badges),
        ]
        .into_iter()
        .filter(|(_, wanted, there)| wanted != there)
        .map(|(field, wanted, _)| (field, wanted.clone()))
        .collect()
    }
}

/// Brings the public fields in line with the account data.
///
/// Another device may change the account data between our reading it and our
/// writing the fields, and be done before us: our fields would then be the
/// last and wrong ones, public although the user has just chosen "Nobody". So
/// the account data is read again after every write, until nothing is new.
#[derive(Clone, Debug)]
pub(crate) struct Publisher {
    /// The fields as they are on the server.
    there: Published,
}

impl Publisher {
    pub(crate) fn new(there: Published) -> Self {
        Self { there }
    }

    /// What to write after reading `wanted` from the account data. Nothing:
    /// done. Otherwise read again once it is written.
    pub(crate) fn next(&mut self, wanted: Published) -> Vec<(&'static str, Option<Value>)> {
        let changes = wanted.changes_from(&self.there);
        self.there = wanted;
        changes
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::contacts::ProfileKey;

    const ME: &str = "@alice:example.org";

    fn my_profile(bio: &str) -> Value {
        json!({ "v": 1, "ts": 5, "profile": { "v": 1, "bio": bio } })
    }

    #[test]
    fn everyone_sees_the_profile_unless_told_otherwise() {
        for sharing in [Value::Null, json!({}), json!({ "audience": "everyone" })] {
            assert_eq!(Audience::of(&sharing), Audience::Everyone, "{sharing}");
        }
        // The last ones: from a newer Diddy, and broken.
        for audience in [json!("nobody"), json!("family"), json!(null), json!(3)] {
            let sharing = json!({ "audience": audience });
            assert_eq!(Audience::of(&sharing), Audience::Nobody, "{sharing}");
        }
    }

    #[test]
    fn choosing_an_audience_keeps_the_rest() {
        let sharing = json!({ "v": 1, "audience": "nobody", "future": 1 });
        assert_eq!(Audience::Nobody.put_into(&sharing), None);
        assert_eq!(
            Audience::Everyone.put_into(&sharing),
            Some(json!({ "v": 1, "audience": "everyone", "future": 1 }))
        );
        assert_eq!(
            Audience::Nobody.put_into(&Value::Null),
            Some(json!({ "v": 1, "audience": "nobody" }))
        );
    }

    #[test]
    fn nothing_is_public_for_nobody() {
        let sharing = |audience: &str| {
            json!({
                "audience": audience, "declined": { "g.fire|@eve:x": 3 },
                "badges": { "v": 1, "held": [{ "id": "g.star" }] },
            })
        };
        let public = Published::wanted(ME, &my_profile("hi"), &sharing("everyone"));
        assert_eq!(public.profile, Some(json!({ "v": 1, "bio": "hi" })));
        // What the user turned down is nobody's business.
        assert_eq!(
            public.badges,
            Some(json!({ "v": 1, "held": [{ "id": "g.star" }] }))
        );
        assert_eq!(
            Published::wanted(ME, &my_profile("hi"), &sharing("nobody")),
            Published::default()
        );
        // Somebody without either gets no fields.
        assert_eq!(
            Published::wanted(ME, &Value::Null, &Value::Null),
            Published::default()
        );
    }

    #[test]
    fn contacts_get_both_parts_in_one_field() {
        let mut sharing = json!({
            "audience": "contacts", "badges": { "v": 1, "held": [{ "id": "g.star" }] },
        });
        // Rather nothing than something everybody can read.
        let wanted = |sharing: &Value| Published::wanted(ME, &my_profile("hi"), sharing);
        assert_eq!(wanted(&sharing), Published::default());

        let key = ProfileKey::new([1; 32]);
        sharing["contacts"] = json!({ "key": key.to_text(), "members": [] });
        let public = wanted(&sharing);
        assert_eq!(public.badges, None);
        assert_eq!(public, wanted(&sharing));
        // Without the key it is no profile at all.
        let closed = public.clone().opened(ME, &KnownKeys::default());
        assert!(
            closed
                .profile
                .as_ref()
                .and_then(DiddyProfile::from_json)
                .is_none()
        );

        let mut keys = KnownKeys::default();
        keys.add(ME, key);
        let opened = public.opened(ME, &keys);
        assert_eq!(opened.profile, Some(json!({ "v": 1, "bio": "hi" })));
        assert_eq!(
            opened.badges,
            Some(json!({ "v": 1, "held": [{ "id": "g.star" }] }))
        );
        // What is for everyone needs no key.
        let open = Published::wanted(ME, &my_profile("hi"), &Value::Null);
        assert_eq!(open.clone().opened(ME, &keys), open);
    }

    #[test]
    fn only_what_differs_is_written() {
        let wanted = |bio| Published::wanted(ME, &my_profile(bio), &Value::Null);
        let mut publisher = Publisher::new(wanted("old"));
        assert!(publisher.next(wanted("old")).is_empty());
        assert_eq!(
            publisher.next(wanted("new")),
            [(PROFILE_FIELD, Some(json!({ "v": 1, "bio": "new" })))]
        );
        assert!(publisher.next(wanted("new")).is_empty());
        assert_eq!(
            publisher.next(Published::default()),
            [(PROFILE_FIELD, None)]
        );
    }

    #[test]
    fn a_server_without_the_fields_shares_nothing() {
        assert_eq!(Shared::new(Audience::Everyone, true), Shared::Everyone);
        assert_eq!(Shared::new(Audience::Everyone, false), Shared::Unsupported);
        assert_eq!(Shared::new(Audience::Contacts, false), Shared::Unsupported);
        assert_eq!(Shared::new(Audience::Nobody, false), Shared::Nobody);
    }
}
