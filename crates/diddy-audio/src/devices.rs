//! The microphones and speakers the system offers, under the names Diddy shows
//! and saves as the user's choice, and what an error of an open one means.

use rodio::cpal::{self, traits::DeviceTrait, traits::HostTrait};

#[cfg(target_os = "ios")]
static ROUTE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A route can change while both CPAL streams still appear healthy.
#[cfg(target_os = "ios")]
pub fn route_changed() {
    ROUTE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(target_os = "ios")]
pub fn route_revision() -> usize {
    ROUTE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Flattened input and output channel positions of the selected iOS route.
///
/// A multi-device route can put one input and one output from different
/// ports into the same global channel space. Capture reads `input` and
/// playback silences everything except `output_start..output_start + output_len`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallChannels {
    pub input: usize,
    pub input_total: usize,
    pub output_start: usize,
    pub output_len: usize,
    pub output_total: usize,
}

impl CallChannels {
    pub fn valid(self) -> bool {
        self.input_total > 0
            && self.input < self.input_total
            && self.output_len > 0
            && self.output_total > 0
            && self
                .output_start
                .checked_add(self.output_len)
                .is_some_and(|end| end <= self.output_total)
    }
}

/// One iOS route snapshot: the active mapping, and whether dual playout
/// requires it instead of ordinary stereo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallRoute {
    pub channels: Option<CallChannels>,
    pub required: bool,
}

#[cfg(target_os = "ios")]
static CALL_ROUTE: std::sync::LazyLock<std::sync::Mutex<CallRoute>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(CallRoute::default()));

/// Set the channel mapping and whether the next CPAL streams must use it.
/// Clearing `required` restores ordinary stereo playout.
#[cfg(target_os = "ios")]
pub fn set_call_channels(channels: Option<CallChannels>, required: bool) {
    let mut route = CALL_ROUTE.lock().expect("iOS route channel mapping");
    route.channels = channels;
    route.required = required;
}

/// One consistent iOS route snapshot for capture and playback.
#[cfg(target_os = "ios")]
pub fn call_route() -> CallRoute {
    *CALL_ROUTE.lock().expect("iOS route channel mapping")
}

#[cfg(not(target_os = "ios"))]
pub fn call_route() -> CallRoute {
    CallRoute::default()
}

#[cfg(target_os = "ios")]
static ACTIVATE: std::sync::OnceLock<fn() -> Result<(), String>> = std::sync::OnceLock::new();

/// iOS owns the audio session. Only activate it when capture is requested.
#[cfg(target_os = "ios")]
pub fn set_microphone_activation(activate: fn() -> Result<(), String>) {
    let _ = ACTIVATE.set(activate);
}

/// CPAL reads the current route's channel count. An inactive iOS session
/// can report zero, including after background playback releases the session.
#[cfg(not(target_family = "wasm"))]
pub fn microphone_host() -> anyhow::Result<cpal::Host> {
    #[cfg(target_os = "ios")]
    let activate = ACTIVATE
        .get()
        .ok_or_else(|| anyhow::anyhow!("no iOS audio session"))?;
    #[cfg(not(target_os = "ios"))]
    let activate = || Ok(());
    after_activation(activate, cpal::default_host)
}

#[cfg(not(target_family = "wasm"))]
fn after_activation<T>(
    activate: impl FnOnce() -> Result<(), String>,
    probe: impl FnOnce() -> T,
) -> anyhow::Result<T> {
    activate().map_err(anyhow::Error::msg)?;
    Ok(probe())
}

/// The microphones of `host`, each with its name.
pub fn inputs(host: &cpal::Host) -> Result<Vec<(String, cpal::Device)>, cpal::Error> {
    Ok(named(host.input_devices()?.collect()))
}

/// The speakers of `host`, each with its name.
pub fn outputs(host: &cpal::Host) -> Result<Vec<(String, cpal::Device)>, cpal::Error> {
    Ok(named(host.output_devices()?.collect()))
}

/// Whether a stream goes on after it reported an error of this kind: a buffer
/// that ran over or empty, no real time priority, or a move to the new default
/// device.
pub fn stream_still_runs(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged
    )
}

#[cfg(target_os = "linux")]
fn named(devices: Vec<cpal::Device>) -> Vec<(String, cpal::Device)> {
    let listed: Vec<(String, String)> = devices
        .iter()
        .map(|device| {
            let id = device.id().map(|id| id.id().to_owned());
            let description = device.description().map(|it| it.name().to_owned());
            (id.unwrap_or_default(), description.unwrap_or_default())
        })
        .collect();
    alsa_choice(&listed)
        .into_iter()
        .map(|(index, name)| (name, devices[index].clone()))
        .collect()
}

#[cfg(not(target_os = "linux"))]
fn named(devices: Vec<cpal::Device>) -> Vec<(String, cpal::Device)> {
    devices
        .into_iter()
        .filter_map(|device| {
            let name = device.description().ok()?.name().to_owned();
            Some((name, device))
        })
        .collect()
}

/// ALSA's devices for sound servers, in the order they are offered.
#[cfg(any(target_os = "linux", test))]
const ALSA_SERVERS: [&str; 5] = ["default", "pipewire", "pulse", "jack", "oss"];

/// Which of ALSA's devices are offered, as positions in `listed` (pairs of PCM
/// id and description) with the name of each: the sound servers' devices by
/// their id, and one per sound card by the card's name. ALSA itself lists a
/// dozen ways into every card.
#[cfg(any(target_os = "linux", test))]
fn alsa_choice(listed: &[(String, String)]) -> Vec<(usize, String)> {
    let servers = ALSA_SERVERS.iter().filter_map(|&server| {
        let index = listed.iter().position(|(id, _)| id == server)?;
        Some((index, server.to_owned()))
    });
    // Card number to the lowest device of it, and where that one is.
    let mut cards = std::collections::BTreeMap::<u32, (u32, usize)>::new();
    for (index, (id, _)) in listed.iter().enumerate() {
        let Some((card, device)) = plug_device(id) else {
            continue;
        };
        let lowest = cards.entry(card).or_insert((device, index));
        if device < lowest.0 {
            *lowest = (device, index);
        }
    }
    let cards = cards.into_values().map(|(_, index)| {
        let description = &listed[index].1;
        // "Card, Device": the card's name is what was shown and saved.
        let card = description
            .rsplit_once(", ")
            .map_or(description.as_str(), |(card, _)| card);
        (index, card.to_owned())
    });
    servers.chain(cards).collect()
}

/// The card and device numbers of `plughw:CARD=1,DEV=0`.
#[cfg(any(target_os = "linux", test))]
fn plug_device(id: &str) -> Option<(u32, u32)> {
    let (card, device) = id.strip_prefix("plughw:CARD=")?.split_once(",DEV=")?;
    Some((card.parse().ok()?, device.parse().ok()?))
}

#[cfg(test)]
mod tests {
    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn microphone_probes_only_after_successful_activation() {
        let active = std::cell::Cell::new(false);
        let channels = super::after_activation(
            || {
                active.set(true);
                Ok(())
            },
            || usize::from(active.get()),
        );
        assert_eq!(channels.unwrap(), 1);
        assert!(
            super::after_activation(|| Err("busy".into()), || panic!("probed inactive session"))
                .is_err()
        );
    }

    use super::*;

    fn listed(devices: &[(&str, &str)]) -> Vec<(String, String)> {
        devices
            .iter()
            .map(|&(id, description)| (id.to_owned(), description.to_owned()))
            .collect()
    }

    #[test]
    fn alsa_offers_the_servers_and_one_device_a_card() {
        let devices = listed(&[
            ("null", "Discard all samples"),
            ("pulse", "PulseAudio Sound Server"),
            ("default", "Default ALSA Output"),
            ("sysdefault:CARD=PCH", "HDA Intel PCH, ALC892 Analog"),
            ("plughw:CARD=PCH,DEV=0", "HDA Intel PCH, ALC892 Analog"),
            ("hw:CARD=1,DEV=3", "HDA NVidia, HDMI 0"),
            ("plughw:CARD=1,DEV=7", "HDA NVidia, HDMI 1"),
            ("plughw:CARD=1,DEV=3", "HDA NVidia, HDMI 0"),
            ("plughw:CARD=0,DEV=0", "HDA Intel PCH, ALC892 Analog"),
            ("plughw:CARD=2,DEV=0", "USB Microphone"),
        ]);
        let choice = alsa_choice(&devices);
        let choice: Vec<(&str, &str)> = choice
            .iter()
            .map(|(index, name)| (devices[*index].0.as_str(), name.as_str()))
            .collect();
        assert_eq!(
            choice,
            [
                ("default", "default"),
                ("pulse", "pulse"),
                ("plughw:CARD=0,DEV=0", "HDA Intel PCH"),
                ("plughw:CARD=1,DEV=3", "HDA NVidia"),
                ("plughw:CARD=2,DEV=0", "USB Microphone"),
            ]
        );
    }

    #[test]
    fn a_glitch_does_not_end_a_stream() {
        assert!(stream_still_runs(cpal::ErrorKind::Xrun));
        assert!(stream_still_runs(cpal::ErrorKind::DeviceChanged));
        assert!(!stream_still_runs(cpal::ErrorKind::DeviceNotAvailable));
        assert!(!stream_still_runs(cpal::ErrorKind::BackendError));
    }

    #[test]
    fn a_call_channel_map_stays_inside_the_flattened_route() {
        let valid = CallChannels {
            input: 1,
            input_total: 2,
            output_start: 2,
            output_len: 2,
            output_total: 4,
        };
        assert!(valid.valid());
        assert!(!CallChannels { input: 2, ..valid }.valid());
        assert!(
            !CallChannels {
                output_len: 0,
                ..valid
            }
            .valid()
        );
        assert!(
            !CallChannels {
                output_start: 3,
                ..valid
            }
            .valid()
        );
        assert!(
            !CallChannels {
                output_len: usize::MAX,
                ..valid
            }
            .valid()
        );
    }
}
