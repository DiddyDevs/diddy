use diddy_core::{Core, CoreEvent, RoomSummary, SessionState, SyncState};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, Global};

pub struct GlobalAppState(pub Entity<AppState>);

impl Global for GlobalAppState {}

pub struct AppState {
    core: Core,
    pub session: SessionState,
    pub sync: SyncState,
    pub rooms: Vec<RoomSummary>,
    pub selected_room: Option<String>,
    pub session_expired: bool,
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

    fn apply(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::Session(session) => {
                if !matches!(session, SessionState::LoggedIn { .. }) {
                    self.selected_room = None;
                    self.sync = SyncState::Idle;
                }
                if matches!(session, SessionState::LoggedIn { .. }) {
                    self.session_expired = false;
                }
                self.session = session;
            }
            CoreEvent::Sync(sync) => self.sync = sync,
            CoreEvent::Rooms(rooms) => {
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
