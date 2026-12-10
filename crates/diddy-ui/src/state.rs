use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use diddy_core::profile::PROFILE_TTL;
use diddy_core::{
    Core, CoreEvent, EncryptionStatus, PresenceSettings, RoomSummary, SessionState, SpaceSummary,
    SyncState, UserPresence, UserProfile, VerificationFlow, VerificationStage,
};
use gpui::prelude::*;
use gpui::{App, Entity, EventEmitter, Global};

use crate::call_state::CallUiState;
use crate::desktop;
use crate::rail::{self, RailSelection};
use crate::views::update_banner::Updates;

pub struct GlobalAppState(pub Entity<AppState>);

impl Global for GlobalAppState {}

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
    /// MXC URI of the user's own avatar, fetched after signing in.
    pub own_avatar_url: Option<String>,
    pub selected_room: Option<String>,
    pub session_expired: bool,
    pub spaces: Vec<SpaceSummary>,
    /// Entry of the space rail; kept for the whole session.
    pub rail: RailSelection,
    /// Sub-spaces the user folded in the room list.
    pub collapsed_spaces: HashSet<String>,
    /// A room we created and want to select as soon as it shows up in `rooms`.
    pending_room: Option<String>,
    pub encryption: EncryptionStatus,
    /// Verification flows in the order they started, finished ones included
    /// until the user closes their dialog.
    pub verifications: Vec<VerificationFlow>,
    /// Closed flows; late events for them must not reopen the dialog.
    dismissed_verifications: HashSet<String>,
    window_focused: bool,
    pub(crate) updates: Updates,
    pub calls: CallUiState,
}

/// Timeline and typing events are forwarded as they come, so the timeline view
/// can update its list incrementally instead of re-reading all of the state.
impl EventEmitter<CoreEvent> for AppState {}

impl AppState {
    pub fn new(
        core: Core,
        events: async_channel::Receiver<CoreEvent>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |state, cx| state.apply(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Failures arrive as `SessionState::LoggedOut`.
        let restore = core.restore();
        cx.background_spawn(async move {
            let _ = restore.await;
        })
        .detach();

        Self {
            core,
            session: SessionState::Restoring,
            sync: SyncState::Idle,
            rooms: Vec::new(),
            presences: HashMap::new(),
            own_presence: PresenceSettings::default(),
            profiles: HashMap::new(),
            profile_requests: HashMap::new(),
            own_avatar_url: None,
            selected_room: None,
            session_expired: false,
            spaces: Vec::new(),
            rail: RailSelection::default(),
            collapsed_spaces: HashSet::new(),
            pending_room: None,
            encryption: EncryptionStatus::default(),
            verifications: Vec::new(),
            dismissed_verifications: HashSet::new(),
            window_focused: false,
            updates: Updates::default(),
            calls: CallUiState::default(),
        }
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

    pub fn selected_room(&self) -> Option<&RoomSummary> {
        let id = self.selected_room.as_ref()?;
        self.rooms.iter().find(|room| &room.id == id)
    }

    pub fn select_room(&mut self, room_id: String, cx: &mut Context<Self>) {
        self.selected_room = Some(room_id);
        self.update_focused_room();
        cx.notify();
    }

    pub fn select_rail(&mut self, selection: RailSelection, cx: &mut Context<Self>) {
        self.rail = selection;
        cx.notify();
    }

    pub fn toggle_space_collapsed(&mut self, space_id: &str, cx: &mut Context<Self>) {
        if !self.collapsed_spaces.remove(space_id) {
            self.collapsed_spaces.insert(space_id.to_owned());
        }
        cx.notify();
    }

    /// Selects `room_id`, or as soon as the core reports it if it is new.
    pub fn select_room_when_available(&mut self, room_id: String, cx: &mut Context<Self>) {
        if self.rooms.iter().any(|room| room.id == room_id) {
            self.pending_room = None;
            self.select_room(room_id, cx);
        } else {
            self.pending_room = Some(room_id);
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

    pub(crate) fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
        self.update_focused_room();
    }

    fn update_focused_room(&self) {
        self.core.set_focused_room(if self.window_focused {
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
                    self.collapsed_spaces.clear();
                    self.pending_room = None;
                    self.encryption = EncryptionStatus::default();
                    self.verifications.clear();
                    self.dismissed_verifications.clear();
                    self.presences.clear();
                    self.own_presence = PresenceSettings::default();
                    self.profiles.clear();
                    self.profile_requests.clear();
                    self.own_avatar_url = None;
                    self.calls = CallUiState::default();
                }
                if let SessionState::LoggedIn { user_id, .. } = &session {
                    self.session_expired = false;
                    let request = self.core.user_avatar_url(user_id.clone());
                    cx.spawn(async move |this, cx| {
                        if let Ok(url) = request.await {
                            this.update(cx, |state, cx| {
                                state.own_avatar_url = url;
                                cx.notify();
                            })
                            .ok();
                        }
                    })
                    .detach();
                }
                self.session = session;
            }
            CoreEvent::Sync(sync) => self.sync = sync,
            CoreEvent::Spaces(spaces) => {
                if !rail::is_valid(&self.rail, &spaces) {
                    self.rail = RailSelection::default();
                }
                self.spaces = spaces;
            }
            CoreEvent::Rooms(rooms) => {
                if let Some(id) = self
                    .pending_room
                    .take_if(|id| rooms.iter().any(|r| &r.id == id))
                {
                    self.selected_room = Some(id);
                }
                if let Some(id) = &self.selected_room
                    && !rooms.iter().any(|room| &room.id == id)
                {
                    self.selected_room = None;
                    self.update_focused_room();
                }
                self.rooms = rooms;
            }
            CoreEvent::SessionExpired => self.session_expired = true,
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
            CoreEvent::Call(event) => self.calls.apply(event),
            CoreEvent::Notification {
                room_id,
                title,
                body,
                is_highlight,
                ..
            } => {
                if !self.session_expired && self.core.notifications_allowed_in(&room_id) {
                    desktop::show_notification(room_id, title, body, cx);
                    if let Some(audio) = cx.try_global::<crate::audio::Audio>() {
                        audio.player.play(if is_highlight {
                            crate::audio::AppSound::Mention
                        } else {
                            crate::audio::AppSound::Message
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
            CoreEvent::OwnPresence(settings) => self.own_presence = settings,
            CoreEvent::Presence(presence) => {
                self.presences.insert(presence.user_id.clone(), presence);
            }
            CoreEvent::Profile { user_id, profile } => {
                // No avatar can also mean the server did not answer, so the
                // known one stays.
                if self.own_user_id() == Some(user_id.as_str()) && profile.avatar_url.is_some() {
                    self.own_avatar_url = profile.avatar_url.clone();
                }
                self.profiles.insert(user_id, profile);
            }
            CoreEvent::Timeline { .. } | CoreEvent::Typing { .. } | CoreEvent::Thread { .. } => {
                // Nothing else observes these, so skip the notify below.
                cx.emit(event);
                return;
            }
        }
        cx.notify();
    }
}
