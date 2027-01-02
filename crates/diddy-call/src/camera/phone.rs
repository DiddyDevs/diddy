//! iOS camera policy. The orientation follows the interface, including rotation lock.
use camera::{CameraFacing, DeviceInfo};
use tokio::sync::watch;

use super::{CallFailure, FRAME_TIMEOUT, MediaDevice, VideoRotation};

pub(super) fn ordered(mut devices: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
    devices.sort_by_key(|device| match device.facing {
        CameraFacing::Front => 0,
        CameraFacing::Back => 1,
        _ => 2,
    });
    devices
}

pub(super) fn default_camera(devices: Vec<MediaDevice>) -> Result<String, CallFailure> {
    devices
        .into_iter()
        .next()
        .map(|d| d.id)
        .ok_or(CallFailure::NoCamera)
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Held {
    Portrait,
    UpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

pub(super) fn turn(held: Held, front: bool) -> VideoRotation {
    use Held::*;
    use VideoRotation::*;
    match (held, front) {
        (Portrait, _) => Deg90,
        (UpsideDown, _) => Deg270,
        (LandscapeRight, false) | (LandscapeLeft, true) => Deg0,
        (LandscapeLeft, false) | (LandscapeRight, true) => Deg180,
    }
}

#[cfg(target_os = "ios")]
mod lifecycle {
    use super::{Held, watch};
    use std::sync::atomic::{AtomicU8, Ordering};

    static HELD: AtomicU8 = AtomicU8::new(Held::Portrait as u8);
    pub fn set_held(held: Held) {
        HELD.store(held as u8, Ordering::Relaxed);
    }

    pub(crate) fn held() -> Held {
        match HELD.load(Ordering::Relaxed) {
            n if n == Held::LandscapeLeft as u8 => Held::LandscapeLeft,
            n if n == Held::LandscapeRight as u8 => Held::LandscapeRight,
            n if n == Held::UpsideDown as u8 => Held::UpsideDown,
            _ => Held::Portrait,
        }
    }

    // A watch also wakes a pending frame wait, even if suspension spans the deadline.
    pub(crate) static AWAY: std::sync::LazyLock<watch::Sender<bool>> =
        std::sync::LazyLock::new(|| watch::channel(false).0);

    pub fn set_away(away: bool) {
        AWAY.send_if_modified(|value| std::mem::replace(value, away) != away);
    }
}
#[cfg(target_os = "ios")]
pub(super) use lifecycle::{AWAY, held};
#[cfg(target_os = "ios")]
pub use lifecycle::{set_away, set_held};

pub(super) async fn wait<T>(
    next: impl Future<Output = T>,
    mut away: watch::Receiver<bool>,
) -> Result<T, tokio::time::error::Elapsed> {
    tokio::pin!(next);
    loop {
        // Keep the same capture request alive, but start a fresh timeout on resume.
        let paused = *away.borrow_and_update();
        tokio::select! {
            biased;
            Ok(()) = away.changed() => continue,
            result = tokio::time::timeout(FRAME_TIMEOUT, &mut next), if !paused => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_rotation_for_each_interface_orientation() {
        use Held::*;
        use VideoRotation::*;
        for (held, back, front) in [
            (Portrait, Deg90, Deg90),
            (UpsideDown, Deg270, Deg270),
            (LandscapeLeft, Deg180, Deg0),
            (LandscapeRight, Deg0, Deg180),
        ] {
            assert_eq!(turn(held, false), back);
            assert_eq!(turn(held, true), front);
        }
    }

    #[test]
    fn camera_order_and_default() {
        use camera::{BackendId, CameraFacing::*, DeviceId};
        for (input, expected) in [
            (
                vec![Unknown, Back, Front, External, Front],
                vec![2, 4, 1, 0, 3],
            ),
            (vec![Unknown, Back], vec![1, 0]),
            (vec![Unknown], vec![0]),
            (vec![], vec![]),
        ] {
            let devices = ordered(
                input
                    .into_iter()
                    .enumerate()
                    .map(|(i, facing)| DeviceInfo {
                        id: DeviceId::new(BackendId::AV_FOUNDATION, i.to_string())
                            .expect("valid ID"),
                        name: String::new(),
                        description: String::new(),
                        stability: camera::IdentityStability::Native,
                        index: i as u32,
                        facing,
                        usb: None,
                    })
                    .collect(),
            );
            assert_eq!(
                devices.iter().map(|d| d.index).collect::<Vec<_>>(),
                expected
            );
            let list = devices
                .into_iter()
                .map(|d| MediaDevice {
                    id: d.index.to_string(),
                    name: d.name,
                })
                .collect();
            assert_eq!(
                default_camera(list),
                expected
                    .first()
                    .map(u32::to_string)
                    .ok_or(CallFailure::NoCamera)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn camera_keeps_a_pending_frame_until_the_app_returns() {
        let (tx, rx) = watch::channel(true);
        let task = tokio::spawn(wait(std::future::ready(42), rx));
        tokio::time::sleep(FRAME_TIMEOUT * 2).await;
        assert!(!task.is_finished());
        tx.send_replace(false);
        assert_eq!(task.await.expect("frame task").expect("frame"), 42);
    }

    #[tokio::test(start_paused = true)]
    async fn camera_gets_a_full_timeout_after_resuming() {
        use tokio::time::{Instant, sleep};
        let (tx, rx) = watch::channel(false);
        let start = Instant::now();
        let task = tokio::spawn(wait(std::future::pending::<()>(), rx));
        sleep(FRAME_TIMEOUT / 2).await;
        tx.send_replace(true);
        sleep(FRAME_TIMEOUT * 3).await;
        assert!(!task.is_finished());
        tx.send_replace(false);
        assert!(task.await.expect("frame task").is_err());
        assert!(start.elapsed() >= FRAME_TIMEOUT * 4 + FRAME_TIMEOUT / 2);
    }
}
