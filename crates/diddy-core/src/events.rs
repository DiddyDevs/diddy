#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    LoggedOut,
    Restoring,
    LoggedIn { user_id: String, device_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncState {
    Idle,
    Running,
    /// The server is unreachable; the sync service retries on its own.
    Offline,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomSummary {
    pub id: String,
    pub name: String,
    pub is_direct: bool,
    pub unread_notifications: u64,
    pub unread_highlights: u64,
    /// Server-provided ordering key, higher is more recent.
    pub recency: Option<u64>,
}

#[derive(Clone, Debug)]
pub enum CoreEvent {
    Session(SessionState),
    Sync(SyncState),
    /// The complete, sorted list of joined rooms.
    Rooms(Vec<RoomSummary>),
    /// The homeserver rejected the access token; the user must log in again.
    SessionExpired,
}
