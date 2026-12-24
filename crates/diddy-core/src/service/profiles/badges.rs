//! Badge definitions and awards use the same state/message transport as profiles.

use anyhow::{Context, Result, bail};
use matrix_sdk::ruma::{UserId, events::room::member::MembershipState};
use matrix_sdk::{Client, Room};
use tracing::warn;

use super::{Core, CoreFuture, now_ms, options_rooms, write_options_event};
use crate::profile::badges::{self, BadgeEdit, BadgeReceipt, BadgeWrite};
use crate::profile::{BADGE_AWARD_EVENT, BADGE_DEF_EVENT, Badge};

impl Core {
    pub fn badge_library(&self) -> CoreFuture<Vec<Badge>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut rooms = Vec::new();
            for room in options_rooms(&client, &core.inner.profiles.light_rooms()) {
                rooms.push((*core.room_badges(&room).await).clone());
            }
            Ok(badges::library(&rooms))
        })
    }

    /// New badges go to every options room. Awards to others go only to
    /// rooms they share with us, so their ID stays within those rooms.
    pub fn update_badge(&self, edit: BadgeEdit) -> CoreFuture<BadgeReceipt> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let me = client.user_id().context("not logged in")?;
            let plan = badges::prepare(edit, me.as_str(), now_ms(), rand::random())?;
            let recipient = UserId::parse(&plan.recipient)?;
            let profiles = &core.inner.profiles;
            let _writing = profiles.writing.lock().await;
            let rooms = options_rooms(&client, &profiles.light_rooms());
            if rooms.is_empty() {
                bail!(diddy_i18n::t!(
                    "Join or create a Diddy Options room before sharing badges."
                ));
            }
            let mut written = 0;
            let mut failed = 0;
            let mut last_error = None;
            for room in rooms {
                if recipient != me {
                    match room.get_member(&recipient).await {
                        Ok(Some(member)) if *member.membership() == MembershipState::Join => {}
                        Ok(_) => continue,
                        Err(err) => {
                            failed += 1;
                            last_error = Some(crate::tasks::error(err));
                            continue;
                        }
                    }
                }
                match write_badge(&client, &room, &plan).await {
                    Ok(()) => written += 1,
                    Err(err) => {
                        warn!(room_id = %room.room_id(), "sharing a badge failed: {err:#}");
                        failed += 1;
                        last_error = Some(err);
                    }
                }
                // A definition may have succeeded even if its award failed.
                let scan_lock = profiles.badge_scan_lock(room.room_id().as_str());
                let _scan = scan_lock.lock().await;
                if let Ok(mut cache) = profiles.badges.lock() {
                    cache.remove(room.room_id().as_str());
                }
            }
            profiles.invalidate(&plan.recipient);
            if written == 0 {
                if let Some(err) = last_error {
                    return Err(err.context(diddy_i18n::t!("Could not share the badge.")));
                }
                bail!(diddy_i18n::t!(
                    "This user does not share a Diddy Options room with you."
                ));
            }
            Ok(BadgeReceipt {
                recipient: plan.recipient,
                id: plan.id,
                failed_rooms: failed,
            })
        })
    }
}

pub(super) async fn write_badge(client: &Client, room: &Room, plan: &BadgeWrite) -> Result<()> {
    if let Some(def) = &plan.definition {
        write_options_event(client, room, BADGE_DEF_EVENT, &plan.id, def).await?;
    }
    write_options_event(client, room, BADGE_AWARD_EVENT, &plan.key, &plan.award).await
}
