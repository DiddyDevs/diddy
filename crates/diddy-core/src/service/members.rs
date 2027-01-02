//! The member list of the room whose member panel is open, kept up to date,
//! with the room's power tags and bots.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::tasks::task::JoinHandle;
use anyhow::{Context, Result};
use matrix_sdk::room::RoomMember;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::{OwnedUserId, RoomId, UserId};
use matrix_sdk::sync::RoomUpdate;
use matrix_sdk::{Room, RoomMemberships, RoomState};
use matrix_sdk_base::RoomMembersUpdate;
use serde_json::Value;
use tokio::sync::{
    broadcast::{Receiver, error::RecvError},
    watch,
};
use tracing::warn;

use super::member_moderation::action_levels;
use super::membership::power_level;
use super::{Core, CoreEvent};
use crate::asked_state::Record;
use crate::bot_announcements::{Announcement, RoomBots};
use crate::member_moderation::Moderator;
use crate::membership::{MemberSummary, Membership, RoomMembers, shown_name};
use crate::room_settings::{has_state_type, local_role_tags, role_tags, watch_role_tags};
use crate::senders::parse_tags;
use crate::tasks::time::{Instant, sleep, sleep_until};
use crate::timeline::{MemberProfile, member_profiles};

mod recent;

/// A busy room changes many members at once; they are reported together.
const SETTLE: Duration = Duration::from_millis(500);

/// A busy room leaves something out of almost every sync response, and the
/// server then has to send all its members again: not more often than this.
const GAP_PAUSE: Duration = Duration::from_secs(60);

/// From more changed members on, reading everybody at once is cheaper.
const MOST_PATCHED: usize = 50;

/// Somebody as the room knows them, see [`Core::room_people`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomPerson {
    pub name: String,
    pub avatar_url: Option<String>,
}

/// There is one member panel, so one watcher.
#[derive(Default)]
pub(super) struct MemberWatch {
    current: Mutex<Option<(String, bool, JoinHandle<()>)>>,
    recent: Mutex<recent::Recent>,
}

impl MemberWatch {
    fn lock(&self) -> MutexGuard<'_, Option<(String, bool, JoinHandle<()>)>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn watching_mode(&self, room_id: &str) -> Option<bool> {
        self.lock()
            .as_ref()
            .filter(|(id, _, _)| id == room_id)
            .map(|(_, include_historic, _)| *include_historic)
    }

    fn is_watching(&self, room_id: &str) -> bool {
        self.watching_mode(room_id).is_some()
    }

    pub(super) fn close(&self) {
        if let Some((_, _, task)) = self.lock().take() {
            task.abort();
        }
    }

    fn recent(&self) -> MutexGuard<'_, recent::Recent> {
        self.recent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops the lists that are only kept for going back to their rooms.
    pub(super) fn release_memory(&self) {
        self.recent().release();
    }

    /// The session ends or goes to the background.
    pub(super) fn clear(&self) {
        self.close();
        self.recent().end_session();
    }
}

impl Core {
    /// Sends [`CoreEvent::Members`] for `room_id` now and whenever its members
    /// or power levels change, until [`Core::close_members`] or the next call.
    /// For a room looked at a moment ago, the list it had then comes first.
    /// Loads active (joined and invited) members by default; call
    /// [`Core::open_all_members`] when historic left/kicked/banned members are
    /// requested.
    pub fn open_members(&self, room_id: String) {
        self.open_members_with(room_id, false);
    }

    /// Like [`Core::open_members`], also loading historic left, kicked and
    /// banned members.
    pub fn open_all_members(&self, room_id: String) {
        self.open_members_with(room_id, true);
    }

    fn open_members_with(&self, room_id: String, include_historic: bool) {
        // Not inside a spawned task, so a following `close_members` cannot
        // overtake it.
        let mut current = self.inner.members.lock();
        if let Some((_, _, task)) = current.take() {
            task.abort();
        }
        // Before the watcher asks for the client, so that it cannot take the
        // lists of one session for those of another.
        let session = self.inner.members.recent().session();
        let task = self.spawn(self.clone().watch_members(
            room_id.clone(),
            include_historic,
            session,
        ));
        *current = Some((room_id, include_historic, task));
    }

    /// The names and pictures of `users` in the room. Those this device does not
    /// know yet are left out if the homeserver does not answer.
    pub fn room_people(
        &self,
        room_id: String,
        users: Vec<String>,
    ) -> super::CoreFuture<HashMap<String, RoomPerson>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = super::membership::find_room(&client, &room_id)?;
            let users: Vec<_> = users
                .iter()
                .filter_map(|user| UserId::parse(user).ok())
                .collect();
            let known = |profiles: Option<HashMap<_, MemberProfile>>| profiles.unwrap_or_default();
            let mut profiles = known(member_profiles(&room, &users).await);
            if profiles.len() < users.len() {
                // The room's members were never loaded whole.
                if let Err(err) = room.members(RoomMemberships::JOIN).await {
                    warn!("loading the members of a call failed: {err}");
                }
                profiles = known(member_profiles(&room, &users).await);
            }
            Ok(profiles
                .into_iter()
                .map(|(user_id, profile)| {
                    let person = RoomPerson {
                        name: shown_name(profile.name.as_deref(), user_id.as_str()).to_owned(),
                        avatar_url: profile.avatar_url,
                    };
                    (user_id.to_string(), person)
                })
                .collect())
        })
    }

    /// The joined and invited members once, for autocomplete. Unlike
    /// [`Core::open_members`] it does not watch and does not disturb the
    /// member panel.
    pub fn room_members(&self, room_id: String) -> super::CoreFuture<RoomMembers> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = super::membership::find_room(&client, &room_id)?;
            let tags = local_role_tags(&room).await;
            let bots = core.inner.bots.known(room.room_id());
            load_members(&room, false, &tags, &bots).await
        })
    }

    /// [`Core::room_members`] as far as the store knows them, without asking the
    /// server: lazy loading only syncs the members that recent messages need, so
    /// this is what a menu shows until the whole list is here. `None` if the
    /// store has them all, as `room_members` then answers without the server.
    pub fn room_members_stored(&self, room_id: String) -> super::CoreFuture<Option<RoomMembers>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = super::membership::find_room(&client, &room_id)?;
            if room.are_members_synced() {
                return Ok(None);
            }
            let tags = local_role_tags(&room).await;
            let bots = core.inner.bots.known(room.room_id());
            read_members(&room, false, &tags, &bots, false)
                .await
                .map(Some)
        })
    }

    /// Every member once, also those who left, were kicked or are banned, for
    /// the room settings. Like [`Core::room_members`] it leaves the member
    /// panel alone, which may show another room.
    pub fn room_member_list(&self, room_id: String) -> super::CoreFuture<RoomMembers> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = super::membership::find_room(&client, &room_id)?;
            let tags = role_tags(&core.inner.role_tags, &room);
            let (tags, bots) = tokio::join!(tags, core.bots_once(&room));
            load_members(&room, true, &tags, &bots).await
        })
    }

    pub fn close_members(&self, room_id: &str) {
        if self.inner.members.is_watching(room_id) {
            self.inner.members.close();
        }
    }

    /// Reads the list again after a change of our own, ahead of sync.
    pub(super) fn reload_members(&self, room_id: &str) {
        // The list kept for going back is from before the change.
        self.inner.members.recent().forget(room_id);
        if let Some(include_historic) = self.inner.members.watching_mode(room_id) {
            self.open_members_with(room_id.to_owned(), include_historic);
        }
    }

    async fn watch_members(self, room_id: String, include_historic: bool, session: u64) {
        let room = async {
            let client = self.client().await?;
            let id = RoomId::parse(&room_id)?;
            let room = client.get_room(&id).context("unknown room")?;
            anyhow::Ok(room)
        }
        .await;
        let room = match room {
            Ok(found) => found,
            Err(err) => {
                self.emit(CoreEvent::Members {
                    room_id,
                    result: Err(format!("{err:#}")),
                });
                return;
            }
        };
        // What the panel has. Nothing after an error, so that the next change
        // reads everybody.
        let mut list = None;
        if room.state() != RoomState::Joined {
            self.inner.members.recent().forget(&room_id);
        } else if !include_historic {
            // Those who left are not in it, so it is no answer for them.
            list = self.inner.members.recent().get(session, &room_id);
        }
        if let Some(members) = &list {
            self.emit(CoreEvent::Members {
                room_id: room_id.clone(),
                result: Ok(Arc::clone(members)),
            });
        }
        let mut updates = PanelUpdates::new(&self, &room).await;
        let mut change = Change::Everybody;
        loop {
            let result = updates
                .read(&room, include_historic, &change, list.as_deref())
                .await;
            let news = match result {
                Ok(Some(members)) if list.as_deref() != Some(&members) => {
                    let members = Arc::new(members);
                    list = Some(members.clone());
                    if !include_historic {
                        let mut recent = self.inner.members.recent();
                        recent.keep(session, &room_id, members.clone());
                    }
                    Some(Ok(members))
                }
                Ok(_) => None,
                Err(err) => {
                    warn!("loading the members failed: {err:#}");
                    list = None;
                    Some(Err(diddy_i18n::t!(
                        "Could not load the members: {{error}}",
                        error = err
                    )))
                }
            };
            if let Some(result) = news {
                self.emit(CoreEvent::Members {
                    room_id: room_id.clone(),
                    result,
                });
            }
            let Some(next) = updates.changed().await else {
                return;
            };
            change = next;
        }
    }
}

/// Whom to read again.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Change {
    Everybody,
    Only(BTreeSet<OwnedUserId>),
}

/// What sync said about the members that the open list does not show yet, and
/// when to read it. Times count from when the panel was opened.
#[derive(Clone, Debug, Default)]
struct Pending {
    /// They may have changed.
    users: BTreeSet<OwnedUserId>,
    /// Anybody may have: the power levels are others, or sync cannot say who.
    all: bool,
    /// When the first of these changes came.
    since: Option<Duration>,
    /// When sync first left something out, so that the server has to be asked.
    gap: Option<Duration>,
    /// When everybody was read last.
    read: Duration,
}

impl Pending {
    fn members(&mut self, update: &RoomMembersUpdate, now: Duration) {
        match update {
            RoomMembersUpdate::Partial {
                user_ids,
                power_levels_changed,
            } => {
                self.users.extend(user_ids.iter().cloned());
                self.all |= *power_levels_changed;
            }
            RoomMembersUpdate::FullReload => self.all = true,
        }
        self.since.get_or_insert(now);
    }

    fn everybody(&mut self, now: Duration) {
        self.all = true;
        self.since.get_or_insert(now);
    }

    fn left_out(&mut self, now: Duration) {
        self.gap.get_or_insert(now);
    }

    fn gap_due(&self) -> Option<Duration> {
        self.gap
            .map(|gap| (gap + SETTLE).max(self.read + GAP_PAUSE))
    }

    /// When to [`Self::take`] what there is.
    fn due(&self) -> Option<Duration> {
        let changes = self.since.map(|since| since + SETTLE);
        changes.into_iter().chain(self.gap_due()).min()
    }

    fn take(&mut self, now: Duration) -> Change {
        let gap = self.gap_due().is_some_and(|due| due <= now);
        if self.all || gap || self.users.len() > MOST_PATCHED {
            return Change::Everybody;
        }
        self.since = None;
        Change::Only(std::mem::take(&mut self.users))
    }

    /// Everybody is read from now on, which covers all that came before.
    fn reading(&mut self, now: Duration) {
        *self = Self {
            read: now,
            ..Self::default()
        };
    }
}

/// What can change the open member list. Of a change of single members it says
/// whose it is, so that the others need not be read again.
struct PanelUpdates {
    shared: MemberUpdates,
    /// Sent once the members are stored.
    members: Receiver<RoomMembersUpdate>,
    pending: Pending,
    opened: Instant,
}

impl PanelUpdates {
    async fn new(core: &Core, room: &Room) -> Self {
        Self {
            members: room.room_member_updates_sender.subscribe(),
            shared: MemberUpdates::new(core, room).await,
            pending: Pending::default(),
            opened: Instant::now(),
        }
    }

    /// The list with `change`, or `None` if it is still like `known`.
    async fn read(
        &mut self,
        room: &Room,
        all: bool,
        change: &Change,
        known: Option<&RoomMembers>,
    ) -> Result<Option<RoomMembers>> {
        // An incomplete list is asked for again at every change.
        if let Change::Only(users) = change
            && let Some(known) = known.filter(|known| !known.incomplete)
        {
            match read_some(room, all, users, &self.shared.known_bots).await {
                Ok(changed) => return Ok(patched(known, changed)),
                Err(err) => warn!("reading the changed members failed: {err:#}"),
            }
        }
        self.read_everybody(room, all).await.map(Some)
    }

    async fn read_everybody(&mut self, room: &Room, all: bool) -> Result<RoomMembers> {
        self.pending.reading(self.opened.elapsed());
        // The answer of the server may be older than a gap from here on.
        self.shared.room = self.shared.room.resubscribe();
        let complete = sync_members(room).await;
        // All members that were announced until now are stored, also those the
        // line above brought, and are read below.
        self.members = self.members.resubscribe();
        let (tags, bots) = (self.shared.tags(), self.shared.bots());
        read_members(room, all, &tags, &bots, complete).await
    }

    /// Waits for the next change. `None` when there will be no more.
    async fn changed(&mut self) -> Option<Change> {
        loop {
            let due = self.pending.due().map(|due| self.opened + due);
            let settled = async {
                match due {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                result = self.shared.roles.changed() => {
                    return result.is_ok().then_some(Change::Everybody);
                }
                result = self.shared.bots.changed() => match result {
                    // Only a request that went out or came back.
                    Ok(()) if *self.shared.bots.borrow_and_update().known()
                        == self.shared.known_bots => {}
                    result => return result.is_ok().then_some(Change::Everybody),
                },
                result = self.members.recv() => {
                    let now = self.opened.elapsed();
                    match result {
                        Ok(update) => self.pending.members(&update, now),
                        Err(RecvError::Lagged(_)) => self.pending.everybody(now),
                        Err(RecvError::Closed) => return None,
                    }
                }
                result = self.shared.room.recv() => {
                    let now = self.opened.elapsed();
                    match result {
                        Ok(RoomUpdate::Joined { updates, .. }) if !updates.timeline.limited => {}
                        // One of those that were missed may have had a gap.
                        Ok(RoomUpdate::Joined { .. }) | Err(RecvError::Lagged(_)) => {
                            self.pending.left_out(now);
                        }
                        Ok(_) => self.pending.everybody(now),
                        Err(RecvError::Closed) => return None,
                    }
                }
                () = settled => return Some(self.pending.take(self.opened.elapsed())),
            }
        }
    }
}

/// Member and sender lists use the same local state, server role names and
/// bots. Subscribe before the first read so a change cannot fall between them.
pub(super) struct MemberUpdates {
    room: Receiver<RoomUpdate>,
    roles: watch::Receiver<Value>,
    bots: watch::Receiver<Record<Announcement>>,
    /// The bots last read.
    known_bots: RoomBots,
}

impl MemberUpdates {
    pub(super) async fn new(core: &Core, room: &Room) -> Self {
        Self {
            room: room.client().subscribe_to_room_updates(room.room_id()),
            bots: core.follow_bots(room),
            known_bots: RoomBots::default(),
            roles: watch_role_tags(&core.inner.role_tags, room).await,
        }
    }

    pub(super) fn tags(&mut self) -> Value {
        self.roles.borrow_and_update().clone()
    }

    pub(super) fn bots(&mut self) -> RoomBots {
        self.known_bots = self.bots.borrow_and_update().known().clone();
        self.known_bots.clone()
    }

    pub(super) async fn changed(&mut self) -> bool {
        loop {
            tokio::select! {
                result = self.roles.changed() => return result.is_ok(),
                result = self.bots.changed() => match result {
                    // Only a request that went out or came back.
                    Ok(()) if *self.bots.borrow_and_update().known() == self.known_bots => continue,
                    result => return result.is_ok(),
                },
                result = self.room.recv() => match result {
                    Ok(update) if !changes_members(&update) => continue,
                    Ok(_) | Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => return false,
                }
            }
        }
        sleep(SETTLE).await;
        self.room = self.room.resubscribe();
        true
    }
}

/// The members who joined, are invited or asked to join, and with `all` also those who left, were
/// kicked or were banned; with the room's power tags and bots.
async fn load_members(
    room: &Room,
    all: bool,
    tags: &Value,
    bots: &RoomBots,
) -> Result<RoomMembers> {
    let complete = sync_members(room).await;
    read_members(room, all, tags, bots, complete).await
}

/// Asks the server for the members unless all are stored, because sync only
/// sends those needed to show recent messages. Whether all are stored now.
async fn sync_members(room: &Room) -> bool {
    room.sync_members()
        .await
        .inspect_err(|err| warn!("fetching the members failed: {err:#}"))
        .is_ok()
}

/// The memberships that are listed.
fn listed(all: bool) -> RoomMemberships {
    let listed = RoomMemberships::ACTIVE | RoomMemberships::KNOCK;
    if all {
        listed | RoomMemberships::LEAVE | RoomMemberships::BAN
    } else {
        listed
    }
}

/// The list from what is stored, `complete` if that is everybody.
async fn read_members(
    room: &Room,
    all: bool,
    tags: &Value,
    bots: &RoomBots,
    complete: bool,
) -> Result<RoomMembers> {
    let (members, levels) = tokio::join!(
        room.members_no_sync(listed(all)),
        room.power_levels_or_default(),
    );
    let members = members.map_err(crate::tasks::error)?;
    let can_invite = levels.user_can_invite(room.own_user_id());
    let moderator = Moderator {
        own_power: power_level(levels.for_user(room.own_user_id())),
        levels: action_levels(&levels),
    };
    let bots = bots.users();
    Ok(RoomMembers {
        members: members
            .iter()
            .filter_map(|member| summary(member, &bots))
            .collect(),
        can_invite,
        moderator,
        incomplete: !complete,
        power_tags: parse_tags(tags),
    })
}

/// `users` as they are stored now; `None` for those who are not listed.
async fn read_some(
    room: &Room,
    all: bool,
    users: &BTreeSet<OwnedUserId>,
    bots: &RoomBots,
) -> Result<BTreeMap<String, Option<MemberSummary>>> {
    let (listed, bots) = (listed(all), bots.users());
    let mut changed = BTreeMap::new();
    for user in users {
        let member = room
            .get_member_no_sync(user)
            .await
            .map_err(crate::tasks::error)?
            .filter(|member| listed.matches(member.membership()))
            .and_then(|member| summary(&member, &bots));
        changed.insert(user.to_string(), member);
    }
    Ok(changed)
}

/// `None` for a membership this version does not know.
fn summary(member: &RoomMember, bots: &HashSet<String>) -> Option<MemberSummary> {
    let event = member.event();
    let user_id = member.user_id().to_string();
    Some(MemberSummary {
        membership: Membership::from_event(member.membership(), event.sender().as_str(), &user_id)?,
        since: event.origin_server_ts().map(|ts| ts.0.into()),
        bot: bots.contains(&user_id),
        reason: (*member.membership() == MembershipState::Knock)
            .then(|| event.reason().map(str::to_owned))
            .flatten(),
        display_name: crate::visible_text::clean_name(member.display_name()),
        avatar_url: member.avatar_url().map(|url| url.to_string()),
        power_level: power_level(member.power_level()),
        user_id,
    })
}

/// `list` with the `changed` members as they are now, `None` being somebody
/// who is not listed any more. `None` if that is what `list` says already:
/// sync repeats the members who wrote the messages it brings.
fn patched(
    list: &RoomMembers,
    mut changed: BTreeMap<String, Option<MemberSummary>>,
) -> Option<RoomMembers> {
    let known: HashMap<&str, &MemberSummary> = list
        .members
        .iter()
        .filter(|member| changed.contains_key(&member.user_id))
        .map(|member| (member.user_id.as_str(), member))
        .collect();
    changed.retain(|user_id, now| known.get(user_id.as_str()).copied() != now.as_ref());
    if changed.is_empty() {
        return None;
    }
    let mut members = Vec::with_capacity(list.members.len() + changed.len());
    for member in &list.members {
        match changed.remove(&member.user_id) {
            None => members.push(member.clone()),
            Some(now) => members.extend(now),
        }
    }
    members.extend(changed.into_values().flatten());
    Some(RoomMembers {
        members,
        power_tags: list.power_tags.clone(),
        ..*list
    })
}

/// Whether a sync update can have changed who is in the room or may do what.
/// Most are messages, and reading that again for each would be wasteful.
fn changes_members(update: &RoomUpdate) -> bool {
    let RoomUpdate::Joined { updates, .. } = update else {
        return true;
    };
    has_state_type(&updates.state, &updates.timeline.events, is_member_type)
}

pub(super) fn is_member_type(event_type: &str) -> bool {
    matches!(event_type, "m.room.member" | "m.room.power_levels")
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod sync_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn member(name: &str) -> MemberSummary {
        MemberSummary {
            user_id: format!("@{name}:x.org"),
            display_name: Some(name.to_owned()),
            avatar_url: None,
            power_level: 0,
            membership: Membership::Joined,
            since: Some(1),
            bot: false,
            reason: None,
        }
    }

    fn room(names: &[&str]) -> RoomMembers {
        RoomMembers {
            members: names.iter().map(|name| member(name)).collect(),
            can_invite: true,
            ..RoomMembers::default()
        }
    }

    fn now(name: &str, member: Option<MemberSummary>) -> (String, Option<MemberSummary>) {
        (format!("@{name}:x.org"), member)
    }

    fn partial(users: &[String], power_levels_changed: bool) -> RoomMembersUpdate {
        RoomMembersUpdate::Partial {
            user_ids: users
                .iter()
                .map(|user| UserId::parse(user).unwrap())
                .collect(),
            power_levels_changed,
        }
    }

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn only_the_changed_members_are_replaced() {
        let list = room(&["ann", "bob", "cleo"]);
        let renamed = MemberSummary {
            display_name: Some("Bobby".to_owned()),
            ..member("bob")
        };
        let changed = BTreeMap::from([
            now("ann", None),
            now("bob", Some(renamed.clone())),
            now("dan", Some(member("dan"))),
        ]);
        assert_eq!(
            patched(&list, changed),
            Some(RoomMembers {
                members: vec![renamed, member("cleo"), member("dan")],
                ..list
            })
        );
    }

    #[test]
    fn a_repeated_member_event_changes_nothing() {
        let list = room(&["ann", "bob"]);
        // Somebody who left is not in the list, and stays out of it.
        let changed = BTreeMap::from([now("ann", Some(member("ann"))), now("dan", None)]);
        assert_eq!(patched(&list, changed), None);
        assert_eq!(patched(&list, BTreeMap::new()), None);
    }

    #[test]
    fn those_who_left_are_listed_only_when_asked_for() {
        for (state, active, all) in [
            (MembershipState::Join, true, true),
            (MembershipState::Invite, true, true),
            (MembershipState::Knock, true, true),
            (MembershipState::Leave, false, true),
            (MembershipState::Ban, false, true),
        ] {
            assert_eq!(listed(false).matches(&state), active, "{state}");
            assert_eq!(listed(true).matches(&state), all, "{state}");
        }
    }

    #[test]
    fn changes_are_read_together() {
        let mut pending = Pending::default();
        assert_eq!(pending.due(), None);
        let (ann, bob) = ("@ann:x.org".to_owned(), "@bob:x.org".to_owned());
        pending.members(&partial(std::slice::from_ref(&ann), false), ms(1000));
        pending.members(&partial(std::slice::from_ref(&bob), false), ms(1400));
        assert_eq!(pending.due(), Some(ms(1500)));
        let both = [ann, bob].map(|user| UserId::parse(user).unwrap());
        assert_eq!(pending.take(ms(1500)), Change::Only(both.into()));
        assert_eq!(pending.due(), None);
    }

    #[test]
    fn everybody_is_read_when_anybody_may_have_changed() {
        let levels = partial(&[], true);
        let many: Vec<_> = (0..=MOST_PATCHED).map(|n| format!("@u{n}:x.org")).collect();
        for update in [levels, partial(&many, false), RoomMembersUpdate::FullReload] {
            let mut pending = Pending::default();
            pending.members(&update, ms(0));
            assert_eq!(pending.take(SETTLE), Change::Everybody, "{update:?}");
            pending.reading(SETTLE);
            assert_eq!(pending.due(), None);
        }
        let mut pending = Pending::default();
        pending.members(&partial(&many[1..], false), ms(0));
        assert!(matches!(pending.take(SETTLE), Change::Only(_)));
    }

    #[test]
    fn gaps_read_everybody_once_a_minute() {
        let mut pending = Pending::default();
        pending.reading(ms(1000));
        pending.left_out(ms(2000));
        pending.left_out(ms(3000));
        assert_eq!(pending.due(), Some(ms(1000) + GAP_PAUSE));
        // A change meanwhile does not wait for that, and does not end the wait.
        pending.members(&partial(&["@ann:x.org".to_owned()], false), ms(4000));
        assert_eq!(pending.due(), Some(ms(4500)));
        assert!(matches!(pending.take(ms(4500)), Change::Only(_)));
        let due = ms(1000) + GAP_PAUSE;
        assert_eq!(pending.due(), Some(due));
        assert_eq!(pending.take(due), Change::Everybody);
        pending.reading(due);
        assert_eq!(pending.due(), None);

        // After a quiet time it does not wait.
        let later = due + GAP_PAUSE * 2;
        pending.left_out(later);
        assert_eq!(pending.due(), Some(later + SETTLE));
    }

    #[test]
    fn only_member_and_power_level_events_reload() {
        assert!(is_member_type("m.room.member"));
        assert!(is_member_type("m.room.power_levels"));
        // Only the server response to a role change should reload the list.
        assert!(!is_member_type("in.cinny.room.power_level_tags"));
        // These reload it through the room's record of bots.
        assert!(!is_member_type("dev.diddy.bot"));
        assert!(!is_member_type("dev.diddy.commands"));
        assert!(!is_member_type("m.room.message"));
        assert!(!is_member_type("m.reaction"));
    }
}
