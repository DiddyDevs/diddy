/// One of the account's devices (sessions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub device_id: String,
    pub display_name: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub last_seen_ts: Option<u64>,
    pub last_seen_ip: Option<String>,
    /// `None` while the server's key query has not answered.
    pub verified: Option<bool>,
    pub is_current: bool,
}
