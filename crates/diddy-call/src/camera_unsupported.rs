//! Camera interface for targets without a native capture backend.

use anyhow::{Result, bail};
use matrix_rtc_transport::VideoFrame;

use crate::view::MediaDevice;

pub async fn list_devices() -> Result<Vec<MediaDevice>> {
    Ok(Vec::new())
}

pub async fn request_permission() -> Result<()> {
    bail!("Camera capture is unavailable on this platform.")
}

pub struct CameraInput;

impl CameraInput {
    pub async fn open(_id: Option<&str>) -> Result<Self> {
        bail!("Camera capture is unavailable on this platform.")
    }

    pub async fn next_frame(&mut self) -> Result<VideoFrame> {
        bail!("Camera capture is unavailable on this platform.")
    }

    pub async fn close(&self) {}
}
