//! Drives the calls of `diddy-rtc`: runs its requests over the Matrix SDK and its connections over
//! LiveKit.

pub mod call;
#[cfg(feature = "livekit")]
pub mod livekit;
pub mod matrix;
#[cfg(feature = "livekit")]
pub mod native;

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
    let other = targets.iter().map(|target| target.to_string());
    Ok(Config {
        format: if options.legacy_format {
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
        other: other.filter(|other| other != user.as_str()).next(),
        random: rand::random(),
        make_key: |_| MediaKey(rand::random::<[u8; 32]>().to_vec()),
    })
}
