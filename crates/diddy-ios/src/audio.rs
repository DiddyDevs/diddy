//! CPAL sees a single RemoteIO device. Select its ports on the shared
//! session, before CPAL asks for the hardware format. On iOS 26.2+, dualRoute
//! pairs a headset microphone with the built-in loudspeaker.
#![allow(unsafe_code)]

use std::ptr::NonNull;
use std::sync::{LazyLock, Mutex};

use diddy_ui::native::{AudioChoice, AudioRow};
use gpui::{App, NativeView, Window};
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, msg_send};
use objc2_avf_audio::{
    AVAudioSession as Session, AVAudioSessionCategoryMultiRoute,
    AVAudioSessionCategoryOptions as Options, AVAudioSessionCategoryPlayAndRecord,
    AVAudioSessionCategoryPlayback, AVAudioSessionModeDefault, AVAudioSessionPortBluetoothHFP,
    AVAudioSessionPortBluetoothLE, AVAudioSessionPortBuiltInMic, AVAudioSessionPortBuiltInReceiver,
    AVAudioSessionPortBuiltInSpeaker, AVAudioSessionPortDescription as Port,
    AVAudioSessionPortHeadphones, AVAudioSessionPortHeadsetMic,
    AVAudioSessionPortOverride as Override,
};
use objc2_foundation::{NSError, NSInteger, NSString};
use objc2_ui_kit::{UIDevice, UIUserInterfaceIdiom, UIView};

use crate::routing::{Change, Choice, Format, Output};
use crate::sound::Sound;
use diddy_audio::devices::CallChannels;

#[link(name = "AVKit", kind = "framework")]
unsafe extern "C" {}

// Capture starts on a worker, while the sheet and background player run on main.
static CHOICE: LazyLock<Mutex<Choice>> = LazyLock::new(Mutex::default);

fn error(err: Retained<NSError>) -> String {
    err.localizedDescription().to_string()
}

fn inputs(session: &Session) -> Vec<Retained<Port>> {
    // SAFETY: the session returns an immutable snapshot.
    unsafe { session.availableInputs() }.map_or_else(Vec::new, |ports| ports.iter().collect())
}

fn is(port: &Port, kind: Option<&NSString>) -> bool {
    // SAFETY: all ports have a type.
    kind.is_some_and(|kind| unsafe { port.portType() }.isEqualToString(kind))
}

fn dual_available() -> bool {
    objc2::available!(ios = 26.2)
}

fn dual_port(port: &Port) -> bool {
    // SAFETY: the port constants are immutable AVFAudio metadata.
    unsafe {
        is(port, AVAudioSessionPortHeadsetMic)
            || is(port, AVAudioSessionPortHeadphones)
            || is(port, AVAudioSessionPortBluetoothLE)
            || is(port, AVAudioSessionPortBluetoothHFP)
    }
}

fn port_channels(port: &Port) -> Result<usize, String> {
    // SAFETY: a route port only describes immutable hardware channels.
    let count = unsafe { port.channels() }.map_or(0, |channels| channels.len());
    if count == 0 {
        // SAFETY: a route port describes its immutable name.
        let name = unsafe { port.portName() };
        return Err(format!("No hardware channels for {}.", name));
    }
    Ok(count)
}

/// The dual route flattens each port's channels into one global array.
/// Play from the built-in speaker and capture from the selected microphone.
fn channel_mapping(session: &Session, choice: &Choice) -> Result<CallChannels, String> {
    let wanted = choice.input.as_deref().ok_or("No dual-route microphone.")?;
    // SAFETY: the session returns an immutable route snapshot and ports.
    let (route_inputs, route_outputs) = unsafe {
        let route = session.currentRoute();
        (route.inputs(), route.outputs())
    };
    let mut input_total = 0;
    let mut selected = None;
    for port in route_inputs.iter() {
        let count = port_channels(&port)?;
        // SAFETY: each port carries its immutable UID.
        let uid = unsafe { port.UID() }.to_string();
        if selected.is_none() && uid == wanted {
            selected = Some(input_total);
        }
        input_total += count;
    }
    let input = selected.ok_or("The selected dual-route microphone left the route.")?;
    let mut output_start = 0;
    let mut output_len = 0;
    let mut output_total = 0;
    for port in route_outputs.iter() {
        let count = port_channels(&port)?;
        // SAFETY: the built-in speaker constant is immutable metadata.
        if unsafe { is(&port, AVAudioSessionPortBuiltInSpeaker) } {
            output_start = output_total;
            output_len = count;
        }
        output_total += count;
    }
    if output_len == 0 {
        return Err("The dual route has no built-in speaker.".into());
    }
    let mapping = CallChannels {
        input,
        input_total,
        output_start,
        output_len,
        output_total,
    };
    if !mapping.valid() {
        return Err("Invalid dual-route channel map.".into());
    }
    Ok(mapping)
}

fn configure(session: &Session, choice: &Choice) -> Result<(), String> {
    let mut options = Options::AllowBluetoothHFP;
    if !choice.dual {
        options |= Options::MixWithOthers;
        if choice.a2dp() {
            options |= Options::AllowBluetoothA2DP | Options::DefaultToSpeaker;
        }
    }
    // SAFETY: the constants are from AVFAudio and the session is shared.
    unsafe {
        let dual_mode = choice
            .dual
            .then(|| NSString::from_str("AVAudioSessionModeDualRoute"));
        let mode = dual_mode.as_deref().or(AVAudioSessionModeDefault);
        let category = if choice.dual {
            AVAudioSessionCategoryMultiRoute
        } else {
            AVAudioSessionCategoryPlayAndRecord
        };
        let (Some(category), Some(mode)) = (category, mode) else {
            return Err("Audio session unavailable".into());
        };
        if !session.category().isEqualToString(category)
            || session.categoryOptions() != options
            || !session.mode().isEqualToString(mode)
        {
            session
                .setCategory_mode_options_error(category, mode, options)
                .map_err(error)?;
        }
    }
    Ok(())
}

fn feedback(session: &Session) {
    // iOS controls haptics and system sounds together. A refusal must never block audio.
    let allow = diddy_audio::allow_capture_feedback();
    // SAFETY: both methods are available on the shared session since iOS 13.
    unsafe {
        if session.allowHapticsAndSystemSoundsDuringRecording() != allow
            && let Err(err) = session.setAllowHapticsAndSystemSoundsDuringRecording_error(allow)
        {
            tracing::warn!("cannot set feedback during capture: {}", error(err));
        }
    }
}

pub fn prepare(sound: Sound) -> Result<(), String> {
    let mut choice = CHOICE.lock().expect("audio choice");
    if sound == Sound::Microphone {
        return apply(&mut choice, Change::Resume);
    }
    // SAFETY: alerts and background playback never request a microphone.
    unsafe {
        let (Some(category), Some(mode)) =
            (AVAudioSessionCategoryPlayback, AVAudioSessionModeDefault)
        else {
            return Err("Audio session unavailable".into());
        };
        let session = Session::sharedInstance();
        session
            .setCategory_mode_options_error(category, mode, Options::MixWithOthers)
            .map_err(error)?;
        choice.suspended();
    }
    Ok(())
}

pub fn activate() -> Result<(), String> {
    prepare(Sound::Microphone)
}

// Re-read both counts under the same lock as activation. A failed open also
// drops its guard. Never reopen the microphone or change routes on release.
pub fn capture_released() {
    let _choice = CHOICE.lock().expect("audio choice");
    // SAFETY: the shared session supports capture-thread use.
    let session = unsafe { Session::sharedInstance() };
    feedback(&session);
}

fn apply(choice: &mut Choice, change: Change) -> Result<(), String> {
    if choice.dual {
        // A failed dual activation must never let playback reopen in stereo.
        diddy_audio::devices::set_call_channels(None, true);
        if !dual_available() {
            return Err("Dual-route audio needs iOS 26.2.".into());
        }
    } else {
        diddy_audio::devices::set_call_channels(None, false);
    }
    // SAFETY: AVAudioSession supports capture-thread use. Resolve the UID
    // again after activation because category changes can replace ports.
    unsafe {
        let session = Session::sharedInstance();
        configure(&session, choice)?;
        feedback(&session);
        session.setActive_error(true).map_err(error)?;
        if !choice.needs_preferences(change) && !choice.dual {
            return Ok(());
        }
        if change == Change::Output && !choice.dual {
            session
                .overrideOutputAudioPort_error(Override::None)
                .map_err(error)?;
        }
        let ports = inputs(&session);
        let port = ports
            .iter()
            .find(|p| Some(p.UID().to_string()) == choice.input);
        if choice.input.is_some() && port.is_none() && change != Change::Resume {
            return Err("That microphone is no longer available.".into());
        }
        if choice.disconnected(port.is_some()) {
            diddy_audio::devices::set_call_channels(None, false);
            configure(&session, choice)?;
        }
        if change != Change::Resume || choice.input.is_some() {
            session
                .setPreferredInput_error(port.map(|p| &**p))
                .map_err(error)?;
        }
        if choice.output == Output::Speaker && !choice.dual {
            session
                .overrideOutputAudioPort_error(Override::Speaker)
                .map_err(error)?;
        }
        if choice.dual {
            let mapping = channel_mapping(&session, choice)?;
            session
                .setPreferredOutputNumberOfChannels_error(mapping.output_total as NSInteger)
                .map_err(error)?;
            session
                .setPreferredInputNumberOfChannels_error(mapping.input_total as NSInteger)
                .map_err(error)?;
            diddy_audio::devices::set_call_channels(Some(mapping), true);
        }
    }
    choice.applied();
    Ok(())
}

pub fn choose(action: AudioChoice) -> Result<(), String> {
    let mut saved = CHOICE.lock().expect("audio choice");
    let mut next = saved.clone();
    // SAFETY: only read properties of ports in the session snapshot.
    let (ports, built_in) = unsafe {
        let ports = inputs(&Session::sharedInstance());
        let built_in = ports
            .iter()
            .find(|p| is(p, AVAudioSessionPortBuiltInMic))
            .map(|p| p.UID().to_string());
        (ports, built_in)
    };
    let selected = match &action {
        AudioChoice::Input(uid) => uid.as_deref(),
        AudioChoice::Speaker => saved.input.as_deref(),
        _ => None,
    };
    let dual_ok = dual_available()
        && selected.is_some_and(|uid| {
            ports.iter().any(|port| {
                // SAFETY: a port's UID is immutable.
                unsafe { port.UID() }.to_string().as_str() == uid && dual_port(port)
            })
        });
    let change = if matches!(action, AudioChoice::Input(_)) {
        saved.changing_input()
    } else {
        Change::Output
    };
    match action {
        AudioChoice::Discover => return apply(&mut saved, Change::Resume),
        AudioChoice::Input(uid) => next.microphone(uid.clone(), uid == built_in, dual_ok),
        AudioChoice::Speaker => next.speaker(Output::Speaker, built_in, dual_ok),
        AudioChoice::Receiver => next.speaker(Output::Receiver, built_in, false),
        AudioChoice::Automatic => next.speaker(Output::Automatic, None, false),
        AudioChoice::External => return Ok(()),
    }
    if let Err(err) = apply(&mut next, change) {
        if let Err(restore) = apply(&mut saved, Change::Output) {
            tracing::warn!("could not restore audio route: {restore}");
        }
        return Err(err);
    }
    *saved = next;
    diddy_audio::devices::route_changed();
    Ok(())
}

pub fn rows() -> Vec<AudioRow> {
    let mut rows = Vec::new();
    let mut add = |label: String, choice, active, detail| {
        rows.push(AudioRow {
            label,
            choice,
            active,
            detail,
        })
    };
    let choice = CHOICE.lock().expect("audio choice").clone();
    // SAFETY: these are read-only snapshots and constants from AVFAudio.
    unsafe {
        let session = Session::sharedInstance();
        let route = session.currentRoute();
        if AVAudioSessionCategoryPlayback
            .is_some_and(|category| session.category().isEqualToString(category))
        {
            add(
                "Show call devices".into(),
                AudioChoice::Discover,
                false,
                Some(
                    "Checking microphones may temporarily switch Bluetooth audio to call quality."
                        .into(),
                ),
            );
            return rows;
        }
        let route_inputs = route.inputs();
        let route_outputs = route.outputs();
        let mic_present = route_inputs.firstObject().is_some();
        let active_input = route_inputs.firstObject().map(|p| p.UID().to_string());
        let selected_present = choice.input.clone().filter(|uid| {
            route_inputs
                .iter()
                .any(|port| port.UID().to_string() == uid.as_str())
        });
        let selected = if choice.dual {
            selected_present.clone().or_else(|| active_input.clone())
        } else {
            active_input
        };
        let available = inputs(&session);
        let dual_mic = available
            .iter()
            .find(|p| choice.input.as_deref() == Some(p.UID().to_string().as_str()) && dual_port(p))
            .map(|p| p.portName().to_string());
        let selected_mic = available
            .iter()
            .find(|p| selected.as_deref() == Some(p.UID().to_string().as_str()))
            .map(|p| p.portName().to_string());
        add(
            "Automatic".into(),
            AudioChoice::Input(None),
            false,
            (!mic_present).then(|| "No active microphone.".into()),
        );
        for port in &available {
            let uid = port.UID().to_string();
            let paired = is(port, AVAudioSessionPortBluetoothHFP);
            let active = selected.as_deref() == Some(uid.as_str());
            let detail = if choice.dual && active {
                Some("Plays the call through the loudspeaker.".into())
            } else if paired {
                if dual_available() && choice.output == Output::Speaker {
                    Some("Plays the call through the loudspeaker.".into())
                } else {
                    Some(format!("Also plays the call through {}.", port.portName()))
                }
            } else if dual_port(port) {
                Some(if dual_available() {
                    "This microphone can also pair with the loudspeaker.".into()
                } else {
                    "Pairing this microphone with the loudspeaker needs iOS 26.2.".into()
                })
            } else {
                None
            };
            add(
                port.portName().to_string(),
                AudioChoice::Input(Some(uid)),
                active,
                detail,
            );
        }
        let receiver = route_outputs
            .iter()
            .any(|p| is(&p, AVAudioSessionPortBuiltInReceiver));
        let speaker = route_outputs
            .iter()
            .any(|p| is(&p, AVAudioSessionPortBuiltInSpeaker));
        let external_port = route_outputs.iter().find(|p| {
            !is(p, AVAudioSessionPortBuiltInReceiver) && !is(p, AVAudioSessionPortBuiltInSpeaker)
        });
        add(
            "Automatic".into(),
            AudioChoice::Automatic,
            false,
            route_outputs.is_empty().then(|| "No active output.".into()),
        );
        if MainThreadMarker::new().is_some_and(|main| {
            UIDevice::currentDevice(main).userInterfaceIdiom() == UIUserInterfaceIdiom::Phone
        }) {
            add(
                "Earpiece".into(),
                AudioChoice::Receiver,
                receiver,
                Some(
                    "Uses the built-in microphone. Connected accessories may take priority.".into(),
                ),
            );
        }
        let speaker_detail = if choice.dual
            && choice.output == Output::Speaker
            && selected_present.is_some()
        {
            format!(
                "Uses the {} microphone. Call quality, other apps’ sound stops.",
                selected_mic.as_deref().unwrap_or("headset")
            )
        } else if dual_available() {
            if let Some(name) = dual_mic.as_deref() {
                format!("Uses the {name} microphone. Call quality, other apps’ sound stops.")
            } else {
                "Uses the built-in microphone. Choose a headset microphone to keep it paired with the loudspeaker.".into()
            }
        } else {
            "Uses the built-in microphone. This iOS version can’t pair a headset microphone with the loudspeaker.".into()
        };
        add(
            "Loudspeaker".into(),
            AudioChoice::Speaker,
            speaker,
            Some(speaker_detail),
        );
        let external = external_port.is_some() && !receiver && !speaker;
        let name = external_port.filter(|_| external).map_or_else(
            || "Headphones or Bluetooth".into(),
            |p| p.portName().to_string(),
        );
        add(
            name,
            AudioChoice::External,
            external,
            Some("For stereo Bluetooth, choose your headphones in iOS, then select the built-in microphone.".into()),
        );
    }
    rows
}

/// AVRoutePickerView is a public UIKit control. Let iOS list and select
/// outputs without guessing an output UID from a microphone's name.
pub fn picker(window: &mut Window, cx: &mut App) -> Option<NativeView> {
    MainThreadMarker::new()?;
    let class = AnyClass::get(c"AVRoutePickerView")?;
    // SAFETY: this UIView subclass is created on main, unattached. GPUI retains it.
    unsafe {
        let view: Retained<UIView> = msg_send![class, new];
        NativeView::new(NonNull::from(&*view).cast(), window, cx).ok()
    }
}

/// Opening RemoteIO can itself post a route notification. Coalesce those
/// without missing a rate change on the same pair of ports.
pub fn changed(reset: bool) {
    static LAST: Mutex<Option<Format>> = Mutex::new(None);
    static LAST_MAP: Mutex<Option<CallChannels>> = Mutex::new(None);
    // Hold CHOICE through publishing, so a delayed notification cannot
    // overwrite a newer mapping published by an activation.
    let mut choice = CHOICE.lock().expect("audio choice");
    if reset {
        choice.suspended();
    }
    let (format, mapping, required) = {
        // SAFETY: the session and route are read-only here.
        unsafe {
            let session = Session::sharedInstance();
            let route = session.currentRoute();
            let inputs = route.inputs();
            let outputs = route.outputs();
            let input = inputs.firstObject().map(|p| p.UID().to_string());
            let output = outputs.firstObject();
            if output.is_some() {
                let active_input = inputs
                    .iter()
                    .find(|port| {
                        choice
                            .input
                            .as_deref()
                            .is_some_and(|uid| port.UID().to_string() == uid)
                    })
                    .or_else(|| inputs.firstObject())
                    .map(|p| p.UID().to_string());
                let actual = if outputs
                    .iter()
                    .any(|p| is(&p, AVAudioSessionPortBuiltInSpeaker))
                {
                    Output::Speaker
                } else if outputs
                    .iter()
                    .any(|p| is(&p, AVAudioSessionPortBuiltInReceiver))
                {
                    Output::Receiver
                } else {
                    Output::Headphones
                };
                choice.observed(active_input.as_deref(), actual);
            }
            let mapping = if choice.restore || !choice.dual {
                None
            } else {
                channel_mapping(&session, &choice).ok()
            };
            let required = choice.needs_dual_mapping();
            let format = Format {
                input,
                output: output.map(|p| p.UID().to_string()),
                rate: session.sampleRate(),
                inputs: session.inputNumberOfChannels(),
                outputs: session.outputNumberOfChannels(),
            };
            (format, mapping, required)
        }
    };
    let mapping_changed = {
        let mut previous = LAST_MAP.lock().expect("last channel mapping");
        let changed = *previous != mapping;
        *previous = mapping;
        changed
    };
    diddy_audio::devices::set_call_channels(mapping, required);
    drop(choice);
    let mut last = LAST.lock().expect("last audio format");
    if format.requires_reopen(&mut last, reset)
        || mapping_changed
        || (required && mapping.is_none())
    {
        diddy_audio::devices::route_changed();
    }
}
