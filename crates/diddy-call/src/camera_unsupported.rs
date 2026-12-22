//! Camera interface for targets without a native capture backend.

use anyhow::{Result, bail};
use matrix_rtc_transport::VideoFrame;

use crate::failure::CallFailure;
use crate::view::MediaDevice;

pub async fn list_devices() -> Result<Vec<MediaDevice>> {
    Ok(Vec::new())
}

pub async fn request_permission() -> Result<()> {
    bail!(CallFailure::CameraPlatform)
}

pub struct CameraInput;

impl CameraInput {
    pub async fn open(_id: Option<&str>) -> Result<Self> {
        bail!(CallFailure::CameraPlatform)
    }

    pub async fn next_frame(&mut self) -> Result<VideoFrame> {
        bail!(CallFailure::CameraPlatform)
    }

    pub async fn close(&self) {}
}
