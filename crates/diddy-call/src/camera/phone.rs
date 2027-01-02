//! iOS camera policy. The orientation follows the interface, including rotation lock.
use super::{CallFailure, MediaDevice, VideoRotation};
use camera::{CameraFacing, DeviceInfo};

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
mod orientation {
    use super::Held;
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
}
#[cfg(target_os = "ios")]
pub(super) use orientation::held;
#[cfg(target_os = "ios")]
pub use orientation::set_held;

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
}
