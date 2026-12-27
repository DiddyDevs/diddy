//! Who is in the call.

use crate::port::{DeviceAddress, Transport};
use crate::view::Intent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Sticky,
    State,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub user_id: String,
    pub device_id: Option<String>,
    pub format: Format,
    pub event_id: String,
    pub slot_id: String,
    pub joined_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub transports: Vec<Transport>,
    pub intent: Option<Intent>,
    pub key_type: &'static str,
}

impl Member {
    pub fn address(&self) -> Option<DeviceAddress> {
        Some(DeviceAddress {
            user_id: self.user_id.clone(),
            device_id: self.device_id.clone()?,
        })
    }
}
