use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use web_time::{Duration, Instant};

use diddy_core::accounts::keep_in_background;
use diddy_core::{
    ConnectionProfile, Core, CoreEvent, CoreFuture, EncryptionStatus, IncomingCall,
    IncomingCallKind, InviteSummary, LeftRoomSummary, MatrixLink, NotificationDefaults, Presence,
    PresenceSettings, RoomSummary, RoomThreads, SessionState, SpaceSummary, SwitchedAccount,
    SyncState, UserPresence, UserProfile, VerificationFlow, VerificationId,
};
use gpui::prelude::*;
use gpui::{App, Entity, EventEmitter, Global, Task};

use crate::account_start_model::{self, AccountStarts, has_started};
use crate::audio::{AppSound, Audio};
use crate::call_state::{self, CallOver, CallUiState, SessionChange, over_text};
use crate::components::IdleTracker;
use crate::desktop::{self, Alert};
use crate::idle;
use crate::last_place_model::{Listing, Restore, SavedPlace};
use crate::membership_model::{Standing, standing};
use crate::outside_link_model::OutsideLink;
use crate::phone_alerts;
use crate::presence_watch::{self, PresenceWatch};
use crate::profile_cache_model::ProfileCache;
use crate::rail::{self, RailSelection, RailView, Unread};
use crate::recency::Recency;
use crate::room_activity_model::only_activity;
use crate::search_model::SearchScope;
use crate::toast_model::{self, Toast};
use crate::unsent_model::{Place, Unsent};
use crate::update_model::Updates;
use crate::visits_model::{Direction, Place as Visit, Visits};
use crate::waiting_room_model::{Ticket, WaitingRoom};
use crate::withdraw_model::{self, About, Notified};

/// A page shown in place of the selected room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    /// The public room directory.
    Explore,
    /// Starting a direct chat, behind "New Message".
    CreateChat,
    /// Everything a space lists, joined or not (its ID).
    Lobby(String),
    /// The Inbox's pages (see [`rail::INBOX_PAGES`]).
    Notifications,
    Invites,
    Saved,
    /// Message search, over the rooms the scope stands for.
    MessageSearch(SearchScope),
}

pub struct GlobalAppState(pub Entity<AppState>);

impl Global for GlobalAppState {}

/// Whether the window has the layout of a phone, for components without the state.
pub fn on_phone(cx: &App) -> bool {
    cx.try_global::<GlobalAppState>()
        .is_some_and(|state| state.0.read(cx).phone)
}

/// An event some view asked to show, see [`AppState::open_event`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventTarget {
    pub room_id: String,
    pub event_id: String,
    /// Tells a new request apart from one already handled, also for the same
    /// event.
    pub seq: u64,
}

/// Upper bounds for session-wide presence and profile maps so large Matrix
/// communities cannot grow UI heap memory without limit. Direct-chat partners
/// are kept beside these, and profiles on screen (see [`ProfileCache`]).
const MAX_CACHED_PROFILES: usize = 512;
const MAX_CACHED_PRESENCES: usize = 2048;

pub struct AppState {
    core: Core,
    pub session: SessionState,
    pub sync: SyncState,
    pub rooms: Vec<RoomSummary>,
    /// Bumped whenever `rooms` or `spaces` changes so views like QuickSearch
    /// skip rebuilding on unrelated `AppState` notifications.
    pub(crate) rooms_spaces_revision: u64,
    pub presences: HashMap<String, UserPresence>,
    presence_recency: Recency<String>,
    pub own_presence: PresenceSettings,
    /// Changes only when the member panel may need to regroup people.
    pub(crate) presence_generation: u64,
    /// Profiles loaded so far, by user id.
    pub profiles: HashMap<String, Arc<UserProfile>>,
    profile_cache: ProfileCache,
    presence_watch: PresenceWatch,
    /// People whose presence open panels and cards show, while those live.
    watched_people: Vec<Weak<[String]>>,
    /// What the times of `presence_watch` count from.
    started: Instant,
    /// MXC URI of the user's own avatar, fetched after signing in.
    pub own_avatar_url: Option<String>,
    pub selected_room: Option<String>,
    /// The latest request to show an event (search results, notifications,
    /// pins…); the timeline opens its room at it. See [`AppState::open_event`].
    pub event_target: Option<EventTarget>,
    /// The [`EventTarget::seq`] a timeline showed last. A timeline that is made afresh (a new
    /// window, another account) starts from it, not from the newest request: that one may have
    /// come just before it, from a click on a notification.
    pub(crate) shown_target: u64,
    /// A space opened as a room by its "Event Timeline" (developer tools).
    /// Spaces are not in [`Self::rooms`], so it keeps its own summary.
    space_room: Option<RoomSummary>,
    pub session_expired: bool,
    pub spaces: Vec<SpaceSummary>,
    /// The rail's order and folders as stored (`in.cinny.spaces`); see
    /// [`crate::space_order::rail_items`].
    pub space_order: Vec<diddy_core::space_order::RailItem>,
    /// Entry of the space rail; kept for the whole session.
    pub rail: RailSelection,
    /// What each rail entry showed when the user last left it.
    rail_views: HashMap<RailSelection, RailView>,
    /// The room or space to open as soon as it is listed, until the user goes elsewhere.
    waiting_room: WaitingRoom,
    /// The link another program opened, until its account is there.
    outside_link: OutsideLink,
    pub invites: Vec<InviteSummary>,
    /// Rooms where someone else is typing right now.
    pub typing_rooms: HashSet<String>,
    /// Whether the invitations of this session have arrived once; only later
    /// ones are news.
    invites_loaded: bool,
    pub left_rooms: Vec<LeftRoomSummary>,
    /// Whether the member panel is shown next to the room.
    pub show_members: bool,
    /// The window is as narrow as a phone and shows one column at a time, see
    /// [`crate::phone_model`].
    pub phone: bool,
    /// The tab with the user's own profile is on screen, not the lists `rail` stands for.
    pub you_tab: bool,
    /// The space the Spaces tab of a phone showed last.
    last_space: Option<String>,
    /// Counts the user's moves, see [`Self::user_moved`].
    moves: u64,
    /// Where the user has been.
    visits: Visits,
    restore_place: Restore,
    /// The sync has told of every room, see [`CoreEvent::RoomsListed`].
    rooms_listed: bool,
    /// What covers the room, if anything. Selecting a room or a rail entry
    /// closes it.
    pub page: Option<Page>,
    /// What Explore shows: Featured or a server's directory.
    pub explore: crate::explore_model::ExploreTarget,
    pub encryption: EncryptionStatus,
    /// Verification flows in the order they started, finished ones included
    /// until the user closes their dialog.
    pub verifications: Vec<VerificationFlow>,
    /// Closed flows; late events for them must not reopen the dialog.
    dismissed_verifications: HashSet<VerificationId>,
    window_focused: bool,
    /// The in-app notification toasts, the newest first; see
    /// [`crate::toast_model`].
    pub toasts: Vec<Toast>,
    /// The pointer is on the toast stack: no toast closes meanwhile.
    toasts_hovered: bool,
    /// What the notifications that were shown are about, of all accounts,
    /// to take them back once read or answered.
    notified: Notified,
    next_toast_stamp: u64,
    idle: IdleTracker,
    pub(crate) updates: Updates,
    pub calls: CallUiState,
    /// The account's notification rules; `None` until the core reports them.
    pub notification_defaults: Option<NotificationDefaults>,
    /// Counts account switches; views that keep per-account state start
    /// over when it changes.
    core_generation: u64,
    /// Number of the core on screen. Every core's events carry the number
    /// it was started with: they reach `apply` while that core is on screen,
    /// [`Self::apply_background`] while it runs in the background, and the
    /// pump of a core that is neither stops.
    core_serial: u64,
    /// The number the next core started gets.
    next_serial: u64,
    /// The other signed-in accounts, syncing in the background (#67).
    background: Vec<BackgroundSession>,
    account_starts: AccountStarts,
    /// The account switched to last; `None` for the one opened on start.
    pub switched_account: Option<ConnectionProfile>,
    /// The threads of the open room, with that room's id.
    threads: Option<(String, Rc<RoomThreads>)>,
}

/// A space as the room it also is, for its "Event Timeline".
fn space_as_room(space: &SpaceSummary) -> RoomSummary {
    RoomSummary {
        id: space.id.clone(),
        name: space.name.clone(),
        avatar_url: space.avatar_url.clone(),
        ..RoomSummary::default()
    }
}

/// Room IDs are unique. Once we find an open room, no later entry can
/// require a reopen request for that ID.
fn closed_room<'a>(
    mut rooms: impl Iterator<Item = &'a mut RoomSummary>,
    room_id: &str,
) -> Option<&'a mut RoomSummary> {
    rooms
        .find(|room| room.id == room_id)
        .filter(|room| room.is_closed)
}

/// How many invitations `now` has that `before` did not.
fn new_invite_count(before: &[InviteSummary], now: &[InviteSummary]) -> usize {
    now.iter()
        .filter(|invite| before.iter().all(|old| old.room_id != invite.room_id))
        .count()
}

/// What the UI keeps of an account that syncs in the background (#67): what
/// its badges, notifications and incoming calls need, and the state the
/// screen shows at once when the account is switched to.
pub struct BackgroundSession {
    serial: u64,
    pub(crate) core: Core,
    /// The account's name in the connection list, for while it is not
    /// signed in.
    name: String,
    pub(crate) session: SessionState,
    pub(crate) sync: SyncState,
    rooms: Vec<RoomSummary>,
    rooms_listed: bool,
    spaces: Vec<SpaceSummary>,
    invites: Vec<InviteSummary>,
    invites_loaded: bool,
    left_rooms: Vec<LeftRoomSummary>,
    encryption: EncryptionStatus,
    own_presence: PresenceSettings,
    notification_defaults: Option<NotificationDefaults>,
    pub(crate) session_expired: bool,
    calls: CallUiState,
}

impl BackgroundSession {
    pub(crate) fn has_invites(&self) -> Option<bool> {
        self.invites_loaded.then_some(!self.invites.is_empty())
    }

    fn new(serial: u64, core: Core, name: String) -> Self {
        Self {
            serial,
            core,
            name,
            session: SessionState::Restoring,
            sync: SyncState::Idle,
            rooms: Vec::new(),
            rooms_listed: false,
            spaces: Vec::new(),
            invites: Vec::new(),
            invites_loaded: false,
            left_rooms: Vec::new(),
            encryption: EncryptionStatus::default(),
            own_presence: PresenceSettings::default(),
            notification_defaults: None,
            session_expired: false,
            calls: CallUiState::default(),
        }
    }

    /// The kept state as the reports its core would make, and the calls. An
    /// expiry follows the session at once: nothing after it may be acted on
    /// as in a live one.
    fn replay(self) -> (Vec<CoreEvent>, CallUiState) {
        let mut events = vec![CoreEvent::Session(self.session)];
        if self.session_expired {
            events.push(CoreEvent::SessionExpired);
        }
        events.extend([
            CoreEvent::Sync(self.sync),
            CoreEvent::Encryption(self.encryption),
            CoreEvent::OwnPresence(self.own_presence),
        ]);
        events.extend(
            self.notification_defaults
                .map(CoreEvent::NotificationDefaults),
        );
        events.push(CoreEvent::Spaces(self.spaces));
        // Not yet reported: the first report must not count as news.
        if self.invites_loaded {
            events.push(CoreEvent::Invites(self.invites));
        }
        events.push(CoreEvent::LeftRooms(self.left_rooms));
        events.push(CoreEvent::Rooms(self.rooms));
        if self.rooms_listed {
            events.push(CoreEvent::RoomsListed);
        }
        (events, self.calls)
    }

    pub fn account_id(&self) -> String {
        self.core.account_id()
    }

    /// How notifications name the account: its Matrix ID once signed in.
    pub fn label(&self) -> &str {
        match &self.session {
            SessionState::LoggedIn { user_id, .. } => user_id,
            _ => &self.name,
        }
    }

    pub fn unread(&self) -> Unread {
        Unread::of_rooms(&self.rooms)
    }

    /// Whether its alerts may sound: signed in and not under Do Not Disturb
    /// or with notifications off.
    fn alerts_allowed(&self) -> bool {
        !self.session_expired && self.core.call_alerts_allowed()
    }
}

fn invite_notification(count: usize) -> (String, String) {
    (
        diddy_i18n::t!("Invitation").to_owned(),
        diddy_i18n::tn!(
            "You have {{count}} new invitation request.",
            "You have {{count}} new invitation requests.",
            count
        ),
    )
}

/// Whether a new room list of an account in the background is worth a redraw.
/// Its rooms are not on screen, only what is unread in it is (see
/// [`StateChange::AccountUnread`]); switching to it redraws everything.
fn background_unread_changed(before: &[RoomSummary], after: &[RoomSummary]) -> bool {
    Unread::of_rooms(before) != Unread::of_rooms(after)
}

/// The first known presence can enable the offline section, even if the
/// person is invisible.
fn member_group_changed(previous: Option<&UserPresence>, next: &UserPresence) -> bool {
    previous.map(standing) != Some(standing(next))
}

const MAX_STATE_BATCH: usize = 64;

/// Only these events update display or room-stream state without changing the
/// session or navigation. Observers can read the final state once per batch.
fn can_batch(event: &CoreEvent) -> bool {
    matches!(
        event,
        CoreEvent::Presence(_)
            | CoreEvent::Profile { .. }
            | CoreEvent::RoomTyping { .. }
            | CoreEvent::Timeline { .. }
            | CoreEvent::RoomSenders { .. }
            | CoreEvent::Pins { .. }
            | CoreEvent::Typing { .. }
            | CoreEvent::RoomThreads { .. }
    )
}

/// Never wait for more work. Keep the first event that needs its own GPUI
/// update for the next turn, so observers see the state before that event.
fn route_batch(
    first: CoreEvent,
    events: &async_channel::Receiver<CoreEvent>,
    pending: &mut Option<CoreEvent>,
    mut route: impl FnMut(CoreEvent) -> bool,
) -> bool {
    let batch = can_batch(&first);
    if !route(first) {
        return false;
    }
    if batch {
        for _ in 1..MAX_STATE_BATCH {
            let Ok(event) = events.try_recv() else { break };
            if !can_batch(&event) {
                *pending = Some(event);
                break;
            }
            if !route(event) {
                return false;
            }
        }
    }
    true
}

/// Whether a presence update changes nothing on screen: only the state and
/// the status message are shown. Servers repeat a user's presence each time
/// their last activity moves, and every redraw for it renders the whole window.
fn presence_shows_the_same(known: &UserPresence, reported: &UserPresence) -> bool {
    known.state == reported.state && known.status_msg == reported.status_msg
}

/// A Matrix preview fills an empty slot. Refreshes keep the existing
/// decorations and badges until the complete replacement arrives.
fn accept_profile(known: bool, preview: bool) -> bool {
    !known || !preview
}

/// Whether a profile answer repeats the one already known. Each visible
/// sender, member and room-list partner is asked for again every
/// [`PROFILE_TTL`](diddy_core::profile::PROFILE_TTL), and the answer is mostly
/// the same.
fn profile_repeats(known: Option<&UserProfile>, reported: &UserProfile) -> bool {
    known.is_some_and(|known| known == reported)
}

/// Timeline and typing events are forwarded as they come, so the timeline view
/// can update its list incrementally instead of re-reading all of the state.
/// Member lists go straight to the member panel.
impl EventEmitter<CoreEvent> for AppState {}

/// Changes that come often and concern few views. They are emitted instead of
/// notified: every view of the window observes [`AppState`], so a notify
/// redraws all of them, also the cached ones, and somebody typing in another
/// room must not cost a redraw of the messages on screen.
///
/// A view that shows one of these subscribes to it, usually with
/// [`redraw_on`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateChange {
    /// [`AppState::presences`] of this user.
    Presence(String),
    /// [`AppState::profile`] of this user, who is not the signed-in one.
    Profile(String),
    /// [`AppState::typing_rooms`].
    RoomTyping,
    /// [`AppState::toasts`] or whether the pointer is on them.
    Toasts,
    /// Who speaks or reacts in our call, or its ping.
    CallActivity,
    /// The last message, its time and the unread counts of [`AppState::rooms`], the member count
    /// and topic of those that are not selected, and nothing else about them. It follows each
    /// message, join or leave in any room, so it is not worth a redraw of everything.
    RoomActivity,
    /// The unread counts of an account in the background.
    AccountUnread,
    /// The threads of the selected room; `unread_changed` tells whether the
    /// header badge count or highlight changed.
    RoomThreads { unread_changed: bool },
}

impl EventEmitter<StateChange> for AppState {}

/// Redraws the view `cx` for the changes `shows` picks, in addition to what it
/// observes.
pub fn redraw_on<V: 'static>(
    state: &Entity<AppState>,
    cx: &mut Context<V>,
    shows: impl Fn(&V, &StateChange, &App) -> bool + 'static,
) {
    cx.subscribe(state, move |this, _, change: &StateChange, cx| {
        if shows(this, change, cx) {
            cx.notify();
        }
    })
    .detach();
}

/// Calls `changed` when the unread counts of the rooms may be others.
pub fn on_unread(state: &Entity<AppState>, cx: &mut App, changed: impl Fn(&mut App) + 'static) {
    let changed = Rc::new(changed);
    let again = changed.clone();
    cx.observe(state, move |_, cx| again(cx)).detach();
    cx.subscribe(state, move |_, change: &StateChange, cx| {
        if matches!(
            change,
            StateChange::RoomActivity | StateChange::AccountUnread
        ) {
            changed(cx);
        }
    })
    .detach();
}

/// A browser stops pushing for an account that is signed out or gone from it.
fn forget_push(account_id: &str) {
    #[cfg(target_family = "wasm")]
    crate::browser_notifications::forget_push(account_id);
    #[cfg(not(target_family = "wasm"))]
    let _ = account_id;
}

fn withdraw_on_session_end(notified: &mut Notified, core: &Core, event: &CoreEvent, cx: &App) {
    // Switching accounts also resets the view with Restoring.
    if matches!(
        event,
        CoreEvent::Session(SessionState::LoggedOut) | CoreEvent::SessionExpired
    ) {
        let id = core.account_id();
        forget_push(&id);
        for tag in notified.drain_account(&id) {
            desktop::withdraw_notification(&tag, cx);
        }
        desktop::dismiss_invite_notification(&id, cx);
    }
}

impl AppState {
    pub fn new(
        core: Core,
        events: async_channel::Receiver<CoreEvent>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::pump_events(events, 0, cx);
        Self::restore(&core, cx);
        // Its rooms come first, see `account_start_model`.
        Self::limit_account_start(0, cx);

        Self {
            core,
            session: SessionState::Restoring,
            sync: SyncState::Idle,
            rooms: Vec::new(),
            rooms_spaces_revision: 0,
            presences: HashMap::new(),
            presence_recency: Recency::default(),
            presence_generation: 0,
            own_presence: PresenceSettings::default(),
            profiles: HashMap::new(),
            profile_cache: ProfileCache::new(MAX_CACHED_PROFILES),
            presence_watch: PresenceWatch::default(),
            watched_people: Vec::new(),
            started: Instant::now(),
            own_avatar_url: None,
            selected_room: None,
            space_room: None,
            session_expired: false,
            spaces: Vec::new(),
            space_order: Vec::new(),
            rail: RailSelection::default(),
            rail_views: HashMap::new(),
            waiting_room: WaitingRoom::default(),
            outside_link: OutsideLink::default(),
            event_target: None,
            shown_target: 0,
            invites: Vec::new(),
            typing_rooms: HashSet::new(),
            invites_loaded: false,
            left_rooms: Vec::new(),
            show_members: false,
            phone: false,
            you_tab: false,
            last_space: None,
            moves: 0,
            visits: Visits::default(),
            restore_place: Restore::default(),
            rooms_listed: false,
            page: None,
            explore: Default::default(),
            encryption: EncryptionStatus::default(),
            verifications: Vec::new(),
            dismissed_verifications: HashSet::new(),
            window_focused: false,
            toasts: Vec::new(),
            toasts_hovered: false,
            notified: Notified::default(),
            next_toast_stamp: 0,
            idle: IdleTracker::new(idle::idle_after(), Instant::now()),
            updates: Updates::default(),
            calls: CallUiState::default(),
            notification_defaults: None,
            core_generation: 0,
            core_serial: 0,
            next_serial: 1,
            background: Vec::new(),
            account_starts: AccountStarts::new(0),
            switched_account: None,
            threads: None,
        }
    }

    /// Applies the events of the core numbered `serial` as long as it is on
    /// screen or in the background.
    fn pump_events(
        events: async_channel::Receiver<CoreEvent>,
        serial: u64,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let mut next = events.recv().await.ok();
            while let Some(event) = next {
                let mut pending = None;
                let alive = this.update(cx, |state, cx| {
                    route_batch(event, &events, &mut pending, |event| {
                        state.route(serial, event, cx)
                    })
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
                next = match pending {
                    Some(event) => Some(event),
                    None => events.recv().await.ok(),
                };
            }
        })
        .detach();
    }

    #[cfg(not(target_family = "wasm"))]
    fn core_of(&self, serial: u64) -> Option<&Core> {
        if serial == self.core_serial {
            return Some(&self.core);
        }
        let account = self.background.iter().find(|a| a.serial == serial)?;
        Some(&account.core)
    }

    /// Hands an event to the screen or to the background account whose core
    /// sent it. `false` once that core is neither.
    fn route(&mut self, serial: u64, event: CoreEvent, cx: &mut Context<Self>) -> bool {
        #[cfg(not(target_family = "wasm"))]
        if let Some(observer) = cx.try_global::<crate::automation::Observer>()
            && let Some(core) = self.core_of(serial)
        {
            (observer.0)(core, &event);
        }
        let started = if serial == self.core_serial {
            self.apply(event, cx);
            has_started(
                &self.session,
                self.session_expired,
                &self.sync,
                !self.rooms.is_empty(),
            )
        } else if let Some(index) = self.background.iter().position(|a| a.serial == serial) {
            self.apply_background(index, event, cx);
            let account = &self.background[index];
            has_started(
                &account.session,
                account.session_expired,
                &account.sync,
                !account.rooms.is_empty(),
            )
        } else {
            return false;
        };
        if started {
            self.account_start_over(serial, cx);
        }
        true
    }

    /// Lets the next account start if the core `serial` takes too long.
    fn limit_account_start(serial: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(account_start_model::LONGEST_WAIT)
                .await;
            this.update(cx, |state, cx| state.account_start_over(serial, cx))
                .ok();
        })
        .detach();
    }

    fn account_start_over(&mut self, serial: u64, cx: &mut Context<Self>) {
        if self.account_starts.over(serial) {
            self.start_next_account(cx);
        }
    }

    fn take_serial(&mut self) -> u64 {
        let serial = self.next_serial;
        self.next_serial += 1;
        serial
    }

    /// Starts the next of the other signed-in accounts in the background
    /// (#67); the one after it follows from [`Self::account_start_over`]. The
    /// list is read each time: accounts are deleted and signed out meanwhile.
    fn start_next_account(&self, cx: &mut Context<Self>) {
        let list = self.core.connection_profiles();
        cx.spawn(async move |this, cx| {
            let profiles = match list.await {
                Ok(profiles) => profiles,
                Err(err) => {
                    tracing::warn!("listing the accounts failed: {err:#}");
                    this.update(cx, |state, cx| {
                        state.account_starts.finish();
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let next = this.update(cx, |state, cx| {
                let mut ids = diddy_core::accounts::background_ids(&profiles);
                ids.retain(|id| state.background.iter().all(|a| a.account_id() != *id));
                let Some(id) = state.account_starts.next(ids) else {
                    cx.notify();
                    return None;
                };
                Some((id.clone(), state.core.open_in_background(id)))
            });
            let Ok(Some((id, open))) = next else {
                return;
            };
            let name = profiles
                .iter()
                .find(|profile| profile.id == id)
                .map(|profile| profile.name.clone())
                .unwrap_or_default();
            let opened = open.await;
            this.update(cx, |state, cx| {
                let added = match opened {
                    Ok(opened) => state.add_background(opened, name, cx),
                    Err(err) => {
                        tracing::warn!("starting an account in the background failed: {err:#}");
                        false
                    }
                };
                if !added {
                    state.start_next_account(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adopts a core started by [`Core::open_in_background`] and restores its
    /// session, unless the account is on screen or running already by now.
    /// Returns whether it did.
    fn add_background(
        &mut self,
        opened: diddy_core::BackgroundAccount,
        name: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = opened.core.account_id();
        if id == self.core.account_id()
            || self.background.iter().any(|a| a.account_id() == id)
            || !keep_in_background(self.background.len())
        {
            return false;
        }
        let serial = self.take_serial();
        if !self.account_starts.started(&id, serial) {
            return false;
        }
        tracing::info!(account = id, "syncing an account in the background");
        let core = opened.core;
        crate::apply_settings_to_core(&core, &crate::settings::current(cx), false);
        Self::pump_events(opened.events, serial, cx);
        Self::restore(&core, cx);
        self.background
            .push(BackgroundSession::new(serial, core, name));
        Self::limit_account_start(serial, cx);
        cx.notify();
        true
    }

    pub(crate) fn background_restored(&self) -> bool {
        self.account_starts.finished()
    }

    /// The accounts syncing in the background.
    pub fn background_accounts(&self) -> &[BackgroundSession] {
        &self.background
    }

    /// What is unread in the account `id` while it is in the background.
    pub fn account_unread(&self, id: &str) -> Option<Unread> {
        self.background
            .iter()
            .find(|account| account.account_id() == id)
            .map(BackgroundSession::unread)
    }

    /// What is unread in all accounts in the background together, for the badge
    /// on the user's own picture.
    pub fn other_accounts_unread(&self) -> Unread {
        self.background.iter().map(BackgroundSession::unread).sum()
    }

    /// Pushes the settings the cores enforce to every account's core; only
    /// the one on screen checks for updates.
    pub(crate) fn apply_settings_to_cores(&self, settings: &diddy_core::settings::Settings) {
        crate::apply_settings_to_core(&self.core, settings, true);
        for account in &self.background {
            crate::apply_settings_to_core(&account.core, settings, false);
        }
    }

    /// Whether an account's running client was built with another value of
    /// "Only verified devices" for messages than `setting`.
    pub(crate) fn message_trust_pending(&self, setting: bool) -> bool {
        std::iter::once(&self.core)
            .chain(self.background.iter().map(|account| &account.core))
            .any(|core| core.message_verified_devices_only_in_force() != setting)
    }

    /// Opens the account `id` in place of the one on screen. The one on
    /// screen goes on syncing in the background while there is room there;
    /// an account already running there is shown at once.
    pub fn open_account(&mut self, id: String, cx: &mut Context<Self>) -> Task<anyhow::Result<()>> {
        self.waiting_room.left();
        let running = self
            .background
            .iter()
            .find(|account| account.account_id() == id)
            .map(|account| account.core.clone());
        self.account_starts.opened(&id);
        let others = self.background.len() - usize::from(running.is_some());
        let switch = self
            .core
            .switch_account(id, running, keep_in_background(others));
        cx.spawn(async move |this, cx| {
            let switched = switch.await?;
            this.update(cx, |state, cx| state.switch_account(switched, cx))?;
            Ok(())
        })
    }

    /// Opens the account `id` and then, as a click on one of its
    /// notifications asks, the room `room_id` or (`None`) its invitations. In the room,
    /// `event_id` is the message to show.
    pub fn open_account_at(
        &mut self,
        ticket: Ticket,
        id: &str,
        room_id: Option<String>,
        event_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.background.iter().find(|a| a.account_id() == id) else {
            return;
        };
        let serial = account.serial;
        let current = self.core.clone();
        let target = account.core.clone();
        cx.spawn(async move |this, cx| {
            let commit = current.prepare_promotion(target).await;
            this.update(cx, |state, cx| {
                let available = state.background.iter().any(|a| {
                    a.serial == serial
                        && (room_id.is_some() || a.has_invites() == Some(true))
                        && !a.session_expired
                        && matches!(a.session, SessionState::LoggedIn { .. })
                });
                if !state.waiting_room.can_promote(ticket, available) {
                    return;
                }
                let switched = match commit() {
                    Ok(switched) => switched,
                    Err(err) => {
                        tracing::warn!("opening the account of a notification failed: {err:#}");
                        return;
                    }
                };
                state.switch_account(switched, cx);
                match room_id {
                    Some(room_id) => state.open_notified_room(room_id, event_id, cx),
                    None if !state.invites.is_empty() => state.open_inbox(Page::Invites, cx),
                    None => {}
                }
            })
            .ok();
        })
        .detach();
    }

    /// Deletes the account `id` (see [`Core::remove_account`]), stopping
    /// it first if it runs in the background.
    pub fn remove_account(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        let stopped = self
            .background
            .iter()
            .position(|account| account.account_id() == id)
            .map(|index| self.background.remove(index).core);
        let core = self.core.clone();
        cx.notify();
        crate::spawn_request(cx, async move {
            if let Some(stopped) = stopped {
                if let Err(err) = stopped.shut_down().await {
                    tracing::warn!("stopping the account before deleting it failed: {err:#}");
                }
                // Its client must be gone before its stores are deleted.
                drop(stopped);
            }
            let removed = core.remove_account(id.clone()).await;
            if removed.is_ok() {
                forget_push(&id);
            }
            removed
        })
    }

    fn restore(core: &Core, cx: &mut Context<Self>) {
        // Failures arrive as `SessionState::LoggedOut`.
        let restore = core.restore();
        crate::spawn_request(cx, async move {
            let _ = restore.await;
        })
        .detach();
    }

    /// Puts the core of another account on screen (see
    /// [`Core::switch_account`]). The account left goes to the background
    /// with its state if its core keeps running there. An account that ran
    /// in the background shows the state kept for it; any other restores
    /// its session. Everything of the old account is cleared from the screen
    /// the way signing out clears it.
    fn switch_account(&mut self, switched: SwitchedAccount, cx: &mut Context<Self>) {
        let SwitchedAccount {
            core,
            events,
            profile,
            left_running,
        } = switched;
        let promoted = self
            .background
            .iter()
            .position(|account| account.account_id() == profile.id)
            .map(|index| self.background.remove(index));
        let old_core = std::mem::replace(&mut self.core, core);
        if left_running {
            let left = self.take_for_background(old_core);
            self.background.push(left);
        }
        self.waiting_room.left();
        self.core_generation += 1;
        self.switched_account = Some(profile);
        self.rooms.clear();
        self.rooms_spaces_revision = self.rooms_spaces_revision.wrapping_add(1);
        self.session_expired = false;
        self.apply(CoreEvent::Session(SessionState::Restoring), cx);
        self.apply_settings_to_cores(&crate::settings::current(cx));
        self.core
            .initialize_call_devices(crate::settings::get(cx).call_devices.clone());
        match (events, promoted) {
            (None, Some(account)) => {
                self.core_serial = account.serial;
                self.show_background(account, cx);
            }
            (events, _) => {
                // A fresh core; a stale background entry of the account, if
                // any, is dropped with its core.
                self.core_serial = self.take_serial();
                match events {
                    Some(events) => Self::pump_events(events, self.core_serial, cx),
                    None => tracing::warn!("switched to a running core that was not known"),
                }
                Self::restore(&self.core, cx);
            }
        }
        self.update_focused_room();
        cx.notify();
    }

    /// Moves what the screen shows of the account on screen into a
    /// background entry for its core `core`, which goes on running.
    fn take_for_background(&mut self, core: Core) -> BackgroundSession {
        let name = self.own_user_id().unwrap_or_default().to_owned();
        let mut account = BackgroundSession::new(self.core_serial, core, name);
        account.session = std::mem::replace(&mut self.session, SessionState::Restoring);
        account.sync = std::mem::replace(&mut self.sync, SyncState::Idle);
        account.rooms = std::mem::take(&mut self.rooms);
        account.rooms_listed = self.rooms_listed;
        account.spaces = std::mem::take(&mut self.spaces);
        self.rooms_spaces_revision = self.rooms_spaces_revision.wrapping_add(1);
        account.invites = std::mem::take(&mut self.invites);
        account.invites_loaded = self.invites_loaded;
        account.left_rooms = std::mem::take(&mut self.left_rooms);
        account.encryption = std::mem::take(&mut self.encryption);
        account.own_presence = std::mem::take(&mut self.own_presence);
        account.notification_defaults = self.notification_defaults.take();
        account.session_expired = self.session_expired;
        account.calls = std::mem::take(&mut self.calls);
        account
    }

    /// Shows the state kept for an account that ran in the background, as
    /// if its core had just reported it.
    fn show_background(&mut self, account: BackgroundSession, cx: &mut Context<Self>) {
        let (events, calls) = account.replay();
        for event in events {
            self.apply(event, cx);
        }
        self.calls = calls;
        self.sync_ringing(cx);
    }

    /// Applies an event of the background account at `index`: it keeps the
    /// state for the badges and for switching, and tells about messages,
    /// invitations and calls with the account named.
    fn apply_background(&mut self, index: usize, event: CoreEvent, cx: &mut Context<Self>) {
        let account = &mut self.background[index];
        withdraw_on_session_end(&mut self.notified, &account.core, &event, cx);
        match event {
            CoreEvent::Session(session) => {
                if matches!(session, SessionState::LoggedIn { .. }) {
                    account.session_expired = false;
                } else {
                    account.sync = SyncState::Idle;
                    account.rooms.clear();
                    account.rooms_listed = false;
                    account.spaces.clear();
                    account.invites.clear();
                    account.invites_loaded = false;
                    account.left_rooms.clear();
                    account.encryption = EncryptionStatus::default();
                    account.own_presence = PresenceSettings::default();
                    account.notification_defaults = None;
                    account.calls = CallUiState::default();
                }
                account.session = session;
                self.sync_ringing(cx);
            }
            CoreEvent::Rooms(rooms) => {
                for room_id in withdraw_model::newly_read(&account.rooms, &rooms) {
                    let tag = desktop::notification_tag(&account.account_id(), room_id);
                    if self.notified.take_read(&tag) {
                        desktop::withdraw_notification(&tag, cx);
                    }
                }
                let unread_changed = background_unread_changed(&account.rooms, &rooms);
                account.rooms = rooms;
                if unread_changed {
                    cx.emit(StateChange::AccountUnread);
                }
                return;
            }
            CoreEvent::RoomsListed => {
                account.rooms_listed = true;
                return;
            }
            CoreEvent::Invites(invites) => {
                let new = new_invite_count(&account.invites, &invites);
                if account.invites_loaded && new > 0 && account.alerts_allowed() {
                    let (title, body) = invite_notification(new);
                    let content = crate::settings::get(cx).notification_content;
                    let title = desktop::naming_account(content, &title, account.label());
                    let id = account.account_id();
                    desktop::show_invite_notification(&id, title, body, true, cx);
                    phone_alerts::play_arrival(AppSound::Invitation, self.window_focused, cx);
                } else if invites.len() < account.invites.len() {
                    desktop::dismiss_invite_notification(&account.account_id(), cx);
                }
                account.invites_loaded = true;
                account.invites = invites;
            }
            CoreEvent::SessionExpired => {
                account.session_expired = true;
                self.sync_ringing(cx);
            }
            CoreEvent::Companion(companion) => account.calls.companion = companion,
            CoreEvent::PhoneRole(role) => account.calls.phone_role = role,
            CoreEvent::PhoneCameraFailed(room, failure) => account
                .calls
                .camera_failed(&room, crate::call_state::failure_text(&failure)),
            CoreEvent::Call(event) => {
                // No call of its own runs in the background, so no sounds.
                account.calls.apply(event);
                self.sync_ringing(cx);
                return;
            }
            CoreEvent::IncomingCall(call) => {
                if !account.session_expired && account.core.notifications_allowed_in(&call.room_id)
                {
                    let account_id = account.account_id();
                    let name = Some(account.label());
                    announce_incoming_call(&account_id, name, &call, self.window_focused, cx);
                    let tag = desktop::notification_tag(&account_id, &call.room_id);
                    self.notified.note(tag, About::Call);
                }
                account.calls.add_incoming(call);
                self.sync_ringing(cx);
            }
            CoreEvent::IncomingCallEnded { room_id } => {
                account.calls.end_incoming(&room_id);
                let tag = desktop::notification_tag(&account.account_id(), &room_id);
                if self.notified.take_ended_call(&tag) {
                    desktop::withdraw_notification(&tag, cx);
                }
                self.sync_ringing(cx);
            }
            CoreEvent::Notification {
                room_id,
                event_id,
                thread_root,
                sent_ts_ms,
                title,
                body,
                is_highlight,
                with_sound,
            } => {
                if !account.session_expired && account.core.notifications_allowed_in(&room_id) {
                    let account_id = account.account_id();
                    let tag = desktop::notification_tag(&account_id, &room_id);
                    self.notified.note_message(
                        tag,
                        event_id,
                        thread_root,
                        sent_ts_ms,
                        is_highlight,
                    );
                    let content = crate::settings::get(cx).notification_content;
                    let title = desktop::naming_account(content, &title, account.label());
                    let sound = message_sound(is_highlight, with_sound);
                    let alert = Alert {
                        sound,
                        behind: true,
                    };
                    desktop::show_notification(&account_id, room_id, title, body, alert, cx);
                    if let Some(sound) = sound {
                        phone_alerts::play_arrival(sound, self.window_focused, cx);
                    }
                }
                return;
            }
            CoreEvent::Seen { room_id, mark } => {
                let tag = desktop::notification_tag(&account.account_id(), &room_id);
                if self.notified.take_seen(&tag, &mark) {
                    desktop::withdraw_notification(&tag, cx);
                }
                return;
            }
            CoreEvent::Sync(sync) => {
                account.sync = sync;
                return;
            }
            CoreEvent::Spaces(spaces) => {
                account.spaces = spaces;
                return;
            }
            CoreEvent::LeftRooms(left_rooms) => {
                account.left_rooms = left_rooms;
                return;
            }
            CoreEvent::Encryption(status) => {
                account.encryption = status;
                return;
            }
            CoreEvent::OwnPresence(settings) => {
                account.own_presence = settings;
                // Do Not Disturb silences a call that is ringing.
                self.sync_ringing(cx);
                return;
            }
            CoreEvent::NotificationDefaults(defaults) => {
                account.notification_defaults = Some(defaults);
                return;
            }
            // Only the screen shows these; they are asked for again there.
            _ => return,
        }
        cx.notify();
    }

    /// Changes with every account switch.
    pub fn core_generation(&self) -> u64 {
        self.core_generation
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalAppState>().0.clone()
    }

    pub fn core(&self) -> &Core {
        &self.core
    }

    /// The core of the account on screen and those in the background.
    pub(crate) fn cores(&self) -> impl Iterator<Item = &Core> {
        std::iter::once(&self.core).chain(self.background.iter().map(|account| &account.core))
    }

    /// See [`Core::woke`]; also for the accounts in the background.
    pub(crate) fn woke(&self) {
        self.cores().for_each(Core::woke);
    }

    /// See [`Core::release_memory`]; also for the accounts in the background.
    pub(crate) fn release_memory(&self) {
        self.cores().for_each(Core::release_memory);
    }

    /// The signed-in user.
    pub fn own_user_id(&self) -> Option<&str> {
        match &self.session {
            SessionState::LoggedIn { user_id, .. } => Some(user_id),
            _ => None,
        }
    }

    pub fn profile(&self, user_id: &str) -> Option<&UserProfile> {
        self.profiles.get(user_id).map(Arc::as_ref)
    }

    /// Asks for a profile unless that happened recently. Cheap enough to call
    /// while rendering; the answer arrives as `CoreEvent::Profile`.
    pub fn ensure_profile(&mut self, user_id: &str, cx: &mut Context<Self>) {
        if self.profile_cache.wants(user_id, Instant::now()) {
            self.request_profile(user_id.to_owned(), false, cx);
        }
    }

    /// Loads a profile; `force` skips the core's cache.
    pub fn request_profile(&self, user_id: String, force: bool, cx: &mut Context<Self>) {
        let request = self.core.request_profile(user_id, force);
        crate::spawn_request(cx, async move {
            if let Err(err) = request.await {
                tracing::warn!("loading a profile failed: {err:#}");
            }
        })
        .detach();
    }

    /// Keeps the presence of `people` current for as long as the caller keeps
    /// the list.
    pub fn watch_presence(&mut self, people: &Rc<[String]>, cx: &mut Context<Self>) {
        self.watched_people.push(Rc::downgrade(people));
        self.ask_presences(cx);
    }

    /// Asks for the presence of whoever is due (see [`PresenceWatch`]). Nobody
    /// is while nobody looks at Diddy or the server cannot be reached.
    fn ask_presences(&mut self, cx: &mut Context<Self>) {
        self.watched_people.retain(|list| list.strong_count() > 0);
        if self.idle.away()
            || cx.windows().is_empty()
            || self.sync != SyncState::Running
            || self.session_expired
            || !matches!(self.session, SessionState::LoggedIn { .. })
        {
            return;
        }
        let lists: Vec<Rc<[String]>> = self
            .watched_people
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        let watched: Vec<&str> = lists
            .iter()
            .flat_map(|list| list.iter().map(String::as_str))
            .collect();
        let partners = presence_watch::direct_partners(&self.rooms);
        let now = self.started.elapsed();
        let Some(round) = self.presence_watch.next(now, &watched, &partners) else {
            return;
        };
        tracing::debug!("asking for {} presences", round.people.len());
        let request = self.core.request_presences(round.people.clone());
        let request = crate::spawn_request(cx, request);
        cx.spawn(async move |this, cx| {
            let refused = request.await.unwrap_or_else(|err| {
                tracing::debug!("asking for presences failed: {err:#}");
                Vec::new()
            });
            this.update(cx, |this, cx| {
                if this.presence_watch.finished(&round, &refused) {
                    this.presence_generation += 1;
                    if let Some(user_id) = refused.into_iter().next() {
                        cx.emit(StateChange::Presence(user_id));
                    }
                }
                // Those who did not fit into this round.
                this.ask_presences(cx);
            })
            .ok();
        })
        .detach();
    }

    /// What is known about a member being there, for the member list. The
    /// user counts as offline only while invisible.
    pub(crate) fn standing(&self, user_id: &str) -> Standing {
        if self.own_user_id() == Some(user_id) {
            return if self.own_presence.presence == Presence::Invisible {
                Standing::Offline
            } else {
                Standing::Online
            };
        }
        match self.presences.get(user_id) {
            Some(presence) => standing(presence),
            None if self.presence_watch.refused(user_id) => Standing::Untold,
            None => Standing::Unknown,
        }
    }

    pub fn selected_room(&self) -> Option<&RoomSummary> {
        let id = self.selected_room.as_ref()?;
        self.rooms
            .iter()
            .find(|room| &room.id == id)
            .or_else(|| self.space_room.as_ref().filter(|room| &room.id == id))
    }

    /// Shows the timeline of a space like a room's, for developer tools.
    pub fn open_space_timeline(&mut self, space_id: String, cx: &mut Context<Self>) {
        let Some(space) = self.spaces.iter().find(|space| space.id == space_id) else {
            return;
        };
        self.space_room = Some(space_as_room(space));
        self.select_room(space_id, cx);
    }

    /// Which threads of `room_id` are unread, and its thread list. `None`
    /// until the core has reported them.
    pub fn threads_of(&self, room_id: &str) -> Option<Rc<RoomThreads>> {
        self.threads
            .as_ref()
            .filter(|(id, _)| id == room_id)
            .map(|(_, threads)| threads.clone())
    }

    pub fn select_room(&mut self, room_id: String, cx: &mut Context<Self>) {
        // The Inbox lists no rooms: a room opened from there (a notification,
        // a member's direct chat) shows the list that has it.
        // On a phone the way back leads to the tab it was opened from.
        if self.rail == RailSelection::Inbox
            && !self.phone
            && let Some(room) = self.rooms.iter().find(|room| room.id == room_id)
        {
            self.rail = rail::selection_showing(room, &self.rail, &self.spaces);
        }
        self.reopen_if_closed(&room_id, cx);
        self.selected_room = Some(room_id);
        self.page = None;
        self.user_moved(cx);
    }

    /// "Close DM" (#501): takes a direct chat off the list at once, without
    /// leaving it, and stops showing it. The returned request keeps it
    /// closed on all of the user's devices; the next room list from the core
    /// corrects this one if it fails.
    pub fn close_dm(&mut self, room_id: String, cx: &mut Context<Self>) -> CoreFuture<()> {
        if let Some(room) = self.rooms.iter_mut().find(|room| room.id == room_id) {
            room.is_closed = true;
            self.rooms_spaces_revision = self.rooms_spaces_revision.wrapping_add(1);
        }
        let shown = RailView::Room(room_id.clone());
        self.rail_views.retain(|_, view| *view != shown);
        if self.selected_room.as_ref() == Some(&room_id) {
            self.selected_room = None;
            self.update_focused_room();
            // Not a move to go back from, but not one to open again either.
            self.save_last_place();
        }
        cx.notify();
        self.core.close_dm(room_id)
    }

    /// Opening a closed direct chat puts it back on the list, with its
    /// history, as a new message would.
    fn reopen_if_closed(&mut self, room_id: &str, cx: &mut Context<Self>) {
        let Some(room) = closed_room(self.rooms.iter_mut(), room_id) else {
            return;
        };
        room.is_closed = false;
        let request = self.core.reopen_dm(room_id.to_owned());
        crate::spawn_request(cx, async move {
            if let Err(err) = request.await {
                tracing::warn!("opening a closed direct chat again failed: {err:#}");
            }
        })
        .detach();
    }

    /// Selects `room_id` and has the timeline scroll to `event_id` and
    /// highlight it, loading the messages around it if they are not loaded.
    pub fn open_event(&mut self, room_id: String, event_id: String, cx: &mut Context<Self>) {
        self.aim_at(room_id.clone(), event_id);
        // Moves the rail to where the room is listed, as for the switcher.
        self.reveal_room(room_id, cx);
    }

    /// Has the timeline of `room_id` scroll to `event_id` once it shows that room.
    fn aim_at(&mut self, room_id: String, event_id: String) {
        let seq = self.event_target.as_ref().map_or(0, |target| target.seq) + 1;
        self.event_target = Some(EventTarget {
            room_id,
            event_id,
            seq,
        });
    }

    /// The message a click on the notification of `tag` leads to.
    pub(crate) fn notified_event(&self, tag: &str) -> Option<String> {
        self.notified.target(tag).map(str::to_owned)
    }

    /// Moves to a rail entry on the way to a room that is opened there. With
    /// what it showed until then it is no place to go back to.
    fn select_rail(&mut self, selection: RailSelection, cx: &mut Context<Self>) {
        self.move_rail(selection);
        self.you_tab = false;
        self.page = None;
        self.uncover_lists();
        self.moved(cx);
    }

    /// Opens a rail entry the way its tile does: it shows again the room or
    /// lobby it showed when the user left it (see [`rail::view_to_restore`]).
    pub fn open_rail(&mut self, selection: RailSelection, cx: &mut Context<Self>) {
        self.show_rail(selection);
        self.user_moved(cx);
    }

    fn show_rail(&mut self, selection: RailSelection) {
        self.remember_rail_view();
        self.you_tab = false;
        // On a phone the room would cover the list the user asked for.
        let view = if self.phone {
            RailView::Welcome
        } else {
            rail::view_to_restore(
                &selection,
                self.rail_views.get(&selection),
                &self.rooms,
                &self.spaces,
            )
        };
        if let RailSelection::Space(space) = &selection {
            self.last_space = Some(space.clone());
        }
        self.rail = selection;
        match view {
            RailView::Welcome => {
                self.selected_room = None;
                self.page = None;
            }
            RailView::Room(room_id) => {
                self.selected_room = Some(room_id);
                self.page = None;
            }
            RailView::Lobby(space) => {
                self.selected_room = None;
                self.page = Some(Page::Lobby(space));
            }
        }
    }

    /// Opens the Inbox on `page`.
    pub fn open_inbox(&mut self, page: Page, cx: &mut Context<Self>) {
        self.remember_rail_view();
        self.rail = RailSelection::Inbox;
        self.you_tab = false;
        self.selected_room = None;
        self.open_page(page, cx);
    }

    /// Selects the rail entry that lists the room which is opened next.
    fn move_rail(&mut self, selection: RailSelection) {
        if self.rail != selection {
            self.remember_rail_view();
            self.rail = selection;
        }
    }

    /// Keeps what the current rail entry shows, for when the user comes back.
    fn remember_rail_view(&mut self) {
        let leaving = match &self.page {
            None => Some(
                self.selected_room
                    .clone()
                    .map_or(RailView::Welcome, RailView::Room),
            ),
            Some(Page::Lobby(space)) => Some(RailView::Lobby(space.clone())),
            // Explore and the Inbox pages belong to no rail entry's view.
            Some(_) => None,
        };
        if let Some(view) = leaving {
            self.rail_views.insert(self.rail.clone(), view);
        }
    }

    pub fn open_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = Some(page);
        self.user_moved(cx);
    }

    /// Opens Explore on `target`.
    pub fn open_explore(
        &mut self,
        target: crate::explore_model::ExploreTarget,
        cx: &mut Context<Self>,
    ) {
        self.explore = target;
        self.open_page(Page::Explore, cx);
    }

    pub fn close_page(&mut self, cx: &mut Context<Self>) {
        self.page = None;
        self.user_moved(cx);
    }

    /// Called when the window's width changes.
    pub(crate) fn set_phone(&mut self, phone: bool, cx: &mut Context<Self>) {
        if self.phone != phone {
            self.phone = phone;
            // Beside the room they are a part of it; here they would cover it.
            self.show_members &= !phone;
            // Beside the lists the room shows its call by itself.
            self.calls.close_screen();
            self.listen_for_computer(cx);
            cx.notify();
        }
    }

    /// The Spaces tab of a phone: the space it showed last, or else the first.
    pub fn show_spaces(&mut self, cx: &mut Context<Self>) {
        let known = rail::top_level_spaces(&self.spaces);
        let space = known
            .iter()
            .find(|space| Some(&space.id) == self.last_space.as_ref())
            .or(known.first())
            .map(|space| space.id.clone());
        // Without any the tab says how to get one.
        self.open_rail(RailSelection::Space(space.unwrap_or_default()), cx);
    }

    pub fn show_you(&mut self, cx: &mut Context<Self>) {
        self.you_tab = true;
        // Nothing may move under the tab the user asked for.
        self.restore_place.clear();
        cx.notify();
    }

    pub fn moves(&self) -> u64 {
        self.moves
    }

    /// The room whose call the call view is about: on a phone that of the call screen, whatever
    /// lies under it.
    pub fn call_room(&self) -> Option<&str> {
        if self.phone {
            self.calls.screen()
        } else {
            self.selected_room.as_deref()
        }
    }

    /// Lays the call of a room over what a phone shows.
    pub fn show_call(&mut self, room_id: String, cx: &mut Context<Self>) {
        let room = self.rooms.iter().find(|room| room.id == room_id);
        let voice = room.is_some_and(|room| room.is_call_room);
        self.calls.open_screen(room_id, voice);
        self.moves += 1;
        self.waiting_room.left();
        self.update_focused_room();
        cx.notify();
    }

    /// Back to what lies under the call screen; the call goes on.
    pub fn close_call_screen(&mut self, cx: &mut Context<Self>) {
        self.calls.close_screen();
        self.update_focused_room();
        cx.notify();
    }

    /// From the call screen to the messages of its room.
    pub fn show_chat_of_call(&mut self, cx: &mut Context<Self>) {
        match self.calls.screen().map(str::to_owned) {
            Some(room_id) if self.selected_room.as_ref() != Some(&room_id) => {
                self.select_room(room_id, cx)
            }
            _ => {
                self.page = None;
                self.show_members = false;
                self.close_call_screen(cx);
            }
        }
    }

    /// A phone can be asked to be the camera and microphone of the user's computer.
    fn listen_for_computer(&self, cx: &App) {
        if !self.phone || !matches!(self.session, SessionState::LoggedIn { .. }) {
            return;
        }
        let request = self.core.listen_for_computer();
        crate::spawn_request(cx, async move {
            if let Err(err) = request.await {
                tracing::warn!("computers cannot ask for this phone: {err:#}");
            }
        })
        .detach();
    }

    /// Whether a phone shows the space rail and the room list: nothing is open over them.
    pub fn shows_lists(&self) -> bool {
        self.page.is_none() && self.selected_room().is_none()
    }

    /// Leaves the page, or without one the room. A phone then shows what was under it. The room
    /// is no longer selected, so its messages do not count as seen.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.page.take().is_none() {
            self.selected_room = None;
        }
        self.show_members = false;
        self.user_moved(cx);
    }

    /// The rail moved: a phone shows its list, not the room from before.
    fn uncover_lists(&mut self) {
        if self.phone {
            self.selected_room = None;
        }
    }

    /// Where every move of the user's to a room, space or page ends, and with it any wait for
    /// another one. What the app moves by itself writes the fields and leaves the wait alone.
    fn user_moved(&mut self, cx: &mut Context<Self>) {
        self.note_visit();
        self.moved(cx);
    }

    /// [`Self::user_moved`] without a place to go back to.
    fn moved(&mut self, cx: &mut Context<Self>) {
        self.moves += 1;
        self.waiting_room.left();
        self.calls.close_screen();
        self.update_focused_room();
        cx.notify();
    }

    /// What the window shows.
    fn place(&self) -> Visit {
        Visit {
            rail: self.rail.clone(),
            room: self.selected_room.clone(),
            page: self.page.clone(),
        }
    }

    fn note_visit(&mut self) {
        self.visits.visited(self.place());
        self.save_last_place();
    }

    /// Keeps what is on screen as where the account opens, see
    /// [`crate::last_place_model`]. The core writes it a moment later.
    fn save_last_place(&self) {
        if !matches!(self.session, SessionState::LoggedIn { .. }) || self.session_expired {
            return;
        }
        let Some(saved) = SavedPlace::from_place(&self.place()) else {
            return;
        };
        if let Ok(json) = serde_json::to_vec(&saved) {
            self.core.save_last_place(&self.session, json);
        }
    }

    /// Writes the places not yet written, for the app to quit.
    pub(crate) fn flush_last_places(&self) -> Vec<CoreFuture<()>> {
        std::iter::once(&self.core)
            .chain(self.background.iter().map(|account| &account.core))
            .map(Core::flush_last_place)
            .collect()
    }

    /// Reads where this account was, off the UI thread, and opens it once it
    /// is listed.
    fn read_last_place(&mut self, cx: &mut Context<Self>) {
        let turn = self.restore_place.start(self.moves);
        let read = self.core.last_place();
        cx.spawn(async move |this, cx| {
            let saved: Option<SavedPlace> = match read.await {
                Ok(json) => json.and_then(|json| serde_json::from_slice(&json).ok()),
                Err(err) => {
                    tracing::warn!("reading the last place failed: {err:#}");
                    None
                }
            };
            this.update(cx, |state, cx| {
                state.restore_place.loaded(turn, saved);
                state.prepare_last_room(turn, cx);
                state.try_restore_place(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Builds the timeline of the room about to be restored while the room list is still under
    /// way. Opening the room then takes it over.
    fn prepare_last_room(&self, turn: u64, cx: &App) {
        let Some(room_id) = self.restore_place.room_to_prepare(turn, self.phone) else {
            return;
        };
        let request = self.core.prepare_room(room_id.to_owned());
        crate::spawn_request(cx, async move {
            // The room may have been left since.
            if let Err(err) = request.await {
                tracing::debug!("preparing the last room failed: {err:#}");
            }
        })
        .detach();
    }

    fn try_restore_place(&mut self, cx: &mut Context<Self>) {
        if !self.restore_place.is_pending() {
            return;
        }
        let here = self.place();
        let listing = Listing {
            rooms: &self.rooms,
            spaces: &self.spaces,
            whole: self.rooms_listed,
        };
        let Some(place) = self.restore_place.take(
            listing,
            self.moves,
            &here,
            !self.waiting_room.is_idle(),
            self.outside_link.is_waiting(),
            self.phone,
        ) else {
            return;
        };
        if let RailSelection::Space(id) = &place.rail {
            self.last_space = Some(id.clone());
        }
        self.visits.restored(place.clone());
        self.rail = place.rail;
        self.selected_room = place.room;
        self.page = place.page;
        self.update_focused_room();
        cx.notify();
    }

    /// Goes to where the user was before, or forward again from there.
    pub(crate) fn travel(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let here = self.place();
        let (rooms, spaces) = (&self.rooms, &self.spaces);
        let Some(place) = self
            .visits
            .step(direction, &here, |place| place.is_reachable(rooms, spaces))
        else {
            return;
        };
        self.remember_rail_view();
        if let RailSelection::Space(space) = &place.rail {
            self.last_space = Some(space.clone());
        }
        if let Some(room_id) = &place.room {
            self.reopen_if_closed(room_id, cx);
        }
        self.rail = place.rail;
        self.selected_room = place.room;
        self.page = place.page;
        self.you_tab = false;
        self.user_moved(cx);
    }

    /// How many places there are to go back to, see [`Self::travel`].
    #[cfg(target_family = "wasm")]
    pub(crate) fn back_len(&self) -> usize {
        self.visits.back_len(&self.place(), |place| {
            place.is_reachable(&self.rooms, &self.spaces)
        })
    }

    /// The rooms the user went to, the latest first.
    pub(crate) fn recent_rooms(&self) -> &[String] {
        self.visits.recent_rooms()
    }

    /// Whether the user is in the room or space.
    pub fn is_joined(&self, room_id: &str) -> bool {
        self.rooms.iter().any(|room| room.id == room_id)
            || self.spaces.iter().any(|space| space.id == room_id)
    }

    /// The room a mention names by `id_or_alias`, if the user is in it.
    pub fn mentioned_room(&self, id_or_alias: &str) -> Option<&RoomSummary> {
        self.rooms.iter().find(|room| room.goes_by(id_or_alias))
    }

    /// The room list categories the signed-in user folded (or, for those
    /// that start folded, opened), kept in the settings across restarts.
    /// See [`rail::is_folded`].
    pub fn toggled_categories(&self, cx: &App) -> HashSet<String> {
        self.own_user_id()
            .map(|user_id| {
                crate::settings::store(cx)
                    .read(cx)
                    .settings()
                    .folded_categories(user_id)
            })
            .unwrap_or_default()
    }

    /// Folds or opens a room list category and remembers it.
    pub fn toggle_category(&mut self, category: &str, cx: &mut Context<Self>) {
        let Some(user_id) = self.own_user_id().map(str::to_owned) else {
            return;
        };
        let toggled = !self.toggled_categories(cx).contains(category);
        crate::settings::edit(cx, |settings| {
            settings.set_category_folded(&user_id, category, toggled)
        });
        cx.notify();
    }

    /// Cancel a pending handoff as soon as the user requests logout, before
    /// the core can reply or release its session lock.
    pub(crate) fn cancel_pending_navigation(&mut self) {
        self.waiting_room.left();
    }

    /// The user asked for something that ends in a room or space, and the server answers first.
    /// The ticket goes back with the answer: if they have gone elsewhere or asked for something
    /// else by then, it takes them nowhere.
    pub fn ask_for_room(&mut self) -> Ticket {
        self.waiting_room.ask()
    }

    /// Whether the request of `ticket` is still the one to take the user somewhere.
    pub fn is_still_asked(&self, ticket: Ticket) -> bool {
        self.waiting_room.is_current(ticket)
    }

    /// Opens what the request of `ticket` led to, as [`Self::reveal_room`] does.
    pub fn reveal_asked_room(&mut self, ticket: Ticket, room_id: String, cx: &mut Context<Self>) {
        if self.is_still_asked(ticket) {
            self.reveal_room(room_id, cx);
        }
    }

    /// Moves the rail to `rail` and opens the room that the request of `ticket` made, as
    /// [`Self::select_room_when_available`] does.
    pub fn show_asked_room(
        &mut self,
        ticket: Ticket,
        rail: RailSelection,
        room_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_still_asked(ticket) {
            self.select_rail(rail, cx);
            self.select_room_when_available(room_id, cx);
        }
    }

    /// Another program opened `link`. The window follows it, see [`Self::take_outside_link`].
    pub fn follow_outside_link(&mut self, link: MatrixLink, cx: &mut Context<Self>) {
        self.outside_link
            .arrived(link, &self.core.account_id(), &self.session);
        cx.notify();
    }

    pub fn has_outside_link(&self) -> bool {
        self.outside_link.is_waiting()
    }

    /// The link to follow now, once. `uncovered`: the rooms are on screen with nothing over them.
    pub fn take_outside_link(&mut self, uncovered: bool) -> Option<MatrixLink> {
        let ready = uncovered && !self.session_expired;
        let link = self
            .outside_link
            .take(&self.core.account_id(), &self.session, ready);
        if link.is_some() {
            self.restore_place.clear();
        }
        link
    }

    /// Notifications can arrive before the restored account's first room list.
    /// A phone keeps the tab it will return to. `event_id` is the message to show there.
    pub(crate) fn open_notified_room(
        &mut self,
        room_id: String,
        event_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.session_expired || !matches!(self.session, SessionState::LoggedIn { .. }) {
            return;
        }
        self.waiting_room.notify_room(room_id, event_id);
        self.follow_notification(cx);
    }

    fn follow_notification(&mut self, cx: &mut Context<Self>) {
        // The core reports spaces before their matching room list.
        let Some((notice, selection)) = self.waiting_room.take_notification(|id| {
            rail::notification_selection(id, &self.rooms, &self.rail, &self.spaces, self.phone)
        }) else {
            return;
        };
        self.move_rail(selection);
        if let Some(event_id) = notice.event {
            self.aim_at(notice.room.clone(), event_id);
        }
        self.select_room(notice.room, cx);
    }

    /// Selects `room_id`, or as soon as the core reports it if it is new.
    pub fn select_room_when_available(&mut self, room_id: String, cx: &mut Context<Self>) {
        let listed = self.rooms.iter().any(|room| room.id == room_id);
        if self.waiting_room.want(&room_id, false, listed) {
            self.select_room(room_id, cx);
        }
    }

    /// Opens a room or space that was just joined: moves the rail to where it
    /// is listed and selects it, now or once the core reports it. A space opens
    /// as from its tile.
    pub fn reveal_room(&mut self, room_id: String, cx: &mut Context<Self>) {
        let space = self.spaces.iter().any(|space| space.id == room_id);
        let room = self.rooms.iter().find(|room| room.id == room_id);
        if !self
            .waiting_room
            .want(&room_id, true, space || room.is_some())
        {
            return;
        }
        if space {
            self.open_rail(RailSelection::Space(room_id), cx);
        } else if let Some(room) = room {
            self.move_rail(rail::selection_showing(room, &self.rail, &self.spaces));
            self.select_room(room_id, cx);
        }
    }

    /// The user opens or closes the member panel. Beside the room it is remembered.
    pub fn toggle_members(&mut self, cx: &mut Context<Self>) {
        let show = !self.show_members;
        if !self.phone {
            crate::settings::edit(cx, |settings| settings.show_members = show);
        }
        self.set_show_members(show, cx);
    }

    pub fn set_show_members(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_members != show {
            self.show_members = show;
            cx.notify();
        }
    }

    /// Closes a flow's dialog and tells the core to stop following it.
    pub fn dismiss_verification(&mut self, flow_id: &VerificationId, cx: &mut Context<Self>) {
        self.verifications.retain(|flow| &flow.id != flow_id);
        self.dismissed_verifications.insert(flow_id.to_owned());
        self.core.dismiss_verification(flow_id.to_owned());
        cx.notify();
    }

    /// The name of the room on screen, for the window title: none while a
    /// page covers it. A room without a name goes by its ID.
    pub fn shown_room_name(&self) -> Option<&str> {
        if self.page.is_some() {
            return None;
        }
        let room = self.selected_room()?;
        Some(if room.name.trim().is_empty() {
            room.id.as_str()
        } else {
            room.name.as_str()
        })
    }

    /// The name of the space selected in the rail, for the window title.
    pub fn selected_space_name(&self) -> Option<&str> {
        let RailSelection::Space(id) = &self.rail else {
            return None;
        };
        let space = self.spaces.iter().find(|space| &space.id == id)?;
        Some(if space.name.trim().is_empty() {
            space.id.as_str()
        } else {
            space.name.as_str()
        })
    }

    /// Unread of every account, the ones in the background included, for
    /// the window title, tray and dock badge.
    pub fn unread_total(&self) -> u64 {
        self.background
            .iter()
            .fold(desktop::unread_total(&self.rooms), |total, account| {
                total.saturating_add(desktop::unread_total(&account.rooms))
            })
    }

    /// The user did something in the app.
    pub(crate) fn record_input(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.idle.record_input(now);
        self.report_idle(now, cx);
    }

    /// Notices that the user went away; runs on a timer. `system_idle` is what
    /// the operating system says about input anywhere on the computer, if it
    /// can say.
    pub(crate) fn poll_idle(&mut self, system_idle: Option<bool>, cx: &mut Context<Self>) {
        let now = Instant::now();
        // Someone talking in a call is present without touching the app.
        let in_call = self.calls.active_room().is_some();
        tracing::debug!(?system_idle, in_call, "idle poll");
        if in_call {
            self.idle.record_input(now);
        }
        self.idle
            .set_system_idle(system_idle.map(|idle| idle && !in_call));
        self.report_idle(now, cx);
        self.ask_presences(cx);
    }

    fn report_idle(&mut self, now: Instant, cx: &mut Context<Self>) {
        let signed_in =
            matches!(self.session, SessionState::LoggedIn { .. }) && !self.session_expired;
        if let Some(idle) = self.idle.report(now, signed_in) {
            tracing::info!("automatic idle: {}", if idle { "away" } else { "back" });
            if idle {
                cx.defer(crate::unwatched::release);
            }
            // Every core is told, so that an account that is brought on screen
            // later knows; only the one on screen shows it, the accounts in the
            // background are offline (see `Core::set_idle`).
            let cores = std::iter::once(&self.core).chain(
                self.background
                    .iter()
                    .filter(|account| matches!(account.session, SessionState::LoggedIn { .. }))
                    .map(|account| &account.core),
            );
            for core in cores {
                let request = core.set_idle(idle);
                crate::spawn_request(cx, async move {
                    if let Err(err) = request.await {
                        tracing::warn!("updating the idle presence failed: {err:#}");
                    }
                })
                .detach();
            }
        }
    }

    /// A notice of Diddy's own, with nothing to open.
    pub(crate) fn show_notice(
        &mut self,
        key: &str,
        title: String,
        body: String,
        cx: &mut Context<Self>,
    ) {
        self.push_toast(
            Toast {
                key: key.to_owned(),
                room_id: None,
                event_id: None,
                title,
                body,
                highlight: false,
                stamp: 0,
            },
            cx,
        );
    }

    /// A toast about a call of ours that ended by itself, where its room does
    /// not say so already.
    fn tell_call_over(&mut self, over: CallOver, cx: &mut Context<Self>) {
        let on_screen = self.page.is_none() && self.selected_room.as_ref() == Some(&over.room_id);
        let Some(text) = over_text(over.reason, on_screen) else {
            return;
        };
        let room = self.rooms.iter().find(|room| room.id == over.room_id);
        let title = room.map_or_else(
            || diddy_i18n::tc!("noun", "Call").to_owned(),
            |room| room.title().to_owned(),
        );
        self.push_toast(
            Toast {
                key: toast_model::CALL_OVER_KEY.to_owned(),
                room_id: Some(over.room_id),
                event_id: None,
                title,
                body: text.to_owned(),
                highlight: false,
                stamp: 0,
            },
            cx,
        );
    }

    /// A toast about a message that was not sent, written where the user no
    /// longer is.
    pub(crate) fn tell_not_sent(
        &mut self,
        place: &Place,
        message: &Unsent,
        cx: &mut Context<Self>,
    ) {
        let same_account = self.own_user_id() == Some(&place.account);
        let room = self
            .rooms
            .iter()
            .find(|room| same_account && room.id == place.room_id);
        let title = room.map_or_else(
            || diddy_i18n::t!("Not sent").to_owned(),
            |room| room.title().to_owned(),
        );
        self.push_toast(
            Toast {
                key: format!("{}{}", toast_model::NOT_SENT_KEY, place.room_id),
                room_id: room.map(|room| room.id.clone()),
                event_id: None,
                title,
                body: message.error_text(),
                highlight: false,
                stamp: 0,
            },
            cx,
        );
    }

    /// Shows `toast` in front of the others and closes it after
    /// [`toast_model::toast_duration`], unless the pointer is on the stack
    /// by then.
    fn push_toast(&mut self, mut toast: Toast, cx: &mut Context<Self>) {
        self.next_toast_stamp += 1;
        toast.stamp = self.next_toast_stamp;
        let (key, stamp) = (toast.key.clone(), toast.stamp);
        let duration = toast_model::toast_duration(&toast.title, &toast.body);
        self.toasts = toast_model::upsert(&self.toasts, toast);
        self.expire_toast_later(key, stamp, duration, cx);
        cx.emit(StateChange::Toasts);
    }

    fn expire_toast_later(&self, key: String, stamp: u64, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            this.update(cx, |state, cx| {
                if !toast_model::is_current(&state.toasts, &key, stamp) {
                    return;
                }
                if state.toasts_hovered {
                    // Looked at: it stays, and is asked again shortly.
                    state.expire_toast_later(key, stamp, Duration::from_secs(1), cx);
                } else {
                    state.dismiss_toast(&key, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn dismiss_toast(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.toasts.iter().any(|toast| toast.key == key) {
            self.toasts = toast_model::remove(&self.toasts, key);
            if self.toasts.is_empty() {
                self.toasts_hovered = false;
            }
            cx.emit(StateChange::Toasts);
        }
    }

    pub fn toasts_hovered(&self) -> bool {
        self.toasts_hovered
    }

    pub fn set_toasts_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.toasts_hovered != hovered {
            self.toasts_hovered = hovered;
            cx.emit(StateChange::Toasts);
        }
    }

    /// A click on a toast: opens its room, or the invitations, and closes it.
    pub fn open_toast(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(toast) = self.toasts.iter().find(|toast| toast.key == key).cloned() else {
            return;
        };
        match toast.room_id {
            Some(room_id) => {
                self.open_notified_room(room_id, toast.event_id, cx);
                crate::uncover_rooms(cx);
            }
            None if key == toast_model::INVITES_KEY && !self.invites.is_empty() => {
                self.open_inbox(Page::Invites, cx);
                crate::uncover_rooms(cx);
            }
            // Only a notice, or no invitation left: there is nothing to open.
            None => {}
        }
        self.dismiss_toast(key, cx);
    }

    /// Returns whether that is news: a phone says twice that the app has left the screen.
    pub(crate) fn set_window_focused(&mut self, focused: bool) -> bool {
        let changed = std::mem::replace(&mut self.window_focused, focused) != focused;
        self.update_focused_room();
        changed
    }

    pub(crate) fn window_focused(&self) -> bool {
        self.window_focused
    }

    /// A phone came to the front or left it while somebody calls: in front the app rings and
    /// asks, behind other apps its notification does.
    pub(crate) fn hand_over_ringing(&mut self, cx: &mut Context<Self>) {
        self.sync_ringing(cx);
        for call in self.calls.incoming().to_vec() {
            if self.window_focused {
                let tag = desktop::notification_tag(&self.core.account_id(), &call.room_id);
                desktop::withdraw_notification(&tag, cx);
            } else {
                self.announce_incoming_call(&call, cx);
            }
        }
        // The badge, and the question for notifications.
        cx.notify();
    }

    /// Starts or stops the ringtone to match the incoming calls and the user's
    /// settings, and the ringback to match our own ringing. Cheap, so call it
    /// whenever either may have changed.
    pub(crate) fn sync_ringing(&self, cx: &App) {
        let Some(audio) = cx.try_global::<Audio>() else {
            return;
        };
        let allowed = !self.session_expired && self.core.call_alerts_allowed();
        // A call in the background rings while no call of our own runs.
        let background_rings = self.calls.active_room().is_none()
            && self
                .background
                .iter()
                .any(|account| account.calls.should_ring(account.alerts_allowed()));
        let here = phone_alerts::app_sounds(self.window_focused, cx);
        if here && (self.calls.should_ring(allowed) || background_rings) {
            // Ignored while it is already ringing.
            audio.player.play(AppSound::CallRinging);
        } else {
            audio.player.stop(AppSound::CallRinging);
        }
        if self.calls.rings_out() {
            audio.player.play(AppSound::CallRingback);
        } else {
            audio.player.stop(AppSound::CallRingback);
        }
    }

    fn announce_incoming_call(&mut self, call: &IncomingCall, cx: &App) {
        if self.session_expired || !self.core.notifications_allowed_in(&call.room_id) {
            return;
        }
        let account_id = self.core.account_id();
        announce_incoming_call(&account_id, None, call, self.window_focused, cx);
        let tag = desktop::notification_tag(&account_id, &call.room_id);
        self.notified.note(tag, About::Call);
    }

    /// Takes back the notification of a room of the account on screen, and
    /// its toast, if `done` says the user is done with it.
    fn withdraw_message(
        &mut self,
        room_id: &str,
        done: impl FnOnce(&mut Notified, &str) -> bool,
        cx: &mut Context<Self>,
    ) {
        let tag = desktop::notification_tag(&self.core.account_id(), room_id);
        if done(&mut self.notified, &tag) {
            desktop::withdraw_notification(&tag, cx);
            self.dismiss_toast(room_id, cx);
        }
    }

    fn update_focused_room(&self) {
        // Behind a page or a call the room is not being looked at.
        let covered = self.page.is_some() || self.calls.screen().is_some();
        self.core
            .set_focused_room(if self.window_focused && !covered {
                self.selected_room.clone()
            } else {
                None
            });
    }

    fn apply(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        withdraw_on_session_end(&mut self.notified, &self.core, &event, cx);
        match event {
            CoreEvent::Session(session) => {
                if !matches!(session, SessionState::LoggedIn { .. }) {
                    self.selected_room = None;
                    self.update_focused_room();
                    self.sync = SyncState::Idle;
                    self.rooms_listed = false;
                    self.toasts.clear();
                    self.spaces.clear();
                    self.rooms_spaces_revision = self.rooms_spaces_revision.wrapping_add(1);
                    self.rail = RailSelection::default();
                    self.rail_views.clear();
                    self.visits.clear();
                    if crate::tapped_model::cancel_on_reset(&self.session) {
                        self.waiting_room.left();
                    }
                    self.invites.clear();
                    self.invites_loaded = false;
                    self.typing_rooms.clear();
                    self.left_rooms.clear();
                    self.show_members = false;
                    self.page = None;
                    self.explore = Default::default();
                    self.encryption = EncryptionStatus::default();
                    self.verifications.clear();
                    self.dismissed_verifications.clear();
                    self.presences.clear();
                    self.presence_recency.clear();
                    self.own_presence = PresenceSettings::default();
                    self.profiles.clear();
                    self.profile_cache.clear();
                    self.presence_watch.restart();
                    self.own_avatar_url = None;
                    self.calls = CallUiState::default();
                    self.notification_defaults = None;
                    self.threads = None;
                    crate::track_player::stop_all(cx);
                    #[cfg(target_family = "wasm")]
                    crate::video_player::stop_browser_video(cx);
                    self.sync_ringing(cx);
                }
                // Another account's order must not show for a moment.
                self.space_order.clear();
                if let SessionState::LoggedIn { user_id, .. } = &session {
                    self.session_expired = false;
                    self.load_space_order(cx);
                    // Name, picture and name colour; the answer is applied
                    // below like any other profile.
                    self.request_profile(user_id.clone(), false, cx);
                }
                // The signed-in user has their own grouping rule.
                self.presence_generation += 1;
                if self.session != session {
                    self.restore_place.clear();
                    if matches!(session, SessionState::LoggedIn { .. }) {
                        self.read_last_place(cx);
                    }
                }
                self.session = session;
                self.listen_for_computer(cx);
                self.report_idle(Instant::now(), cx);
            }
            CoreEvent::Sync(sync) => self.sync = sync,
            CoreEvent::SpaceOrder(items) => self.space_order = items,
            CoreEvent::Spaces(spaces) => {
                if !rail::is_valid(&self.rail, &spaces) {
                    self.rail = RailSelection::default();
                }
                // The lobby of a space that was just left has nothing to show.
                if rail::left_lobby(self.page.as_ref(), &self.spaces, &spaces) {
                    self.page = None;
                    self.update_focused_room();
                }
                self.spaces = spaces;
                self.rooms_spaces_revision = self.rooms_spaces_revision.wrapping_add(1);
                if let Some(room) = self.space_room.take() {
                    match self.spaces.iter().find(|space| space.id == room.id) {
                        Some(space) => self.space_room = Some(space_as_room(space)),
                        // The space shown as a room was left.
                        None if self.selected_room.as_ref() == Some(&room.id) => {
                            self.selected_room = None;
                            self.update_focused_room();
                        }
                        None => {}
                    }
                }
                if let Some(id) = self
                    .waiting_room
                    .take_space(|id| self.spaces.iter().any(|space| space.id == id))
                {
                    // As `reveal_room` opens one that is listed.
                    self.show_rail(RailSelection::Space(id));
                    self.note_visit();
                    self.update_focused_room();
                }
                self.try_restore_place(cx);
            }
            CoreEvent::Refused { what, reason } => {
                self.show_notice("refused", what.title().to_owned(), reason, cx);
            }
            // The settings read it from the core.
            CoreEvent::ProfileSharingChanged => {}
            CoreEvent::Invites(invites) => {
                let new = new_invite_count(&self.invites, &invites);
                if self.invites_loaded
                    && new > 0
                    && !self.session_expired
                    && self.core.call_alerts_allowed()
                {
                    let (title, body) = invite_notification(new);
                    if self.window_focused {
                        self.show_notice(toast_model::INVITES_KEY, title, body, cx);
                    } else {
                        let id = self.core.account_id();
                        desktop::show_invite_notification(&id, title, body, false, cx);
                    }
                    phone_alerts::play_arrival(AppSound::Invitation, self.window_focused, cx);
                } else if invites.len() < self.invites.len() {
                    // Accepted or declined, here or elsewhere: the notice is stale.
                    desktop::dismiss_invite_notification(&self.core.account_id(), cx);
                    self.dismiss_toast(toast_model::INVITES_KEY, cx);
                }
                self.invites_loaded = true;
                self.invites = invites;
            }
            CoreEvent::RoomTyping { room_id, typing } => {
                let changed = if typing {
                    self.typing_rooms.insert(room_id)
                } else {
                    self.typing_rooms.remove(&room_id)
                };
                // Every keystroke elsewhere repeats the update; only a change redraws.
                if changed {
                    cx.emit(StateChange::RoomTyping);
                }
                return;
            }
            CoreEvent::LeftRooms(left_rooms) => self.left_rooms = left_rooms,
            CoreEvent::Rooms(rooms) => {
                let mut moved = false;
                if let Some(wanted) = self
                    .waiting_room
                    .take_room(|id| rooms.iter().any(|room| room.id == id))
                {
                    if (wanted.reveal || self.rail == RailSelection::Inbox)
                        && let Some(room) = rooms.iter().find(|room| room.id == wanted.id)
                    {
                        self.move_rail(rail::selection_showing(room, &self.rail, &self.spaces));
                    }
                    self.selected_room = Some(wanted.id);
                    self.page = None;
                    self.note_visit();
                    self.update_focused_room();
                    moved = true;
                }
                if let Some(id) = &self.selected_room
                    && !rooms.iter().any(|room| &room.id == id)
                    && self.space_room.as_ref().is_none_or(|room| &room.id != id)
                {
                    self.selected_room = None;
                    self.update_focused_room();
                    moved = true;
                }
                let selected = self.selected_room.as_deref();
                let activity =
                    !moved && only_activity(&self.rooms, &rooms, |id| selected == Some(id));
                let read: Vec<String> = withdraw_model::newly_read(&self.rooms, &rooms)
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                self.rooms = rooms;
                self.follow_notification(cx);
                self.try_restore_place(cx);
                self.rooms_spaces_revision = self.rooms_spaces_revision.wrapping_add(1);
                for room_id in read {
                    self.withdraw_message(&room_id, Notified::take_read, cx);
                }
                self.ask_presences(cx);
                if activity {
                    cx.emit(StateChange::RoomActivity);
                    return;
                }
            }
            CoreEvent::RoomsListed => {
                self.rooms_listed = true;
                self.try_restore_place(cx);
                return;
            }
            CoreEvent::SessionExpired => {
                self.waiting_room.left();
                self.restore_place.clear();
                self.session_expired = true;
                self.sync_ringing(cx);
            }
            CoreEvent::Encryption(status) => self.encryption = status,
            CoreEvent::Verification(flow) => {
                if self.dismissed_verifications.contains(&flow.id) {
                    return;
                }
                // Declining, aborting or a request taken by another session
                // needs no further dialog; a mismatch or timeout does.
                if flow.stage.is_quiet_end() {
                    self.dismiss_verification(&flow.id, cx);
                    return;
                }
                match self
                    .verifications
                    .iter_mut()
                    .find(|known| known.id == flow.id)
                {
                    Some(known) => *known = flow,
                    None => self.verifications.push(flow),
                }
            }
            CoreEvent::Companion(companion) => self.calls.companion = companion,
            CoreEvent::PhoneRole(role) => self.calls.phone_role = role,
            CoreEvent::PhoneCameraFailed(room, failure) => self
                .calls
                .camera_failed(&room, crate::call_state::failure_text(&failure)),
            CoreEvent::Call(event) => {
                let change = self.calls.change(&event);
                let screen = self.calls.screen().is_some();
                let sounds = self.calls.apply(event);
                if screen != self.calls.screen().is_some() {
                    self.update_focused_room();
                }
                if let Some(over) = self.calls.take_over() {
                    self.tell_call_over(over, cx);
                }
                if let Some(audio) = cx.try_global::<Audio>() {
                    for sound in sounds {
                        audio.player.play(sound);
                    }
                }
                self.sync_ringing(cx);
                match change {
                    SessionChange::Nothing => return,
                    SessionChange::Activity => {
                        cx.emit(StateChange::CallActivity);
                        return;
                    }
                    SessionChange::More => {}
                }
            }
            CoreEvent::IncomingCall(call) => {
                self.announce_incoming_call(&call, cx);
                self.calls.add_incoming(call);
                self.sync_ringing(cx);
            }
            CoreEvent::IncomingCallEnded { room_id } => {
                self.calls.end_incoming(&room_id);
                // A call is only ever announced by the system.
                let tag = desktop::notification_tag(&self.core.account_id(), &room_id);
                if self.notified.take_ended_call(&tag) {
                    desktop::withdraw_notification(&tag, cx);
                }
                self.sync_ringing(cx);
            }
            CoreEvent::Notification {
                room_id,
                event_id,
                thread_root,
                sent_ts_ms,
                title,
                body,
                is_highlight,
                with_sound,
            } => {
                if !self.session_expired && self.core.notifications_allowed_in(&room_id) {
                    let sound = message_sound(is_highlight, with_sound);
                    let tag = desktop::notification_tag(&self.core.account_id(), &room_id);
                    self.notified.note_message(
                        tag.clone(),
                        event_id,
                        thread_root,
                        sent_ts_ms,
                        is_highlight,
                    );
                    if self.window_focused {
                        // Looking at the app: a card inside it, not the system's.
                        self.push_toast(
                            Toast {
                                key: room_id.clone(),
                                room_id: Some(room_id),
                                event_id: self.notified_event(&tag),
                                title,
                                body,
                                highlight: is_highlight,
                                stamp: 0,
                            },
                            cx,
                        );
                    } else {
                        desktop::show_notification(
                            &self.core.account_id(),
                            room_id,
                            title,
                            body,
                            Alert {
                                sound,
                                behind: false,
                            },
                            cx,
                        );
                    }
                    if let Some(sound) = sound {
                        phone_alerts::play_arrival(sound, self.window_focused, cx);
                    }
                }
                return;
            }
            CoreEvent::Seen { room_id, mark } => {
                self.withdraw_message(&room_id, |notified, tag| notified.take_seen(tag, &mark), cx);
                return;
            }
            CoreEvent::UpdateAvailable {
                version,
                notes_url,
                asset,
            } => {
                let skipped = crate::settings::get(cx).skipped_update_version.clone();
                self.updates
                    .announce(version, notes_url, asset, &skipped, false);
            }
            CoreEvent::OwnPresence(settings) => {
                if self.own_presence.presence != settings.presence {
                    self.presence_generation += 1;
                }
                self.own_presence = settings;
                // Do Not Disturb silences a call that is ringing.
                self.sync_ringing(cx);
            }
            CoreEvent::NotificationDefaults(defaults) => {
                self.notification_defaults = Some(defaults);
            }
            CoreEvent::Presence(presence) => {
                let user_id = presence.user_id.clone();
                let known = self.presences.get(&user_id);
                if member_group_changed(known, &presence) {
                    self.presence_generation += 1;
                }
                let unchanged =
                    known.is_some_and(|known| presence_shows_the_same(known, &presence));
                self.presence_watch
                    .answered(self.started.elapsed(), &presence);
                self.presences.insert(user_id.clone(), presence);
                self.presence_recency.insert(user_id.clone());
                if self.presence_recency.len() > MAX_CACHED_PRESENCES {
                    let kept = kept_users(&self.rooms, &self.session);
                    for victim in self
                        .presence_recency
                        .evict(MAX_CACHED_PRESENCES, |id| kept.contains(id.as_str()))
                    {
                        self.presences.remove(&victim);
                        self.presence_watch.forget(&victim);
                    }
                }
                if !unchanged {
                    cx.emit(StateChange::Presence(user_id));
                }
                return;
            }
            CoreEvent::RoomThreads { room_id, threads } => {
                // A late report for a room we left must not replace the
                // current one.
                if self.selected_room.as_ref() != Some(&room_id) {
                    return;
                }
                if self
                    .threads
                    .as_ref()
                    .is_some_and(|(id, current)| id == &room_id && **current == threads)
                {
                    return;
                }
                let before_unread = self
                    .threads
                    .as_ref()
                    .filter(|(id, _)| id == &room_id)
                    .map(|(_, current)| diddy_core::total_unread(current.unread.values()))
                    .unwrap_or_default();
                let after_unread = diddy_core::total_unread(threads.unread.values());
                self.threads = Some((room_id, Rc::new(threads)));
                cx.emit(StateChange::RoomThreads {
                    unread_changed: before_unread != after_unread,
                });
                return;
            }
            CoreEvent::Profile {
                user_id,
                profile,
                preview,
            } => {
                if !accept_profile(self.profiles.contains_key(&user_id), preview) {
                    return;
                }
                // No avatar can also mean the server did not answer, then the
                // known one stays.
                let mut unchanged =
                    profile_repeats(self.profiles.get(&user_id).map(Arc::as_ref), &profile);
                if self.own_user_id() == Some(user_id.as_str()) && profile.matrix_loaded {
                    unchanged &= self.own_avatar_url == profile.avatar_url;
                    self.own_avatar_url = profile.avatar_url.clone();
                }
                self.profiles.insert(user_id.clone(), profile);
                // Do not scan the room list until the cache fills.
                let kept = std::cell::LazyCell::new(|| kept_users(&self.rooms, &self.session));
                for victim in self
                    .profile_cache
                    .answered(&user_id, Instant::now(), |id| kept.contains(id))
                {
                    self.profiles.remove(&victim);
                }
                if unchanged {
                    return;
                }
                // Our own name and picture show in many places.
                if self.own_user_id() != Some(user_id.as_str()) {
                    cx.emit(StateChange::Profile(user_id));
                    return;
                }
            }
            CoreEvent::Timeline { .. }
            | CoreEvent::RoomSenders { .. }
            | CoreEvent::Pins { .. }
            | CoreEvent::Typing { .. }
            | CoreEvent::Thread { .. }
            | CoreEvent::MentionDataChanged(_)
            | CoreEvent::Members { .. }
            | CoreEvent::RoomSettings(_)
            | CoreEvent::SpaceChildChanged { .. }
            | CoreEvent::SoundboardChanged
            | CoreEvent::StickerPacksChanged
            | CoreEvent::OwnDevicesChanged
            | CoreEvent::SyncedSettingsChanged => {
                // Nothing else observes these, so skip the notify below.
                cx.emit(event);
                return;
            }
        }
        cx.notify();
    }

    /// Whether `user_id` is the other person of one of our direct chats.
    pub fn is_dm_partner(&self, user_id: &str) -> bool {
        self.rooms
            .iter()
            .any(|room| room.is_direct && room.dm_user_id.as_deref() == Some(user_id))
    }
}

/// Keep the signed-in user and the partners of open direct chats, as in
/// [`presence_watch::direct_partners`].
fn kept_users<'a>(rooms: &'a [RoomSummary], session: &'a SessionState) -> HashSet<&'a str> {
    let mut kept: HashSet<_> = presence_watch::direct_chats(rooms)
        .map(|(id, _)| id)
        .collect();
    if let SessionState::LoggedIn { user_id, .. } = session {
        kept.insert(user_id.as_str());
    }
    kept
}

/// Tells about an incoming call; `account` names an account in the
/// background.
fn announce_incoming_call(
    account_id: &str,
    account: Option<&str>,
    call: &IncomingCall,
    window_focused: bool,
    cx: &App,
) {
    let content = crate::settings::get(cx).notification_content;
    let (title, body) = call_state::incoming_notification(call, content);
    let title = match account {
        Some(account) => desktop::naming_account(content, &title, account),
        None => title,
    };
    let sound = match call.kind {
        IncomingCallKind::Ring => AppSound::CallRinging,
        IncomingCallKind::Notify => AppSound::Notification,
    };
    let alert = Alert {
        sound: Some(sound),
        behind: account.is_some(),
    };
    desktop::show_notification(account_id, call.room_id.clone(), title, body, alert, cx);
    // A ring is played by `sync_ringing`.
    if call.kind == IncomingCallKind::Notify {
        phone_alerts::play_arrival(sound, window_focused, cx);
    }
}

fn message_sound(is_highlight: bool, with_sound: bool) -> Option<AppSound> {
    with_sound.then_some(if is_highlight {
        AppSound::Mention
    } else {
        AppSound::Message
    })
}

#[cfg(test)]
mod tests {
    use diddy_core::InviteKind;

    use super::*;

    #[test]
    fn highlight_selects_the_tone_only_when_sound_is_requested() {
        assert_eq!(message_sound(false, false), None);
        assert_eq!(message_sound(true, false), None);
        assert_eq!(message_sound(false, true), Some(AppSound::Message));
        assert_eq!(message_sound(true, true), Some(AppSound::Mention));
    }

    #[test]
    fn an_expired_account_is_replayed_as_expired_before_its_rooms() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = Core::new(diddy_core::AppPaths::in_dir(dir.path())).unwrap();
        let mut account = BackgroundSession::new(1, core, "account".into());
        account.session_expired = true;
        account.rooms_listed = true;
        let (events, _) = account.replay();
        assert!(matches!(
            events[..2],
            [CoreEvent::Session(_), CoreEvent::SessionExpired]
        ));
        assert!(matches!(
            events[events.len() - 2..],
            [CoreEvent::Rooms(_), CoreEvent::RoomsListed]
        ));
    }

    fn listed(id: &str) -> RoomSummary {
        RoomSummary {
            id: id.to_owned(),
            recency: Some(1),
            ..Default::default()
        }
    }

    #[test]
    fn activity_in_the_background_redraws_nothing_while_unread_stays() {
        let before = [listed("!a:x"), listed("!b:x")];
        assert!(!background_unread_changed(&before, &before));
        // A message: its room moves to the top.
        let mut after = [listed("!b:x"), listed("!a:x")];
        after[0].recency = Some(9);
        assert!(!background_unread_changed(&before, &after));
        // A muted room counts only its mentions.
        let mut before = before;
        before[1].notification_level = diddy_core::NotificationLevel::Mute;
        after[0].notification_level = diddy_core::NotificationLevel::Mute;
        after[0].unread_notifications = 3;
        assert!(!background_unread_changed(&before, &after));
    }

    #[test]
    fn other_unread_counts_in_the_background_redraw_their_badges() {
        let read = [listed("!a:x")];
        let mut unread = [listed("!a:x")];
        unread[0].unread_notifications = 1;
        assert!(background_unread_changed(&read, &unread));
        assert!(background_unread_changed(&unread, &read));
        // The same count, now with a mention among it.
        let mut mentioned = unread.clone();
        mentioned[0].unread_highlights = 1;
        assert!(background_unread_changed(&unread, &mentioned));
        // The first list of an account, and an unread room that is left.
        assert!(background_unread_changed(&[], &unread));
        assert!(background_unread_changed(&unread, &[]));
        // Muting a room takes its messages off the badge.
        let mut muted = unread.clone();
        muted[0].notification_level = diddy_core::NotificationLevel::Mute;
        assert!(background_unread_changed(&unread, &muted));
    }

    #[test]
    fn other_changes_to_rooms_in_the_background_redraw_nothing_by_themselves() {
        let before = [listed("!a:x"), listed("!b:x")];
        for change in [
            (|room| room.member_count = 3) as fn(&mut RoomSummary),
            |room| room.topic = Some("New".into()),
            |room| room.name = "New".into(),
            |room| room.avatar_url = Some("mxc://new".into()),
            |room| room.dm_display_name = Some("New".into()),
            |room| room.dm_avatar_url = Some("mxc://new".into()),
        ] {
            let mut after = before.clone();
            change(&mut after[1]);
            assert!(!background_unread_changed(&before, &after));
            // The badges still follow when the same update brings a message.
            after[1].unread_notifications = 1;
            assert!(background_unread_changed(&before, &after));
        }
        // Joined and left rooms with nothing unread.
        assert!(!background_unread_changed(&before[..1], &before));
        assert!(!background_unread_changed(&before, &before[..1]));
    }

    #[test]
    fn reopening_stops_at_the_selected_room_even_when_open() {
        let room = |id: &str, is_closed| RoomSummary {
            id: id.to_owned(),
            is_closed,
            ..Default::default()
        };
        let mut rooms = [room("!open:x", false), room("!closed:x", true)];
        let mut visited = 0;
        let entries = rooms.iter_mut().inspect(|_| visited += 1);
        assert!(closed_room(entries, "!open:x").is_none());
        assert_eq!(visited, 1);

        let closed = closed_room(rooms.iter_mut(), "!closed:x").expect("closed DM");
        assert_eq!(closed.id, "!closed:x");
        closed.is_closed = false;
        assert!(closed_room(rooms.iter_mut(), "!closed:x").is_none());
        assert!(closed_room(rooms.iter_mut(), "!missing:x").is_none());
    }

    #[test]
    fn a_space_timeline_is_titled_like_the_space() {
        let space = SpaceSummary {
            id: "!space:example.org".to_owned(),
            name: "Guild".to_owned(),
            avatar_url: Some("mxc://example.org/a".to_owned()),
            topic: None,
            parent_ids: Vec::new(),
            children: vec!["!room:example.org".to_owned()],
        };
        let room = space_as_room(&space);
        assert_eq!(room.id, space.id);
        assert_eq!(room.title(), "Guild");
        assert_eq!(room.avatar_url, space.avatar_url);
        assert!(!room.is_direct);
    }

    fn invite(room_id: &str) -> InviteSummary {
        InviteSummary {
            room_id: room_id.to_owned(),
            name: "Room".to_owned(),
            avatar_url: None,
            kind: InviteKind::Room,
            inviter_id: None,
            inviter_name: None,
        }
    }

    #[test]
    fn only_an_invitation_not_seen_before_is_news() {
        let (a, b, c) = (invite("!a:x"), invite("!b:x"), invite("!c:x"));
        assert_eq!(new_invite_count(&[], std::slice::from_ref(&a)), 1);
        assert_eq!(
            new_invite_count(std::slice::from_ref(&a), &[a.clone(), b.clone(), c]),
            2
        );
        assert_eq!(
            new_invite_count(&[a.clone(), b.clone()], std::slice::from_ref(&a)),
            0
        );
        assert_eq!(new_invite_count(&[a], &[]), 0);
    }

    #[test]
    fn invite_notification_is_worded_like_the_previous_client() {
        assert_eq!(
            invite_notification(1),
            (
                "Invitation".to_owned(),
                "You have 1 new invitation request.".to_owned()
            )
        );
        assert_eq!(
            invite_notification(3).1,
            "You have 3 new invitation requests."
        );
    }

    #[test]
    fn only_knownness_and_visibility_change_member_groups() {
        use Presence::*;
        let person = |state| UserPresence {
            user_id: "@ada:example.org".into(),
            state,
            status_msg: None,
            last_active_ago: Some(1),
        };
        let changed = |previous: Option<Presence>, next| {
            member_group_changed(previous.map(person).as_ref(), &person(next))
        };
        assert!(changed(None, Invisible));
        assert!(changed(None, Online));
        assert!(changed(Some(Invisible), Idle));
        assert!(changed(Some(DoNotDisturb), Invisible));
        assert!(!changed(Some(Invisible), Invisible));
        assert!(!changed(Some(Online), Idle));
        assert!(!changed(Some(Idle), DoNotDisturb));
    }

    fn typing(typing: bool) -> CoreEvent {
        CoreEvent::RoomTyping {
            room_id: "!room:example.org".into(),
            typing,
        }
    }

    #[test]
    fn queued_display_changes_keep_order_and_stop_before_a_session_change() {
        let (tx, rx) = async_channel::unbounded();
        let id = "@ava:example.org".to_owned();
        tx.try_send(CoreEvent::Profile {
            preview: false,
            user_id: id.clone(),
            profile: Arc::default(),
        })
        .expect("profile");
        tx.try_send(CoreEvent::Presence(UserPresence {
            user_id: id,
            state: Presence::Idle,
            status_msg: None,
            last_active_ago: None,
        }))
        .expect("presence");
        tx.try_send(typing(false)).expect("stop typing");
        tx.try_send(CoreEvent::Session(SessionState::LoggedOut))
            .expect("session");
        tx.try_send(typing(true)).expect("next account");
        drop(tx);

        let mut pending = None;
        let mut seen = Vec::new();
        let mut record = |event| {
            seen.push(event);
            true
        };
        assert!(route_batch(typing(true), &rx, &mut pending, &mut record));
        let session = pending.take().expect("held session change");
        assert!(route_batch(session, &rx, &mut pending, &mut record));
        assert!(pending.is_none());
        assert!(matches!(
            seen.as_slice(),
            [
                CoreEvent::RoomTyping { typing: true, .. },
                CoreEvent::Profile { .. },
                CoreEvent::Presence(_),
                CoreEvent::RoomTyping { typing: false, .. },
                CoreEvent::Session(SessionState::LoggedOut)
            ]
        ));
        assert_eq!(rx.len(), 1);
    }

    #[test]
    fn room_stream_events_batch_together_and_stop_before_rooms() {
        let (tx, rx) = async_channel::unbounded();
        tx.try_send(CoreEvent::Pins {
            room_id: "!r:x".into(),
            ids: Vec::new(),
        })
        .expect("pins");
        tx.try_send(CoreEvent::RoomSenders {
            room_id: "!r:x".into(),
            senders: diddy_core::RoomSenders::default(),
        })
        .expect("senders");
        tx.try_send(CoreEvent::RoomThreads {
            room_id: "!r:x".into(),
            threads: diddy_core::RoomThreads::default(),
        })
        .expect("threads");
        tx.try_send(CoreEvent::Rooms(Vec::new())).expect("rooms");
        drop(tx);

        let mut pending = None;
        let mut seen = Vec::new();
        let first = CoreEvent::Timeline {
            room_id: "!r:x".into(),
            update: diddy_core::TimelineUpdate::Retention(None),
        };
        assert!(route_batch(first, &rx, &mut pending, |event| {
            seen.push(event);
            true
        }));
        assert_eq!(seen.len(), 4);
        assert!(matches!(pending, Some(CoreEvent::Rooms(_))));
    }

    #[test]
    fn batches_are_bounded_and_stop_when_the_account_is_gone() {
        let (tx, rx) = async_channel::unbounded();
        for _ in 0..MAX_STATE_BATCH {
            tx.try_send(typing(true)).expect("typing");
        }
        let mut pending = None;
        assert!(route_batch(typing(false), &rx, &mut pending, |_| true));
        assert_eq!(rx.len(), 1);
        assert!(pending.is_none());
        assert!(!route_batch(typing(false), &rx, &mut pending, |_| false));
        assert_eq!(rx.len(), 1);
        assert!(route_batch(
            rx.try_recv().expect("last event"),
            &rx,
            &mut pending,
            |_| true
        ));
        assert!(pending.is_none());
    }

    #[test]
    fn only_a_shown_presence_change_redraws() {
        let presence = |state, status_msg: Option<&str>, last_active_ago| UserPresence {
            user_id: "@ava:example.org".to_owned(),
            state,
            status_msg: status_msg.map(str::to_owned),
            last_active_ago,
        };
        let known = presence(Presence::Online, Some("lunch"), Some(1_000));
        // Only the last activity moved: nothing shows it.
        assert!(presence_shows_the_same(
            &known,
            &presence(Presence::Online, Some("lunch"), Some(61_000))
        ));
        assert!(!presence_shows_the_same(
            &known,
            &presence(Presence::Idle, Some("lunch"), Some(1_000))
        ));
        assert!(!presence_shows_the_same(
            &known,
            &presence(Presence::Online, None, Some(1_000))
        ));
    }

    #[test]
    fn only_our_account_and_open_chat_partners_are_always_kept() {
        let session = SessionState::LoggedIn {
            user_id: "@me:x".into(),
            device_id: "phone".into(),
        };
        let room = |id: &str, is_direct, is_closed| RoomSummary {
            dm_user_id: Some(id.to_owned()),
            is_direct,
            is_closed,
            ..Default::default()
        };
        let rooms = [
            room("@open:x", true, false),
            room("@closed:x", true, true),
            room("@other:x", false, false),
        ];
        assert_eq!(
            kept_users(&rooms, &session),
            HashSet::from(["@me:x", "@open:x"])
        );
    }

    #[test]
    fn previews_only_fill_empty_profile_slots() {
        assert!(accept_profile(false, true));
        assert!(!accept_profile(true, true));
        assert!(accept_profile(true, false));
        assert!(accept_profile(false, false));
    }

    #[test]
    fn a_repeated_profile_needs_no_redraw() {
        let profile = |name: &str| UserProfile {
            display_name: Some(name.to_owned()),
            ..UserProfile::default()
        };
        assert!(profile_repeats(Some(&profile("Ava")), &profile("Ava")));
        assert!(!profile_repeats(Some(&profile("Ava")), &profile("Leo")));
        // The first answer always shows.
        assert!(!profile_repeats(None, &profile("Ava")));
    }
}
