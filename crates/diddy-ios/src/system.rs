//! What Diddy asks of iOS itself.
#![allow(unsafe_code)]

use objc2::rc::{Allocated, Retained};
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, msg_send};
use objc2_avf_audio::{
    AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryPlayAndRecord,
    AVAudioSessionModeDefault,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSBundle, NSString};
use objc2_ui_kit::{UIApplication, UIButton, UIControlEvents, UIView, UIWindow, UIWindowScene};

// The bindings leave its view for the dialog out.
#[link(name = "ReplayKit", kind = "framework")]
unsafe extern "C" {}

/// Lets Diddy record and play at once, on the loudspeaker unless something is connected, and
/// beside the music of other apps. iOS asks for the microphone when it is first used.
pub fn prepare_sound() -> Result<(), String> {
    // SAFETY: constants of AVFAudio and calls that are allowed on every thread.
    unsafe {
        let (Some(category), Some(mode)) = (
            AVAudioSessionCategoryPlayAndRecord,
            AVAudioSessionModeDefault,
        ) else {
            return Err("this system has no audio session".into());
        };
        AVAudioSession::sharedInstance()
            .setCategory_mode_options_error(
                category,
                mode,
                AVAudioSessionCategoryOptions::DefaultToSpeaker
                    | AVAudioSessionCategoryOptions::AllowBluetoothHFP
                    | AVAudioSessionCategoryOptions::MixWithOthers,
            )
            .map_err(|err| err.localizedDescription().to_string())
    }
}

/// Opens the system's dialog for recording the screen with Diddy's extension chosen. Only its own
/// button can open it, so that is put into the window, out of sight, and pressed.
pub fn ask_for_screen() {
    let Some(main) = MainThreadMarker::new() else {
        tracing::error!("the screen can only be asked for on the main thread");
        return;
    };
    let Some(window) = key_window(main) else {
        return;
    };
    let frame = CGRect::new(CGPoint::new(0., 0.), CGSize::new(44., 44.));
    let Some(class) = AnyClass::get(c"RPSystemBroadcastPickerView") else {
        tracing::error!("this system cannot record the screen");
        return;
    };
    // SAFETY: a `UIView` made on the main thread, whose two properties have these types.
    let picker: Retained<UIView> = unsafe {
        let picker: Allocated<UIView> = msg_send![class, alloc];
        let picker: Retained<UIView> = msg_send![picker, initWithFrame: frame];
        let () = msg_send![&*picker, setPreferredExtension: extension_id().as_deref()];
        let () = msg_send![&*picker, setShowsMicrophoneButton: false];
        picker
    };
    picker.setAlpha(0.01);
    window.addSubview(&picker);
    let button = picker
        .subviews()
        .into_iter()
        .find_map(|view| view.downcast::<UIButton>().ok());
    match button {
        Some(button) => button.sendActionsForControlEvents(UIControlEvents::TouchUpInside),
        None => tracing::error!("the system's dialog for recording the screen has no button"),
    }
}

fn key_window(main: MainThreadMarker) -> Option<Retained<UIWindow>> {
    UIApplication::sharedApplication(main)
        .connectedScenes()
        .into_iter()
        .filter_map(|scene| scene.downcast::<UIWindowScene>().ok())
        .find_map(|scene| scene.keyWindow())
}

/// The ID the extension was installed with: whoever signs the app may have changed it.
fn extension_id() -> Option<Retained<NSString>> {
    let plugins = NSBundle::mainBundle().builtInPlugInsPath()?;
    let path = format!("{plugins}/DiddyBroadcast.appex");
    NSBundle::bundleWithPath(&NSString::from_str(&path))?.bundleIdentifier()
}
