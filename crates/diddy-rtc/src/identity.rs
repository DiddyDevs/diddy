//! Which participant of a media server is which member.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use sha2::{Digest as _, Sha256};

use crate::members::Member;

/// The LiveKit identities a member may have.
pub fn candidates(member: &Member) -> Vec<String> {
    let mut found = Vec::new();
    if member.transports.iter().any(|to| to.url.is_some()) {
        let names = serde_json::json!([member.user_id, member.id]).to_string();
        found.push(STANDARD_NO_PAD.encode(Sha256::digest(names)));
    }
    if let Some(device) = &member.device_id
        && member.transports.iter().any(|to| to.service_url.is_some())
    {
        found.push(format!("{}:{device}", member.user_id));
    }
    found
}
