//! Drives the calls of `diddy-rtc`: runs its requests over the Matrix SDK and its connections over
//! LiveKit.

pub mod call;
#[cfg(feature = "livekit")]
pub mod livekit;
pub mod matrix;
#[cfg(feature = "livekit")]
pub mod native;
pub mod receive;
pub mod roster;
#[cfg(feature = "livekit")]
mod streams;

use anyhow::{Context as _, Result};
use diddy_rtc::members::Format;
use diddy_rtc::port::{DeviceAddress, MediaKey};
use diddy_rtc::session::Config;
use diddy_rtc::view::{CallKind, Intent};

use crate::session::JoinOptions;

/// How to join the call of `room`.
pub fn config(room: &matrix_sdk::Room, options: &JoinOptions) -> Result<Config> {
    let client = room.client();
    let user = client.user_id().context("not logged in")?;
    let device = client.device_id().context("not logged in")?;
    let targets = room.direct_targets();
    let mut others = targets.iter().map(ToString::to_string);
    #[cfg_attr(not(feature = "test-control"), allow(unused_mut))]
    let mut legacy = options.legacy_format;
    // Diddy itself never starts a call in the current format, see crates/diddy/TEST_CONTROL.md.
    #[cfg(feature = "test-control")]
    if std::env::var_os("DIDDY_TEST_CURRENT_FORMAT").is_some() {
        legacy = false;
    }
    Ok(Config {
        format: if legacy {
            Format::State
        } else {
            Format::Sticky
        },
        kind: if options.direct {
            CallKind::Direct
        } else {
            CallKind::Group
        },
        announce: options.announce,
        intent: if options.video {
            Intent::Video
        } else {
            Intent::Audio
        },
        room_id: room.room_id().to_string(),
        us: DeviceAddress {
            user_id: user.to_string(),
            device_id: device.to_string(),
        },
        other: others.find(|other| other != user.as_str()),
        random: rand::random(),
        make_key: |_| MediaKey(rand::random::<[u8; 32]>().to_vec()),
    })
}
