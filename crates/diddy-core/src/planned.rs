use anyhow::anyhow;

/// Issue numbers of the open backends.
pub mod issue {
    pub const DEVICES: u32 = 75;
    pub const CONTACT_INFO: u32 = 77;
    pub const PUSH_TO_TALK: u32 = 84;
    pub const SETTINGS_SYNC: u32 = 85;
    /// Voices are in (the call menu sets them); screen shares have no sound yet.
    pub const CALL_VOLUMES: u32 = 88;
    /// Settings that are stored but not applied yet.
    pub const STORED_SETTINGS: u32 = 112;
}

/// The error every planned command returns. The text is shown to the user.
pub fn not_implemented(feature: &str, issue: u32) -> anyhow::Error {
    anyhow!("{feature} is not implemented yet (#{issue}).")
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_feature_and_the_issue() {
        let err = not_implemented("Creating a space", 48);
        assert_eq!(
            err.to_string(),
            "Creating a space is not implemented yet (#48)."
        );
    }
}
