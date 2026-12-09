use std::collections::HashSet;

use diddy_core::{Core, CoreEvent, RoomSummary, SessionState, SpaceSummary, SyncState};
use gpui::prelude::*;
use gpui::{App, Entity, Global};

use crate::rail::{self, RailSelection};

pub struct GlobalAppState(pub Entity<AppState>);

impl Global for GlobalAppState {}

pub struct AppState {
    core: Core,
    pub session: SessionState,
    pub sync: SyncState,
    pub rooms: Vec<RoomSummary>,
    pub selected_room: Option<String>,
    pub session_expired: bool,
    pub spaces: Vec<SpaceSummary>,
    /// Entry of the space rail; kept for the whole session.
    pub rail: RailSelection,
    /// Sub-spaces the user folded in the room list.
    pub collapsed_spaces: HashSet<String>,
    /// A room we created and want to select as soon as it shows up in `rooms`.
    pending_room: Option<String>,
}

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
            selected_room: None,
            session_expired: false,
            spaces: Vec::new(),
            rail: RailSelection::default(),
            collapsed_spaces: HashSet::new(),
            pending_room: None,
        }
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalAppState>().0.clone()
    }

    pub fn core(&self) -> &Core {
        &self.core
    }

    pub fn selected_room(&self) -> Option<&RoomSummary> {
        let id = self.selected_room.as_ref()?;
        self.rooms.iter().find(|room| &room.id == id)
    }

    pub fn select_room(&mut self, room_id: String, cx: &mut Context<Self>) {
        self.selected_room = Some(room_id);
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

    fn apply(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::Session(session) => {
                if !matches!(session, SessionState::LoggedIn { .. }) {
                    self.selected_room = None;
                    self.sync = SyncState::Idle;
                    self.spaces.clear();
                    self.rail = RailSelection::default();
                    self.collapsed_spaces.clear();
                    self.pending_room = None;
                }
                if matches!(session, SessionState::LoggedIn { .. }) {
                    self.session_expired = false;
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
                }
                self.rooms = rooms;
            }
            CoreEvent::SessionExpired => self.session_expired = true,
        }
        cx.notify();
    }
}
