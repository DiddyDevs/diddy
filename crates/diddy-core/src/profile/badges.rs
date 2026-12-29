//! Badge library, validation and outgoing events. The library only offers
//! definitions the profile card would trust, including creator-bound IDs.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use matrix_sdk::ruma::UserId;
use serde_json::{Value, json};

use super::{
    Badge, Candidate, GLOBAL_BADGES, MAX_KEY_LENGTH, RoomBadges, award_key, global_badge,
    owner_tag, safe_color, sanitize_badge_def, trusted_definition,
};

/// Built-ins in display order, followed by the most recent custom definitions.
pub fn library(rooms: &[impl std::borrow::Borrow<RoomBadges>]) -> Vec<Badge> {
    let mut all = HashMap::<&str, Vec<Candidate>>::new();
    for room in rooms {
        for (id, versions) in &room.borrow().defs {
            if !id.starts_with("g.") && !id.is_empty() && !id.contains('|') {
                all.entry(id).or_default().extend_from_slice(versions);
            }
        }
    }
    let mut custom: Vec<_> = all
        .iter()
        .filter_map(|(id, versions)| {
            let version = trusted_definition(id, versions)?;
            Some((version, sanitize_badge_def(&version.content, id)?))
        })
        .collect();
    custom.sort_by(|(a, x), (b, y)| b.ts.cmp(&a.ts).then(x.id.cmp(&y.id)));
    let mut counts = HashMap::<&str, usize>::new();
    let custom = custom
        .into_iter()
        .filter_map(|(version, badge)| {
            let count = counts.entry(&version.sender).or_default();
            *count += 1;
            (*count <= 25).then_some(badge)
        })
        .take(300);
    GLOBAL_BADGES
        .iter()
        .filter_map(|(id, ..)| global_badge(id))
        .chain(custom)
        .collect()
}

#[derive(Clone, Debug)]
pub enum BadgeEdit {
    /// A new definition always includes an award to the creator.
    Create {
        name: String,
        emoji: String,
        color: String,
    },
    Give {
        id: String,
        recipient: String,
    },
    /// A recipient may remove a badge, regardless of who gave it.
    Remove {
        id: String,
    },
}

pub struct BadgeReceipt {
    pub recipient: String,
    pub id: String,
    pub failed_rooms: usize,
}

pub(crate) struct BadgeWrite {
    pub id: String,
    pub definition: Option<Value>,
    pub recipient: String,
    pub key: String,
    pub award: Value,
}

pub(crate) fn prepare(edit: BadgeEdit, sender: &str, now: u64, nonce: u64) -> Result<BadgeWrite> {
    let mut award = json!({"by": sender, "at": now});
    let (id, recipient, definition) = match edit {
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
            let mut def = json!({"createdBy":sender, "name":name});
            if !emoji.is_empty() {
                def["emoji"] = json!(emoji);
            }
            if !color.trim().is_empty() {
                def["color"] = json!(
                    safe_color(&color).context(diddy_i18n::t!("Enter a colour like #7aa2f7."))?
                );
            }
            let id = format!("c.{}.{now:x}{nonce:016x}", owner_tag(sender));
            (id, sender.to_owned(), Some(def))
        }
        BadgeEdit::Give { id, recipient } => {
            let user = UserId::parse(recipient.trim())
                .context(diddy_i18n::t!("Enter a Matrix ID like @alex:example.org."))?;
            (id, user.to_string(), None)
        }
        BadgeEdit::Remove { id } => {
            award = json!({});
            (id, sender.to_owned(), None)
        }
    };
    let key = award_key(&id, &recipient);
    if id.is_empty() || id.len() > 64 || id.contains('|') || key.len() > MAX_KEY_LENGTH {
        bail!(diddy_i18n::t!("Invalid badge or recipient ID."));
    }
    Ok(BadgeWrite {
        id,
        definition,
        recipient,
        key,
        award,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{BADGE_AWARD_EVENT, BADGE_DEF_EVENT, badges_for_user, ingest_event};

    const ME: &str = "@alice:example.org";
    const THEM: &str = "@bob:example.org";

    fn create(name: &str) -> BadgeEdit {
        BadgeEdit::Create {
            name: name.into(),
            emoji: "🌊".into(),
            color: "#AbC".into(),
        }
    }

    #[test]
    fn new_badges_are_self_awarded_and_only_the_creator_can_define_them() {
        let plan = prepare(create("  Wave "), ME, 200, 1).unwrap();
        let mut room = RoomBadges::default();
        for (kind, key, sender, content) in [
            (BADGE_DEF_EVENT, &plan.id, ME, plan.definition.unwrap()),
            (BADGE_DEF_EVENT, &plan.id, THEM, json!({"name":"Fake"})),
            (
                BADGE_DEF_EVENT,
                &"g.star".to_owned(),
                THEM,
                json!({"name":"Fake"}),
            ),
            (BADGE_AWARD_EVENT, &plan.key, ME, plan.award),
        ] {
            room.ingest(
                ingest_event(
                    &json!({"type":kind, "sender":sender, "state_key":key,
                "content":content, "origin_server_ts":200}),
                    200,
                )
                .unwrap(),
            );
        }
        let rooms = [room];
        let available = library(&rooms);
        assert_eq!(available.len(), 42);
        assert_eq!(available[0].name, "Star");
        assert_eq!(available[41].name, "Wave");
        assert_eq!(available[41].color.as_deref(), Some("#aabbcc"));
        assert_eq!(badges_for_user(ME, &[], &rooms), available[41..]);
    }

    #[test]
    fn awards_and_removals_use_the_recipient_as_part_of_the_key() {
        let award = |id: &str, recipient: &str| BadgeEdit::Give {
            id: id.into(),
            recipient: recipient.into(),
        };
        let plan = prepare(award("g.star", THEM), ME, 123, 0).unwrap();
        assert_eq!(plan.key, format!("g.star|{THEM}"));
        assert_eq!(plan.award, json!({"by":ME,"at":123}));
        let removal = prepare(
            BadgeEdit::Remove {
                id: "g.star".into(),
            },
            THEM,
            456,
            0,
        )
        .unwrap();
        assert_eq!(removal.key, plan.key);
        assert_eq!(removal.award, json!({}));
        assert!(prepare(award("g.star", "not an ID"), ME, 0, 0).is_err());
        assert!(prepare(award("g.star|@other:x", THEM), ME, 0, 0).is_err());
        assert!(prepare(create(" "), ME, 0, 0).is_err());
        assert!(prepare(create(&"a".repeat(33)), ME, 0, 0).is_err());
    }
}
