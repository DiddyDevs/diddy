use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use diddy_core::profile::PROFILE_TTL;
use diddy_core::{
    ConnectionProfile, Core, CoreEvent, EncryptionStatus, IncomingCall, IncomingCallKind,
    InviteSummary, LeftRoomSummary, NotificationDefaults, PresenceSettings, RoomSummary,
    RoomThreads, SessionState, SpaceSummary, SwitchedAccount, SyncState, UserPresence, UserProfile,
    VerificationFlow, VerificationStage,
};
use gpui::prelude::*;
use gpui::{App, Entity, EventEmitter, Global};

use crate::audio::{AppSound, Audio};
use crate::call_state::{self, CallUiState};
use crate::components::IdleTracker;
use crate::desktop;
use crate::idle;
use crate::rail::{self, RailSelection, RailView};
use crate::views::update_banner::Updates;

/// A page shown in place of the selected room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    /// The public room directory.
    Explore,
    /// Everything a space lists, joined or not (its ID).
    Lobby(String),
    /// The Inbox's pages (see [`rail::INBOX_PAGES`]).
    Notifications,
    Invites,
    Saved,
}

pub struct GlobalAppState(pub Entity<AppState>);

impl Global for GlobalAppState {}

/// An event some view asked to show, see [`AppState::open_event`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventTarget {
    pub room_id: String,
    pub event_id: String,
    /// Tells a new request apart from one already handled, also for the same
    /// event.
    pub seq: u64,
}

pub struct AppState {
    core: Core,
    pub session: SessionState,
    pub sync: SyncState,
    pub rooms: Vec<RoomSummary>,
    pub presences: HashMap<String, UserPresence>,
    pub own_presence: PresenceSettings,
    /// Profiles loaded so far, by user id.
    pub profiles: HashMap<String, Arc<UserProfile>>,
    /// When each profile was last asked for, so rendering does not ask again.
    profile_requests: HashMap<String, Instant>,
    /// Direct-chat partners whose presence has been asked for this session.
    presence_requests: HashSet<String>,
    /// MXC URI of the user's own avatar, fetched after signing in.
    pub own_avatar_url: Option<String>,
    pub selected_room: Option<String>,
    /// The latest request to show an event (search results, notifications,
    /// pins…); the timeline opens its room at it. See [`AppState::open_event`].
    pub event_target: Option<EventTarget>,
    /// A space opened as a room by its "Event Timeline" (developer tools).
    /// Spaces are not in [`Self::rooms`], so it keeps its own summary.
    space_room: Option<RoomSummary>,
    pub session_expired: bool,
    pub spaces: Vec<SpaceSummary>,
    /// Entry of the space rail; kept for the whole session.
    pub rail: RailSelection,
    /// What each rail entry showed when the user last left it.
    rail_views: HashMap<RailSelection, RailView>,
    /// Sub-spaces the user folded in the room list.
    pub collapsed_spaces: HashSet<String>,
    /// A room we created and want to select as soon as it shows up in `rooms`.
    pending_room: Option<String>,
    /// Whether the rail should also move to where that room is listed.
    reveal_pending: bool,
    pub invites: Vec<InviteSummary>,
    /// Rooms where someone else is typing right now.
    pub typing_rooms: HashSet<String>,
    /// Whether the invitations of this session have arrived once; only later
    /// ones are news.
    invites_loaded: bool,
    pub left_rooms: Vec<LeftRoomSummary>,
    /// Whether the member panel is shown next to the room.
    pub show_members: bool,
    /// What covers the room, if anything. Selecting a room or a rail entry
    /// closes it.
    pub page: Option<Page>,
    /// The Inbox page shown last, which the Inbox tile opens again.
    last_inbox_page: Option<Page>,
    pub encryption: EncryptionStatus,
    /// Verification flows in the order they started, finished ones included
    /// until the user closes their dialog.
    pub verifications: Vec<VerificationFlow>,
    /// Closed flows; late events for them must not reopen the dialog.
    dismissed_verifications: HashSet<String>,
    window_focused: bool,
    idle: IdleTracker,
    pub(crate) updates: Updates,
    pub calls: CallUiState,
    /// The account's notification rules; `None` until the core reports them.
    pub notification_defaults: Option<NotificationDefaults>,
    /// Counts account switches; the event pump of a replaced core stops, and
    /// views that keep per-account state start over when it changes.
    core_generation: u64,
    /// The account switched to last; `None` for the one opened on start.
    pub switched_account: Option<ConnectionProfile>,
    /// The threads of the open room, with that room's id.
    threads: Option<(String, Rc<RoomThreads>)>,
}

/// How many invitations `now` has that `before` did not.
/// A space as the room it also is, for its "Event Timeline".
fn space_as_room(space: &SpaceSummary) -> RoomSummary {
    RoomSummary {
        id: space.id.clone(),
        name: space.name.clone(),
        avatar_url: space.avatar_url.clone(),
        ..RoomSummary::default()
    }
}

fn new_invite_count(before: &[InviteSummary], now: &[InviteSummary]) -> usize {
    now.iter()
        .filter(|invite| before.iter().all(|old| old.room_id != invite.room_id))
        .count()
}

/// Title and body of the system notification for `count` new invitations,
/// worded like the previous client's.
fn invite_notification(count: usize) -> (String, String) {
    (
        "Invitation".to_owned(),
        format!("You have {count} new invitation request."),
    )
}

/// Timeline and typing events are forwarded as they come, so the timeline view
/// can update its list incrementally instead of re-reading all of the state.
/// Member lists go straight to the member panel.
impl EventEmitter<CoreEvent> for AppState {}

impl AppState {
    pub fn new(
        core: Core,
        events: async_channel::Receiver<CoreEvent>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::pump_events(events, 0, cx);
        Self::restore(&core, cx);

        Self {
            core,
            session: SessionState::Restoring,
            sync: SyncState::Idle,
            rooms: Vec::new(),
            presences: HashMap::new(),
            own_presence: PresenceSettings::default(),
            profiles: HashMap::new(),
            profile_requests: HashMap::new(),
            presence_requests: HashSet::new(),
            own_avatar_url: None,
            selected_room: None,
            space_room: None,
            session_expired: false,
            spaces: Vec::new(),
            rail: RailSelection::default(),
            rail_views: HashMap::new(),
            collapsed_spaces: HashSet::new(),
            pending_room: None,
            reveal_pending: false,
            event_target: None,
            invites: Vec::new(),
            typing_rooms: HashSet::new(),
            invites_loaded: false,
            left_rooms: Vec::new(),
            show_members: false,
            page: None,
            last_inbox_page: None,
            encryption: EncryptionStatus::default(),
            verifications: Vec::new(),
            dismissed_verifications: HashSet::new(),
            window_focused: false,
            idle: IdleTracker::new(idle::idle_after(), Instant::now()),
            updates: Updates::default(),
            calls: CallUiState::default(),
            notification_defaults: None,
            core_generation: 0,
            switched_account: None,
            threads: None,
        }
    }

    /// Applies the core's events until the core is replaced.
    fn pump_events(
        events: async_channel::Receiver<CoreEvent>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let current = this.update(cx, |state, cx| {
                    let current = state.core_generation == generation;
                    if current {
                        state.apply(event, cx);
                    }
                    current
                });
                if !matches!(current, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn restore(core: &Core, cx: &mut Context<Self>) {
        // Failures arrive as `SessionState::LoggedOut`.
        let restore = core.restore();
        cx.background_spawn(async move {
            let _ = restore.await;
        })
        .detach();
    }

    /// Replaces the core with the one of another account (see
    /// [`Core::switch_account`], which already stopped the old one) and
    /// restores that account's session. Everything of the old account is
    /// cleared the way signing out clears it.
    pub fn switch_account(&mut self, switched: SwitchedAccount, cx: &mut Context<Self>) {
        let SwitchedAccount {
            core,
            events,
            profile,
        } = switched;
        self.core_generation += 1;
        self.core = core;
        self.switched_account = Some(profile);
        self.rooms.clear();
        self.session_expired = false;
        self.apply(CoreEvent::Session(SessionState::Restoring), cx);
        crate::apply_settings_to_core(&self.core, &crate::settings::current(cx));
        self.core
            .initialize_call_devices(crate::settings::current(cx).call_devices);
        Self::pump_events(events, self.core_generation, cx);
        Self::restore(&self.core, cx);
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
        let now = Instant::now();
        if self
            .profile_requests
            .get(user_id)
            .is_some_and(|at| now.duration_since(*at) < PROFILE_TTL)
        {
            return;
        }
        self.profile_requests.insert(user_id.to_owned(), now);
        self.request_profile(user_id.to_owned(), false, cx);
    }

    /// Loads a profile; `force` skips the core's cache.
    pub fn request_profile(&self, user_id: String, force: bool, cx: &mut Context<Self>) {
        let request = self.core.request_profile(user_id, force);
        cx.background_spawn(async move {
            if let Err(err) = request.await {
                tracing::warn!("loading a profile failed: {err:#}");
            }
        })
        .detach();
    }

    /// Asks once for the presence of every new direct-chat partner, for the
    /// badge on their avatar in the room list. Updates arrive as presence
    /// events afterwards.
    fn request_dm_presence(&mut self, cx: &mut Context<Self>) {
        let new: Vec<String> = rail::dm_presence_to_request(&self.rooms, &self.presence_requests)
            .into_iter()
            .map(str::to_owned)
            .collect();
        for user_id in new {
            self.presence_requests.insert(user_id.clone());
            let request = self.core.request_presence(user_id);
            cx.background_spawn(async move {
                // Common: many servers do not share presence.
                if let Err(err) = request.await {
                    tracing::debug!("no presence: {err:#}");
                }
            })
            .detach();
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
        if self.rail == RailSelection::Inbox
            && let Some(room) = self.rooms.iter().find(|room| room.id == room_id)
        {
            self.rail = rail::selection_showing(room, &self.rail, &self.spaces);
        }
        self.selected_room = Some(room_id);
        self.page = None;
        self.update_focused_room();
        cx.notify();
    }

    /// Selects `room_id` and has the timeline scroll to `event_id` and
    /// highlight it, loading the messages around it if they are not loaded.
    pub fn open_event(&mut self, room_id: String, event_id: String, cx: &mut Context<Self>) {
        let seq = self.event_target.as_ref().map_or(0, |target| target.seq) + 1;
        self.event_target = Some(EventTarget {
            room_id: room_id.clone(),
            event_id,
            seq,
        });
        self.select_room(room_id, cx);
    }

    pub fn select_rail(&mut self, selection: RailSelection, cx: &mut Context<Self>) {
        self.rail = selection;
        self.page = None;
        self.update_focused_room();
        cx.notify();
    }

    /// Opens a rail entry the way its tile does: it shows again the room or
    /// lobby it showed when the user left it (see [`rail::view_to_restore`]).
    pub fn open_rail(&mut self, selection: RailSelection, cx: &mut Context<Self>) {
        self.remember_rail_view();
        let view = rail::view_to_restore(
            &selection,
            self.rail_views.get(&selection),
            &self.rooms,
            &self.spaces,
        );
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
        self.update_focused_room();
        cx.notify();
    }

    /// Opens the Inbox the way its tile does, on `page` or else the one
    /// [`rail::inbox_page_to_open`] picks.
    pub fn open_inbox(&mut self, page: Option<Page>, cx: &mut Context<Self>) {
        self.remember_rail_view();
        let page = page.unwrap_or_else(|| {
            rail::inbox_page_to_open(self.last_inbox_page.as_ref(), self.invites.len())
        });
        self.rail = RailSelection::Inbox;
        self.selected_room = None;
        self.open_page(page, cx);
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
        if rail::is_inbox_page(&page) {
            self.last_inbox_page = Some(page.clone());
        }
        self.page = Some(page);
        self.update_focused_room();
        cx.notify();
    }

    pub fn close_page(&mut self, cx: &mut Context<Self>) {
        self.page = None;
        self.update_focused_room();
        cx.notify();
    }

    /// Whether the user is in the room or space.
    pub fn is_joined(&self, room_id: &str) -> bool {
        self.rooms.iter().any(|room| room.id == room_id)
            || self.spaces.iter().any(|space| space.id == room_id)
    }

    pub fn toggle_space_collapsed(&mut self, space_id: &str, cx: &mut Context<Self>) {
        if !self.collapsed_spaces.remove(space_id) {
            self.collapsed_spaces.insert(space_id.to_owned());
        }
        cx.notify();
    }

    /// Selects `room_id`, or as soon as the core reports it if it is new.
    pub fn select_room_when_available(&mut self, room_id: String, cx: &mut Context<Self>) {
        self.reveal_pending = false;
        if self.rooms.iter().any(|room| room.id == room_id) {
            self.pending_room = None;
            self.select_room(room_id, cx);
        } else {
            self.pending_room = Some(room_id);
        }
    }

    /// Opens a room or space that was just joined: moves the rail to where it
    /// is listed and selects it, now or once the core reports it.
    pub fn reveal_room(&mut self, room_id: String, cx: &mut Context<Self>) {
        if self.spaces.iter().any(|space| space.id == room_id) {
            self.pending_room = None;
            self.select_rail(RailSelection::Space(room_id), cx);
            return;
        }
        match self.rooms.iter().find(|room| room.id == room_id) {
            Some(room) => {
                self.rail = rail::selection_showing(room, &self.rail, &self.spaces);
                self.pending_room = None;
                self.select_room(room_id, cx);
            }
            None => {
                self.pending_room = Some(room_id);
                self.reveal_pending = true;
            }
        }
    }

    pub fn set_show_members(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_members != show {
            self.show_members = show;
            cx.notify();
        }
    }

    /// Closes a flow's dialog and tells the core to stop following it.
    pub fn dismiss_verification(&mut self, flow_id: &str, cx: &mut Context<Self>) {
        self.verifications.retain(|flow| flow.flow_id != flow_id);
        self.dismissed_verifications.insert(flow_id.to_owned());
        self.core.dismiss_verification(flow_id.to_owned());
        cx.notify();
    }

    pub fn unread_total(&self) -> u64 {
        desktop::unread_total(&self.rooms)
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
    }

    fn report_idle(&mut self, now: Instant, cx: &mut Context<Self>) {
        let signed_in =
            matches!(self.session, SessionState::LoggedIn { .. }) && !self.session_expired;
        if let Some(idle) = self.idle.report(now, signed_in) {
            tracing::info!("automatic idle: {}", if idle { "away" } else { "back" });
            let request = self.core.set_idle(idle);
            cx.background_spawn(async move {
                if let Err(err) = request.await {
                    tracing::warn!("updating the idle presence failed: {err:#}");
                }
            })
            .detach();
        }
    }

    pub(crate) fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
        self.update_focused_room();
    }

    /// Starts or stops the ringtone to match the incoming calls and the user's
    /// settings, and the ringback to match our own ringing. Cheap, so call it
    /// whenever either may have changed.
    pub(crate) fn sync_ringing(&self, cx: &App) {
        let Some(audio) = cx.try_global::<Audio>() else {
            return;
        };
        let allowed = !self.session_expired && self.core.call_alerts_allowed();
        if self.calls.should_ring(allowed) {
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

    fn announce_incoming_call(&self, call: &IncomingCall, cx: &App) {
        if self.session_expired || !self.core.notifications_allowed_in(&call.room_id) {
            return;
        }
        let (title, body) = call_state::incoming_notification(call);
        desktop::show_notification(call.room_id.clone(), title, body, cx);
        // A ring has its own sound, played by `sync_ringing`.
        if call.kind == IncomingCallKind::Notify
            && let Some(audio) = cx.try_global::<Audio>()
        {
            audio.player.play(AppSound::Notification);
        }
    }

    fn update_focused_room(&self) {
        // Behind a page the room is not being looked at.
        self.core
            .set_focused_room(if self.window_focused && self.page.is_none() {
                self.selected_room.clone()
            } else {
                None
            });
    }

    fn apply(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::Session(session) => {
                if !matches!(session, SessionState::LoggedIn { .. }) {
                    self.selected_room = None;
                    self.update_focused_room();
                    self.sync = SyncState::Idle;
                    self.spaces.clear();
                    self.rail = RailSelection::default();
                    self.rail_views.clear();
                    self.collapsed_spaces.clear();
                    self.pending_room = None;
                    self.invites.clear();
                    self.invites_loaded = false;
                    self.typing_rooms.clear();
                    self.left_rooms.clear();
                    self.show_members = false;
                    self.page = None;
                    self.last_inbox_page = None;
                    self.encryption = EncryptionStatus::default();
                    self.verifications.clear();
                    self.dismissed_verifications.clear();
                    self.presences.clear();
                    self.own_presence = PresenceSettings::default();
                    self.profiles.clear();
                    self.profile_requests.clear();
                    self.presence_requests.clear();
                    self.own_avatar_url = None;
                    self.calls = CallUiState::default();
                    self.notification_defaults = None;
                    self.threads = None;
                    self.sync_ringing(cx);
                }
                if let SessionState::LoggedIn { user_id, .. } = &session {
                    self.session_expired = false;
                    // Name, picture and name colour; the answer is applied
                    // below like any other profile.
                    self.request_profile(user_id.clone(), false, cx);
                }
                self.session = session;
                self.report_idle(Instant::now(), cx);
            }
            CoreEvent::Sync(sync) => self.sync = sync,
            CoreEvent::Spaces(spaces) => {
                if !rail::is_valid(&self.rail, &spaces) {
                    self.rail = RailSelection::default();
                }
                self.spaces = spaces;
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
                if self.reveal_pending
                    && let Some(id) = self
                        .pending_room
                        .take_if(|id| self.spaces.iter().any(|space| &space.id == id))
                {
                    self.rail = RailSelection::Space(id);
                }
            }
            CoreEvent::Invites(invites) => {
                let new = new_invite_count(&self.invites, &invites);
                if self.invites_loaded
                    && new > 0
                    && !self.session_expired
                    && self.core.call_alerts_allowed()
                {
                    let (title, body) = invite_notification(new);
                    desktop::show_invite_notification(title, body, cx);
                    if let Some(audio) = cx.try_global::<Audio>() {
                        audio.player.play(AppSound::Invitation);
                    }
                } else if invites.len() < self.invites.len() {
                    // Accepted or declined, here or elsewhere: the notice is stale.
                    desktop::dismiss_invite_notification(cx);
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
                if !changed {
                    return;
                }
            }
            CoreEvent::LeftRooms(left_rooms) => self.left_rooms = left_rooms,
            CoreEvent::Rooms(rooms) => {
                if let Some(id) = self
                    .pending_room
                    .take_if(|id| rooms.iter().any(|r| &r.id == id))
                {
                    if (self.reveal_pending || self.rail == RailSelection::Inbox)
                        && let Some(room) = rooms.iter().find(|room| room.id == id)
                    {
                        self.rail = rail::selection_showing(room, &self.rail, &self.spaces);
                    }
                    self.selected_room = Some(id);
                    self.page = None;
                    self.update_focused_room();
                }
                if let Some(id) = &self.selected_room
                    && !rooms.iter().any(|room| &room.id == id)
                    && self.space_room.as_ref().is_none_or(|room| &room.id != id)
                {
                    self.selected_room = None;
                    self.update_focused_room();
                }
                self.rooms = rooms;
                self.request_dm_presence(cx);
            }
            CoreEvent::SessionExpired => {
                self.session_expired = true;
                self.sync_ringing(cx);
            }
            CoreEvent::Encryption(status) => self.encryption = status,
            CoreEvent::Verification(flow) => {
                if self.dismissed_verifications.contains(&flow.flow_id) {
                    return;
                }
                // Declining or aborting needs no further dialog.
                if matches!(flow.stage, VerificationStage::Cancelled { by_us: true, .. }) {
                    self.dismiss_verification(&flow.flow_id, cx);
                    return;
                }
                match self
                    .verifications
                    .iter_mut()
                    .find(|known| known.flow_id == flow.flow_id)
                {
                    Some(known) => *known = flow,
                    None => self.verifications.push(flow),
                }
            }
            CoreEvent::Call(event) => {
                let sounds = self.calls.apply(event);
                if let Some(audio) = cx.try_global::<Audio>() {
                    for sound in sounds {
                        audio.player.play(sound);
                    }
                }
                self.sync_ringing(cx);
            }
            CoreEvent::IncomingCall(call) => {
                self.announce_incoming_call(&call, cx);
                self.calls.add_incoming(call);
                self.sync_ringing(cx);
            }
            CoreEvent::IncomingCallEnded { room_id } => {
                self.calls.end_incoming(&room_id);
                self.sync_ringing(cx);
            }
            CoreEvent::Notification {
                room_id,
                title,
                body,
                is_highlight,
                ..
            } => {
                if !self.session_expired && self.core.notifications_allowed_in(&room_id) {
                    desktop::show_notification(room_id, title, body, cx);
                    if let Some(audio) = cx.try_global::<Audio>() {
                        audio.player.play(if is_highlight {
                            AppSound::Mention
                        } else {
                            AppSound::Message
                        });
                    }
                }
                return;
            }
            CoreEvent::UpdateAvailable {
                version,
                notes_url,
                asset,
            } => {
                self.updates.announce(version, notes_url, asset);
            }
            CoreEvent::OwnPresence(settings) => {
                self.own_presence = settings;
                // Do Not Disturb silences a call that is ringing.
                self.sync_ringing(cx);
            }
            CoreEvent::NotificationDefaults(defaults) => {
                self.notification_defaults = Some(defaults);
            }
            CoreEvent::Presence(presence) => {
                self.presences.insert(presence.user_id.clone(), presence);
            }
            CoreEvent::RoomThreads { room_id, threads } => {
                // A late report for a room we left must not replace the
                // current one.
                if self.selected_room.as_ref() != Some(&room_id) {
                    return;
                }
                self.threads = Some((room_id, Rc::new(threads)));
            }
            CoreEvent::Profile { user_id, profile } => {
                // No avatar can also mean the server did not answer, then the
                // known one stays.
                if self.own_user_id() == Some(user_id.as_str()) && profile.matrix_loaded {
                    self.own_avatar_url = profile.avatar_url.clone();
                }
                self.profiles.insert(user_id, profile);
            }
            CoreEvent::Timeline { .. }
            | CoreEvent::Typing { .. }
            | CoreEvent::Thread { .. }
            | CoreEvent::Members { .. }
            | CoreEvent::RoomSettings(_)
            | CoreEvent::SpaceChildChanged { .. } => {
                // Nothing else observes these, so skip the notify below.
                cx.emit(event);
                return;
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::InviteKind;

    use super::*;

    #[test]
    fn a_space_timeline_is_titled_like_the_space() {
        let space = SpaceSummary {
            id: "!space:example.org".to_owned(),
            name: "Guild".to_owned(),
            avatar_url: Some("mxc://example.org/a".to_owned()),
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
            "You have 3 new invitation request."
        );
    }
}
