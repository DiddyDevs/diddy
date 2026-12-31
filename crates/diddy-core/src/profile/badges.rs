//! Badges, and who gave them.
//!
//! Everybody can only write their own profile, so an award has two halves:
//! the giver's profile says "I gave this badge to that person", the holder's
//! says "I have this badge from that person". A card shows a badge only if
//! both do. Giving yourself a badge needs one half.
//!
//! Both are in the public field [`BADGES_FIELD`](super::BADGES_FIELD):
//! ```json
//! { "v": 1,
//!   "held":  [{ "id": "g.star" }, { "id": "c.…", "by": "@bob:example.org" }],
//!   "given": { "g.fire|@eve:example.org": 1700000000000 },
//!   "defs":  { "c.…": { "name": "Wave", "emoji": "🌊" } } }
//! ```
//! The holder's Diddy takes a badge by itself once it sees the giver's half,
//! and notes the ones the user took off, so that they do not come back.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail, ensure};
use matrix_sdk::ruma::UserId;
use serde_json::{Map, Value, json};

use super::sharing::{Audience, with};
use super::{
    Badge, GLOBAL_BADGES, MAX_KEY_LENGTH, MAX_SHOWN_BADGES, award_key, badge_id_owner_tag,
    global_badge, owner_tag, parse_award_key, safe_color, sanitize_badge_def,
};

/// To-device message to somebody who was given a badge: look at the profile of
/// whoever sent this. It says nothing else, so there is nothing to forge.
pub const BADGE_GIVEN_EVENT: &str = "app.diddy.badge_given";

/// The field shares 64 KiB with the rest of the Matrix profile.
const MAX_FIELD_CHARS: usize = 24 * 1024;
const MAX_HELD: usize = 100;
const MAX_GIVEN: usize = 300;
const MAX_DEFS: usize = 50;
const MAX_DECLINED: usize = 300;
/// Of so many other people the profile is read to show somebody's badges.
const MAX_GIVERS: usize = 12;

/// A badge somebody says they have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) id: String,
    /// `None`: they gave it to themselves.
    pub(crate) by: Option<String>,
}

/// The badge field of one profile.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Badges {
    pub(crate) held: Vec<Held>,
    /// When a badge was given to somebody else, by [`award_key`].
    given: BTreeMap<String, u64>,
    /// The badges this person made, by ID.
    defs: BTreeMap<String, Map<String, Value>>,
}

fn is_badge_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && !id.contains('|')
}

fn times(raw: Option<&Value>, max: usize) -> BTreeMap<String, u64> {
    let entries = raw.and_then(Value::as_object).into_iter().flatten();
    entries
        .filter(|(key, _)| {
            key.len() <= MAX_KEY_LENGTH
                && parse_award_key(key)
                    .is_some_and(|(id, user)| is_badge_id(id) && UserId::parse(user).is_ok())
        })
        .filter_map(|(key, at)| Some((key.clone(), at.as_u64()?)))
        .take(max)
        .collect()
}

impl Badges {
    /// Reads the field; what is not valid is left out.
    pub(crate) fn from_json(raw: &Value) -> Self {
        if raw.to_string().len() > MAX_FIELD_CHARS {
            return Self::default();
        }
        let mut held: Vec<Held> = Vec::new();
        let entries = raw.get("held").and_then(Value::as_array);
        for entry in entries.into_iter().flatten() {
            let Some(id) = entry["id"].as_str().filter(|id| is_badge_id(id)) else {
                continue;
            };
            let by = match entry.get("by").map(|by| by.as_str()) {
                None => None,
                Some(Some(by)) if UserId::parse(by).is_ok() => Some(by.to_owned()),
                Some(_) => continue,
            };
            if held.len() < MAX_HELD && !held.iter().any(|known| known.id == id) {
                held.push(Held {
                    id: id.to_owned(),
                    by,
                });
            }
        }
        let defs = raw.get("defs").and_then(Value::as_object);
        Self {
            held,
            given: times(raw.get("given"), MAX_GIVEN),
            defs: (defs.into_iter().flatten())
                .filter_map(|(id, def)| Some((id.clone(), def.as_object()?.clone())))
                .filter(|(id, def)| is_badge_id(id) && sanitize_badge_def(def, id).is_some())
                .take(MAX_DEFS)
                .collect(),
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut out = json!({ "v": 1 });
        if !self.held.is_empty() {
            let held = self.held.iter().map(|held| match &held.by {
                Some(by) => json!({ "id": held.id, "by": by }),
                None => json!({ "id": held.id }),
            });
            out["held"] = held.collect();
        }
        if !self.given.is_empty() {
            out["given"] = json!(self.given);
        }
        if !self.defs.is_empty() {
            out["defs"] = json!(self.defs);
        }
        out
    }

    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The badge `id` as its owner `user` made it, whose field this is, or a
    /// built-in one. The ID of a badge says whose it is, so nobody can
    /// change somebody else's.
    fn badge(&self, user: &str, id: &str) -> Option<Badge> {
        global_badge(id).or_else(|| {
            let own = badge_id_owner_tag(id) == Some(owner_tag(user).as_str());
            sanitize_badge_def(self.defs.get(id).filter(|_| own)?, id)
        })
    }

    /// Whose profiles tell whether `user` has the badges this field says,
    /// those of the badges they want to show first.
    pub(crate) fn givers(&self, user: &str, shown: &[String]) -> Vec<String> {
        let mut givers = Vec::new();
        let (first, rest): (Vec<_>, Vec<_>) =
            self.held.iter().partition(|held| shown.contains(&held.id));
        for by in (first.into_iter().chain(rest)).filter_map(|held| held.by.as_deref()) {
            if by != user && givers.len() < MAX_GIVERS && !givers.iter().any(|known| known == by) {
                givers.push(by.to_owned());
            }
        }
        givers
    }
}

/// The badges of `user`, whose field is `field`: those the profiles of the
/// `givers` confirm. The `shown` ones come first, in their order.
pub(crate) fn badges_for_user<B: std::borrow::Borrow<Badges>>(
    user: &str,
    shown: &[String],
    field: &Badges,
    givers: &HashMap<String, B>,
) -> Vec<Badge> {
    let confirmed = |held: &Held| {
        let Some(by) = held.by.as_deref().filter(|by| *by != user) else {
            return field.badge(user, &held.id);
        };
        let giver = givers.get(by)?.borrow();
        giver.given.get(&award_key(&held.id, user))?;
        let mut badge = giver.badge(by, &held.id)?;
        badge.given_by = Some(by.to_owned());
        Some(badge)
    };
    let mut badges: Vec<Badge> = field.held.iter().filter_map(confirmed).collect();
    let place = |badge: &Badge| {
        let mut shown = shown.iter().take(MAX_SHOWN_BADGES);
        shown
            .position(|id| *id == badge.id)
            .unwrap_or(MAX_SHOWN_BADGES)
    };
    badges.sort_by_key(place);
    badges
}

/// The badges `user` can give, their own field being `field`: the built-in
/// ones and those they made, the newest first. Badges they have from others
/// follow, to take them off again.
pub(crate) fn library(user: &str, field: &Badges, held: Vec<Badge>) -> Vec<Badge> {
    let mut made: Vec<Badge> = (field.defs.keys())
        .filter_map(|id| field.badge(user, id))
        .collect();
    // The end of an ID is the time it was made.
    made.sort_by(|a, b| b.id.cmp(&a.id));
    let mut all: Vec<Badge> = (GLOBAL_BADGES.iter())
        .filter_map(|(id, ..)| global_badge(id))
        .chain(made)
        .collect();
    for badge in held {
        if !all.iter().any(|known| known.id == badge.id) {
            all.push(badge);
        }
    }
    all
}

#[derive(Clone, Debug)]
pub enum BadgeEdit {
    /// The one who makes a badge also gets it.
    Create {
        name: String,
        emoji: String,
        color: String,
    },
    Give {
        id: String,
        recipient: String,
    },
    /// The holder may take a badge off, whoever gave it.
    Remove {
        id: String,
    },
}

pub struct BadgeReceipt {
    pub recipient: String,
    pub id: String,
}

/// A checked [`BadgeEdit`], to make to the account data (maybe more than once,
/// see `account_lists`).
#[derive(Clone, Debug)]
pub(crate) struct BadgeWrite {
    pub(crate) id: String,
    pub(crate) recipient: String,
    me: String,
    now: u64,
    definition: Option<Map<String, Value>>,
    remove: bool,
}

pub(crate) fn prepare(edit: BadgeEdit, me: &str, now: u64, nonce: u64) -> Result<BadgeWrite> {
    let mut write = BadgeWrite {
        id: String::new(),
        recipient: me.to_owned(),
        me: me.to_owned(),
        now,
        definition: None,
        remove: false,
    };
    match edit {
        BadgeEdit::Create { name, emoji, color } => {
            let name = name.trim();
            let emoji = emoji.trim();
            if name.is_empty() || name.chars().count() > 32 || name.chars().any(char::is_control) {
                bail!(diddy_i18n::t!("Enter a badge name of 1 to 32 characters."));
            }
            if emoji.chars().count() > 8 || emoji.chars().any(char::is_control) {
                bail!(diddy_i18n::t!(
                    "Use up to eight characters for the badge emoji."
                ));
            }
            let mut def = Map::new();
            def.insert("name".into(), json!(name));
            if !emoji.is_empty() {
                def.insert("emoji".into(), json!(emoji));
            }
            if !color.trim().is_empty() {
                let color =
                    safe_color(&color).context(diddy_i18n::t!("Enter a colour like #7aa2f7."))?;
                def.insert("color".into(), json!(color));
            }
            write.id = format!("c.{}.{now:x}{nonce:016x}", owner_tag(me));
            write.definition = Some(def);
        }
        BadgeEdit::Give { id, recipient } => {
            let user = UserId::parse(recipient.trim())
                .context(diddy_i18n::t!("Enter a Matrix ID like @alex:example.org."))?;
            write.id = id;
            write.recipient = user.to_string();
        }
        BadgeEdit::Remove { id } => {
            write.id = id;
            write.remove = true;
        }
    }
    if !is_badge_id(&write.id) || award_key(&write.id, &write.recipient).len() > MAX_KEY_LENGTH {
        bail!(diddy_i18n::t!("Invalid badge or recipient ID."));
    }
    Ok(write)
}

/// The part of the account data about badges.
struct Account<'a> {
    sharing: &'a Value,
    badges: Badges,
    /// When the user took off a badge, by badge and giver.
    declined: BTreeMap<String, u64>,
}

impl<'a> Account<'a> {
    fn of(sharing: &'a Value) -> Self {
        Self {
            sharing,
            badges: own_badges(sharing),
            declined: times(sharing.get("declined"), MAX_DECLINED),
        }
    }

    fn into_content(mut self) -> Value {
        while self.declined.len() > MAX_DECLINED {
            let oldest = self.declined.iter().min_by_key(|(_, at)| **at);
            let Some(oldest) = oldest.map(|(key, _)| key.clone()) else {
                break;
            };
            self.declined.remove(&oldest);
        }
        let content = with(self.sharing, "badges", self.badges.to_json());
        with(&content, "declined", json!(self.declined))
    }
}

/// The badges in the account data [`super::sharing::SHARING_EVENT`].
pub(crate) fn own_badges(sharing: &Value) -> Badges {
    Badges::from_json(sharing.get("badges").unwrap_or(&Value::Null))
}

impl BadgeWrite {
    pub(crate) fn to_somebody_else(&self) -> bool {
        self.recipient != self.me
    }

    /// The account data after this; `None` if nothing changes.
    pub(crate) fn put_into(&self, sharing: &Value) -> Result<Option<Value>> {
        let mut account = Account::of(sharing);
        let badges = &mut account.badges;
        if self.remove {
            let Some(place) = badges.held.iter().position(|held| held.id == self.id) else {
                return Ok(None);
            };
            if let Some(by) = badges.held.remove(place).by {
                account.declined.insert(award_key(&self.id, &by), self.now);
            }
            return Ok(Some(account.into_content()));
        }
        if let Some(def) = &self.definition {
            badges.defs.insert(self.id.clone(), def.clone());
        }
        ensure!(
            badges.badge(&self.me, &self.id).is_some(),
            diddy_i18n::t!("Only the person who made this badge can give it.")
        );
        if self.to_somebody_else() {
            // Others could not check it.
            ensure!(
                Audience::of(sharing) == Audience::Everyone,
                diddy_i18n::t!(
                    "Not everyone can see your Diddy profile, so others could not check that this badge is from you. You can change this in Settings > Privacy."
                )
            );
            let key = award_key(&self.id, &self.recipient);
            badges.given.insert(key, self.now);
        } else if badges.held.iter().any(|held| held.id == self.id) {
            return Ok(None);
        } else {
            badges.held.push(Held {
                id: self.id.clone(),
                by: None,
            });
        }
        ensure!(
            badges.held.len() <= MAX_HELD
                && badges.given.len() <= MAX_GIVEN
                && badges.defs.len() <= MAX_DEFS
                && badges.to_json().to_string().len() <= MAX_FIELD_CHARS,
            diddy_i18n::t!("Your profile has no room for another badge.")
        );
        Ok(Some(account.into_content()))
    }
}

/// The own account data `sharing` with the badges that `giver`, whose field is
/// `theirs`, has given to `me`; `None` if there is nothing new.
pub(crate) fn accept(sharing: &Value, me: &str, giver: &str, theirs: &Badges) -> Option<Value> {
    if giver == me {
        return None;
    }
    let mut account = Account::of(sharing);
    let before = account.badges.held.len();
    for (key, at) in &theirs.given {
        let Some((id, _)) = parse_award_key(key).filter(|(_, recipient)| *recipient == me) else {
            continue;
        };
        let declined = account.declined.get(&award_key(id, giver));
        let held = &mut account.badges.held;
        if held.len() < MAX_HELD
            && !held.iter().any(|held| held.id == id)
            && declined.is_none_or(|declined| declined < at)
            && theirs.badge(giver, id).is_some()
        {
            held.push(Held {
                id: id.to_owned(),
                by: Some(giver.to_owned()),
            });
        }
    }
    let full = account.badges.to_json().to_string().len() > MAX_FIELD_CHARS;
    (account.badges.held.len() > before && !full).then(|| account.into_content())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "@alice:example.org";
    const THEM: &str = "@bob:example.org";
    const EVE: &str = "@eve:example.org";
    const NOW: u64 = 1_700_000_000_000;

    fn create(name: &str) -> BadgeEdit {
        BadgeEdit::Create {
            name: name.into(),
            emoji: "🌊".into(),
            color: "#AbC".into(),
        }
    }

    fn give(id: &str, recipient: &str) -> BadgeEdit {
        BadgeEdit::Give {
            id: id.into(),
            recipient: recipient.into(),
        }
    }

    fn remove(id: &str) -> BadgeEdit {
        BadgeEdit::Remove { id: id.into() }
    }

    /// The account data after `edit`, and the badge.
    fn edited(sharing: &Value, edit: BadgeEdit, me: &str, now: u64) -> (Value, String) {
        let write = prepare(edit, me, now, 1).unwrap();
        (write.put_into(sharing).unwrap().unwrap(), write.id)
    }

    fn shown(user: &str, sharing: &Value, giver: &str, theirs: &Value) -> Vec<Badge> {
        let givers = HashMap::from([(giver.to_owned(), own_badges(theirs))]);
        badges_for_user(user, &[], &own_badges(sharing), &givers)
    }

    #[test]
    fn a_new_badge_is_ones_own_and_in_the_library() {
        let (sharing, id) = edited(&Value::Null, create("  Wave "), ME, NOW);
        let field = own_badges(&sharing);
        let badges = badges_for_user(ME, &[], &field, &HashMap::<_, Badges>::new());
        assert_eq!(badges.len(), 1);
        assert_eq!((&badges[0].id, badges[0].name.as_str()), (&id, "Wave"));
        assert_eq!(badges[0].color.as_deref(), Some("#aabbcc"));
        assert_eq!(badges[0].given_by, None);

        let (sharing, newer) = edited(&sharing, create("Later"), ME, NOW + 1);
        let library = library(ME, &own_badges(&sharing), badges);
        let ids: Vec<_> = library.iter().map(|badge| badge.id.as_str()).collect();
        assert_eq!(ids[0], "g.star");
        assert_eq!(ids[41..], [newer.as_str(), id.as_str()]);
    }

    #[test]
    fn an_award_needs_both_profiles() {
        let (theirs, custom) = edited(&Value::Null, create("Wave"), THEM, 1);
        let (theirs, _) = edited(&theirs, give(&custom, ME), THEM, 100);
        let (theirs, _) = edited(&theirs, give("g.star", ME), THEM, 100);
        // Given, but not taken yet.
        assert!(shown(ME, &Value::Null, THEM, &theirs).is_empty());

        let mine = accept(&Value::Null, ME, THEM, &own_badges(&theirs)).unwrap();
        let badges = shown(ME, &mine, THEM, &theirs);
        let names: Vec<_> = badges.iter().map(|badge| badge.name.as_str()).collect();
        assert_eq!(names, ["Wave", "Star"]);
        assert!(
            badges
                .iter()
                .all(|badge| badge.given_by.as_deref() == Some(THEM))
        );
        // Nothing new the second time, and nothing for anybody else.
        assert_eq!(accept(&mine, ME, THEM, &own_badges(&theirs)), None);
        assert_eq!(accept(&Value::Null, EVE, THEM, &own_badges(&theirs)), None);

        // Somebody claims a badge that was never given.
        let claim = json!({ "badges": { "held": [{ "id": "g.star", "by": THEM }] } });
        assert!(shown(EVE, &claim, THEM, &theirs).is_empty());
        // The giver shares nothing any more.
        assert!(shown(ME, &mine, THEM, &Value::Null).is_empty());
    }

    #[test]
    fn a_badge_taken_off_stays_off_until_it_is_given_again() {
        let (theirs, _) = edited(&Value::Null, give("g.star", ME), THEM, 100);
        let mine = accept(&Value::Null, ME, THEM, &own_badges(&theirs)).unwrap();
        let (mine, _) = edited(&mine, remove("g.star"), ME, 200);
        assert!(own_badges(&mine).is_empty());
        assert_eq!(accept(&mine, ME, THEM, &own_badges(&theirs)), None);
        let (again, _) = edited(&theirs, give("g.star", ME), THEM, 300);
        assert!(accept(&mine, ME, THEM, &own_badges(&again)).is_some());
        // Nothing to take off.
        let write = prepare(remove("g.fire"), ME, 1, 1).unwrap();
        assert_eq!(write.put_into(&mine).unwrap(), None);
    }

    #[test]
    fn only_the_maker_can_define_and_give_a_badge() {
        let (theirs, custom) = edited(&Value::Null, create("Wave"), THEM, 1);
        let write = prepare(give(&custom, EVE), ME, 1, 1).unwrap();
        assert!(write.put_into(&Value::Null).is_err());
        // Not with a definition of one's own for it either.
        let fake = json!({ "badges": {
            "held": [{ "id": custom }],
            "given": { award_key(&custom, EVE): 5 },
            "defs": { &custom: { "name": "Fake" } },
        } });
        assert!(write.put_into(&fake).is_err());
        assert!(shown(ME, &fake, THEM, &theirs).is_empty());
        assert_eq!(accept(&Value::Null, EVE, ME, &own_badges(&fake)), None);
        // A built-in badge cannot be defined anew.
        let fake = json!({ "badges": {
            "held": [{ "id": "g.star" }], "defs": { "g.star": { "name": "Fake" } },
        } });
        assert_eq!(shown(ME, &fake, THEM, &theirs)[0].name, "Star");
    }

    #[test]
    fn giving_needs_a_public_profile() {
        let nobody = json!({ "audience": "nobody" });
        let write = |edit| prepare(edit, ME, 1, 1).unwrap().put_into(&nobody);
        assert!(write(give("g.star", THEM)).is_err());
        let own = write(give("g.star", ME)).unwrap().unwrap();
        assert_eq!(own["audience"], "nobody");
    }

    #[test]
    fn badges_to_show_come_first_and_their_givers_are_asked_first() {
        let held: Vec<_> = (0..20)
            .map(|n| json!({ "id": format!("g.{n}"), "by": format!("@u{n}:x.org") }))
            .chain([json!({ "id": "g.star" }), json!({ "id": "g.fire" })])
            .collect();
        let field = Badges::from_json(&json!({ "held": held }));
        let givers = field.givers(ME, &["g.19".into()]);
        assert_eq!(givers.len(), MAX_GIVERS);
        assert_eq!(givers[..2], ["@u19:x.org", "@u0:x.org"]);
        let shown = ["g.fire".to_owned(), "g.star".to_owned()];
        let badges = badges_for_user(ME, &shown, &field, &HashMap::<_, Badges>::new());
        let ids: Vec<_> = badges.iter().map(|badge| badge.id.as_str()).collect();
        assert_eq!(ids, ["g.fire", "g.star"]);
    }

    #[test]
    fn a_hostile_field_is_cut_down() {
        let field = Badges::from_json(&json!({
            "held": [
                { "id": "g.star" }, { "id": "g.star", "by": THEM }, { "id": "a|b" }, "g.fire",
                { "id": "g.fire", "by": "nobody" }, { "id": "g.fire", "by": 5 },
            ],
            "given": { "g.star": 1, "|@bob:example.org": 1, "g.star|bob": 1, "g.x|@bob:x.org": "1" },
            "defs": { "c.1": { "name": "" }, "c.2": [], "": { "name": "x" } },
        }));
        assert_eq!(
            field.to_json(),
            json!({ "v": 1, "held": [{ "id": "g.star" }] })
        );
        let held: Vec<_> = (0..500)
            .map(|n| json!({ "id": format!("g.{n}") }))
            .collect();
        assert_eq!(
            Badges::from_json(&json!({ "held": held })).held.len(),
            MAX_HELD
        );
        let big = json!({ "held": [{ "id": "g.star" }], "x": "x".repeat(MAX_FIELD_CHARS) });
        assert!(Badges::from_json(&big).is_empty());
    }

    #[test]
    fn edits_are_checked() {
        for bad in [
            give("g.star", "not an ID"),
            give("g.star|@other:x", THEM),
            create(" "),
            create(&"a".repeat(33)),
        ] {
            assert!(prepare(bad.clone(), ME, 0, 0).is_err(), "{bad:?}");
        }
    }
}
