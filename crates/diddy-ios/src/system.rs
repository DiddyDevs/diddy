//! What Diddy asks of iOS itself.
#![allow(unsafe_code)]

use std::cell::Cell;

use block2::RcBlock;
use diddy_ui::native::{FieldKind, Haptic, IconAnswer, Native, Notice};
use diddy_ui::phone_alerts::Access;
use gpui_platform_ios::ios::{self, TextFieldKind};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSBundle, NSDateFormatter, NSError, NSLocale, NSObjectProtocol, NSRunLoop, NSString,
};
use objc2_ui_kit::{
    UIAccessibilityIsReduceMotionEnabled, UIApplication, UIButton, UIColor, UIControlEvents,
    UIView, UIWindow, UIWindowScene,
};

// The bindings leave its view for the dialog out.
#[link(name = "ReplayKit", kind = "framework")]
unsafe extern "C" {}

/// What iOS does for Diddy instead of Diddy itself.
pub fn native() -> Native {
    Native {
        haptic: |kind| {
            ios::haptic(match kind {
                Haptic::Selection => ios::Haptic::Selection,
                Haptic::Lift => ios::Haptic::Lift,
                Haptic::Success => ios::Haptic::Success,
                Haptic::Failure => ios::Haptic::Failure,
            })
        },
        keep_screen_on,
        field: |kind, secret| ios::set_text_field(field(kind), secret),
        edit_menu: |menu| ios::show_edit_menu(menu.at, menu.field),
        hour24,
        reduce_motion: || UIAccessibilityIsReduceMotionEnabled(),
        form: crate::form_fields::drawn,
        notify,
        play_alert,
        badge: |count| ios::set_badge(usize::try_from(count).unwrap_or(usize::MAX)),
        notification_access: |ask| Box::pin(notification_access(ask)),
        open_notification_settings: ios::open_notification_settings,
        set_app_icon,
        tab_bar: crate::tab_bar::show,
        glass: crate::glass::show,
        finish_audio_selection: || {
            if let Err(err) = crate::audio::prepare(crate::sound::Sound::Playback) {
                tracing::warn!("cannot restore playback: {err}");
            }
        },
        audio_rows: crate::audio::rows,
        choose_audio: crate::audio::choose,
        route_picker: crate::audio::picker,
    }
}

pub fn color(color: gpui::Hsla) -> Retained<UIColor> {
    let gpui::Rgba { r, g, b, a } = color.to_rgb();
    UIColor::colorWithRed_green_blue_alpha(r.into(), g.into(), b.into(), a.into())
}

/// System sounds follow Silent Mode independently of the session used by calls and media.
/// Never fall back to that session, even if the notification file isn't ready yet.
fn play_alert(path: &std::path::Path) {
    use objc2_audio_toolbox::{
        AudioServicesCreateSystemSoundID, AudioServicesDisposeSystemSoundID,
        AudioServicesPlaySystemSoundWithCompletion,
    };
    use objc2_core_foundation::CFURL;

    let Some(url) = CFURL::from_file_path(path) else {
        return;
    };
    let mut id = 0;
    // SAFETY: the URL and the output slot live through the call.
    let status = unsafe { AudioServicesCreateSystemSoundID(&url, (&mut id).into()) };
    if status != 0 {
        tracing::warn!(status, "cannot load notification sound");
        return;
    }
    let done = RcBlock::new(move || {
        // SAFETY: the service calls this once when the playback attempt ends.
        unsafe { AudioServicesDisposeSystemSoundID(id) };
    });
    // SAFETY: the service copies the block, which owns the ID until completion.
    unsafe { AudioServicesPlaySystemSoundWithCompletion(id, Some(&done)) };
}

fn notify(notice: &Notice) {
    let style = ios::NotificationStyle {
        thread: Some(&notice.thread),
        sound: notice.sound.as_deref(),
        in_front: notice.in_front,
    };
    ios::show_notification(&notice.notification, style);
}

async fn notification_access(ask: bool) -> Access {
    match ios::notification_access(ask).await {
        ios::NotificationAccess::NotAsked => Access::NotAsked,
        ios::NotificationAccess::Allowed => Access::Allowed,
        ios::NotificationAccess::Denied => Access::Denied,
    }
}

/// Where iOS looks for the sounds of notifications, beside the app itself.
pub fn sound_folder() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(std::path::PathBuf::from(home).join("Library/Sounds"))
}

/// Until iOS 26.0 the call behind the public one changes the icon without a message about it, and
/// as nobody reviews this app, it may take that. Later systems show the message themselves, and
/// answer once the user has closed it.
fn set_app_icon(name: Option<&'static str>, answer: IconAnswer) {
    let Some(main) = MainThreadMarker::new() else {
        return answer(Err("not on the main thread".into()));
    };
    let app = UIApplication::sharedApplication(main);
    if !app.supportsAlternateIcons() {
        return answer(Err("this device has no alternate icons".into()));
    }
    let answer = Cell::new(Some(answer));
    let done = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: UIKit hands over an error or null.
        let error = unsafe { error.as_ref() }.map(|error| error.localizedDescription());
        let result = error.map_or(Ok(()), |error| Err(error.to_string()));
        // Not from within UIKit's call, which may still hold what the answer touches.
        if let Some(answer) = answer.take() {
            later(move || answer(result));
        }
    });
    let name = name.map(NSString::from_str);
    if app.respondsToSelector(sel!(_setAlternateIconName:completionHandler:)) {
        // SAFETY: the same parameters as the public method.
        unsafe {
            let () =
                msg_send![&*app, _setAlternateIconName: name.as_deref(), completionHandler: &*done];
        }
    } else {
        app.setAlternateIconName_completionHandler(name.as_deref(), Some(&done));
    }
}

/// Runs `call` on the main thread once what runs there now is done.
fn later(call: impl FnOnce() + 'static) {
    let call = Cell::new(Some(call));
    let block = RcBlock::new(move || {
        if let Some(call) = call.take() {
            call();
        }
    });
    // SAFETY: the queue runs the block on the main thread, where it was made: UIKit calls back
    // there as well.
    unsafe { NSRunLoop::mainRunLoop().performBlock(&block) };
}

pub fn field(kind: FieldKind) -> TextFieldKind {
    match kind {
        FieldKind::Prose | FieldKind::Name => TextFieldKind::Text,
        FieldKind::Search => TextFieldKind::Search,
        FieldKind::Username => TextFieldKind::Username,
        FieldKind::Password => TextFieldKind::Password,
        FieldKind::NewPassword => TextFieldKind::NewPassword,
        FieldKind::Email => TextFieldKind::Email,
        FieldKind::Address => TextFieldKind::Url,
        FieldKind::Code => TextFieldKind::OneTimeCode,
        FieldKind::Exact => TextFieldKind::Exact,
    }
}

/// iOS dims and locks a screen nobody touches.
fn keep_screen_on(on: bool) {
    let Some(main) = MainThreadMarker::new() else {
        tracing::warn!("the screen can only be kept on from the main thread");
        return;
    };
    UIApplication::sharedApplication(main).setIdleTimerDisabled(on);
}

/// Whether the user's region or their setting writes 16:00: then the pattern for the hours has no
/// place for AM and PM.
fn hour24() -> bool {
    let locale = NSLocale::currentLocale();
    let pattern = NSDateFormatter::dateFormatFromTemplate_options_locale(
        &NSString::from_str("j"),
        0,
        Some(&locale),
    );
    pattern.is_some_and(|pattern| !pattern.to_string().contains('a'))
}

/// Opens the system's dialog for recording the screen with Diddy's extension chosen. Only its own
/// button can open it, so that is put into the window, out of sight, and pressed.
///
/// `false` if Diddy was installed without the extension: some tools that sign apps leave extensions
/// out. The dialog would open all the same and offer other apps, none of which records for Diddy.
pub fn ask_for_screen() -> bool {
    let Some(extension) = extension_id() else {
        tracing::error!("the extension that records the screen was not installed");
        return false;
    };
    let Some(main) = MainThreadMarker::new() else {
        tracing::error!("the screen can only be asked for on the main thread");
        return false;
    };
    let Some(window) = key_window(main) else {
        return false;
    };
    let frame = CGRect::new(CGPoint::new(0., 0.), CGSize::new(44., 44.));
    let Some(class) = AnyClass::get(c"RPSystemBroadcastPickerView") else {
        tracing::error!("this system cannot record the screen");
        return false;
    };
    // SAFETY: a `UIView` made on the main thread, whose two properties have these types.
    let picker: Retained<UIView> = unsafe {
        let picker: Allocated<UIView> = msg_send![class, alloc];
        let picker: Retained<UIView> = msg_send![picker, initWithFrame: frame];
        let () = msg_send![&*picker, setPreferredExtension: &*extension];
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
        Some(button) => {
            button.sendActionsForControlEvents(UIControlEvents::TouchUpInside);
            true
        }
        None => {
            tracing::error!("the system's dialog for recording the screen has no button");
            false
        }
    }
}

pub fn key_window(main: MainThreadMarker) -> Option<Retained<UIWindow>> {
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

/// Follow the scene rather than gravity so rotation lock also applies to video.
pub fn read_orientation() {
    use diddy_core::Held;
    use objc2_ui_kit::UIInterfaceOrientation as Orientation;

    let Some(scene) = MainThreadMarker::new()
        .and_then(key_window)
        .and_then(|window| window.windowScene())
    else {
        return;
    };
    #[allow(deprecated)] // effectiveGeometry requires iOS 26.
    let held = match scene.interfaceOrientation() {
        Orientation::Portrait => Held::Portrait,
        Orientation::PortraitUpsideDown => Held::UpsideDown,
        Orientation::LandscapeLeft => Held::LandscapeLeft,
        Orientation::LandscapeRight => Held::LandscapeRight,
        _ => return,
    };
    diddy_core::set_held(held);
}

pub fn follow_orientation() {
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
    use objc2_ui_kit::{UIDevice, UIDeviceOrientationDidChangeNotification};

    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    UIDevice::currentDevice(main).beginGeneratingDeviceOrientationNotifications();
    // UIKit updates the scene after announcing the device turn.
    let changed = RcBlock::new(|_: std::ptr::NonNull<NSNotification>| later(read_orientation));
    // SAFETY: UIKit supplies the notification. The center retains the block for
    // the life of the app and runs it on the main queue.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            UIDeviceOrientationDidChangeNotification,
            None,
            Some(&NSOperationQueue::mainQueue()),
            &changed,
        );
    }
    // GPUI opens the window asynchronously.
    later(read_orientation);
}
