//! CPAL sees a single RemoteIO device. Select its ports on the shared
//! session, before CPAL asks for the hardware format.
#![allow(unsafe_code)]

use std::ptr::NonNull;
use std::sync::{LazyLock, Mutex};

use diddy_ui::native::{AudioChoice, AudioRow};
use gpui::{App, NativeView, Window};
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, msg_send};
use objc2_avf_audio::{
    AVAudioSession as Session, AVAudioSessionCategoryOptions as Options,
    AVAudioSessionCategoryPlayAndRecord, AVAudioSessionCategoryPlayback, AVAudioSessionModeDefault,
    AVAudioSessionPortBluetoothHFP, AVAudioSessionPortBuiltInMic,
    AVAudioSessionPortBuiltInReceiver, AVAudioSessionPortBuiltInSpeaker,
    AVAudioSessionPortDescription as Port, AVAudioSessionPortOverride as Override,
};
use objc2_foundation::{NSError, NSString};
use objc2_ui_kit::{UIDevice, UIUserInterfaceIdiom, UIView};

use crate::routing::{Change, Choice, Format, Output};
use crate::sound::Sound;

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

fn configure(session: &Session, choice: &Choice) -> Result<(), String> {
    let mut options = Options::MixWithOthers | Options::AllowBluetoothHFP;
    if choice.a2dp() {
        options |= Options::AllowBluetoothA2DP | Options::DefaultToSpeaker;
    }
    // SAFETY: the constants are from AVFAudio and the session is shared.
    unsafe {
        let (Some(category), Some(mode)) = (
            AVAudioSessionCategoryPlayAndRecord,
            AVAudioSessionModeDefault,
        ) else {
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

fn feedback(session: &Session, sound: Sound) {
    // iOS controls haptics and system sounds together. A refusal must never block audio.
    let allow = sound.allows_haptics_during_recording();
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
    if sound != Sound::Playback {
        return apply(&mut choice, Change::Resume, Some(sound));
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
        feedback(&session, sound);
        choice.suspended();
    }
    Ok(())
}

pub fn activate() -> Result<(), String> {
    let mut choice = CHOICE.lock().expect("audio choice");
    // VoiceRecorder holds this guard before opening the input, including for a mic
    // check. The other caller of microphone_host is call capture.
    let recording = diddy_audio::in_use(diddy_audio::Device::Microphone);
    apply(&mut choice, Change::Resume, Some(Sound::capture(recording)))
}

fn apply(choice: &mut Choice, change: Change, capture: Option<Sound>) -> Result<(), String> {
    // SAFETY: AVAudioSession supports capture-thread use. Resolve the UID
    // again after activation because category changes can replace ports.
    unsafe {
        let session = Session::sharedInstance();
        configure(&session, choice)?;
        if let Some(sound) = capture {
            feedback(&session, sound);
        }
        session.setActive_error(true).map_err(error)?;
        if !choice.needs_preferences(change) {
            return Ok(());
        }
        if change == Change::Output {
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
        choice.disconnected(port.is_some());
        if change != Change::Resume || choice.input.is_some() {
            session
                .setPreferredInput_error(port.map(|p| &**p))
                .map_err(error)?;
        }
        if choice.output == Output::Speaker {
            session
                .overrideOutputAudioPort_error(Override::Speaker)
                .map_err(error)?;
        }
    }
    choice.applied();
    Ok(())
}

pub fn choose(action: AudioChoice) -> Result<(), String> {
    let mut saved = CHOICE.lock().expect("audio choice");
    let mut next = saved.clone();
    // SAFETY: only read properties of ports in the session snapshot.
    let built_in = unsafe {
        inputs(&Session::sharedInstance())
            .into_iter()
            .find(|p| is(p, AVAudioSessionPortBuiltInMic))
            .map(|p| p.UID().to_string())
    };
    let change = if matches!(action, AudioChoice::Input(_)) {
        saved.changing_input()
    } else {
        Change::Output
    };
    match action {
        AudioChoice::Discover => return apply(&mut saved, Change::Resume, None),
        AudioChoice::Input(uid) => next.microphone(uid.clone(), uid == built_in),
        AudioChoice::Speaker => next.speaker(Output::Speaker, built_in),
        AudioChoice::Receiver => next.speaker(Output::Receiver, built_in),
        AudioChoice::Automatic => next.speaker(Output::Automatic, None),
        AudioChoice::External => return Ok(()),
    }
    if let Err(err) = apply(&mut next, change, None) {
        if let Err(restore) = apply(&mut saved, Change::Output, None) {
            tracing::warn!("could not restore audio route: {restore}");
        }
        return Err(err);
    }
    *saved = next;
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
        let mic = route.inputs().firstObject();
        let output = route.outputs().firstObject();
        add(
            "Automatic".into(),
            AudioChoice::Input(None),
            false,
            mic.is_none().then(|| "No active microphone.".into()),
        );
        for port in inputs(&session) {
            let paired = is(&port, AVAudioSessionPortBluetoothHFP);
            add(
                port.portName().to_string(),
                AudioChoice::Input(Some(port.UID().to_string())),
                mic.as_ref().is_some_and(|p| p.UID() == port.UID()),
                paired.then(|| format!("Also plays the call through {}.", port.portName())),
            );
        }
        let receiver = output
            .as_ref()
            .is_some_and(|p| is(p, AVAudioSessionPortBuiltInReceiver));
        let speaker = output
            .as_ref()
            .is_some_and(|p| is(p, AVAudioSessionPortBuiltInSpeaker));
        add(
            "Automatic".into(),
            AudioChoice::Automatic,
            false,
            output.is_none().then(|| "No active output.".into()),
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
        add(
            "Loudspeaker".into(),
            AudioChoice::Speaker,
            speaker,
            Some(if objc2::available!(ios = 26.2) {
                "Uses the built-in microphone. This call can’t pair a headset microphone with the loudspeaker."
            } else {
                "Uses the built-in microphone. This iOS version can’t pair a headset microphone with the loudspeaker."
            }.into()),
        );
        let external = output.is_some() && !receiver && !speaker;
        let name = output.filter(|_| external).map_or_else(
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
    if reset {
        CHOICE.lock().expect("audio choice").suspended();
    }
    static LAST: Mutex<Option<Format>> = Mutex::new(None);
    // SAFETY: the session and route are read-only here.
    let format = unsafe {
        let session = Session::sharedInstance();
        let route = session.currentRoute();
        let input = route.inputs().firstObject().map(|p| p.UID().to_string());
        let output = route.outputs().firstObject();
        if let Some(port) = &output {
            let actual = if is(port, AVAudioSessionPortBuiltInSpeaker) {
                Output::Speaker
            } else if is(port, AVAudioSessionPortBuiltInReceiver) {
                Output::Receiver
            } else {
                Output::Headphones
            };
            CHOICE
                .lock()
                .expect("audio choice")
                .observed(input.as_deref(), actual);
        }
        Format {
            input,
            output: output.map(|p| p.UID().to_string()),
            rate: session.sampleRate(),
            inputs: session.inputNumberOfChannels(),
            outputs: session.outputNumberOfChannels(),
        }
    };
    let mut last = LAST.lock().expect("last audio format");
    if format.requires_reopen(&mut last, reset) {
        diddy_audio::devices::route_changed();
    }
}
