//! What Diddy does while it is not in front: plays silence so that iOS lets it run
//! ([`crate::keep_alive`] says when), and without that uses the time iOS gives it.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::time::Duration;

use block2::RcBlock;
use diddy_ui::phone_alerts;
use gpui::{App, AppLifecyclePhase, AsyncApp};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{AnyThread, MainThreadMarker, msg_send};
use objc2_avf_audio::{
    AVAudioPlayer, AVAudioSession, AVAudioSessionInterruptionNotification,
    AVAudioSessionInterruptionTypeKey, AVAudioSessionMediaServicesWereResetNotification,
    AVAudioSessionRouteChangeNotification, AVAudioSessionSetActiveOptions,
};
use objc2_foundation::{
    NSArray, NSBundle, NSData, NSDate, NSNotification, NSNotificationCenter, NSNumber,
    NSOperationQueue, NSString,
};
use objc2_ui_kit::{UIApplication, UIBackgroundTaskIdentifier, UIBackgroundTaskInvalid};

use crate::audio;
use crate::keep_alive::{Event, KeepAlive, Order};
use crate::sound::Sound;

// Only used through the runtime: the bindings have no crate for it here.
#[link(name = "BackgroundTasks", kind = "framework")]
unsafe extern "C" {}

/// How long a look for new messages may take; iOS allows about 30 seconds.
const LOOK: Duration = Duration::from_secs(22);
/// The earliest next look. iOS decides itself, by how often the app is used.
const NEXT_LOOK_SECONDS: f64 = 15. * 60.;

#[derive(Default)]
struct Background {
    keep_alive: KeepAlive,
    silence: Option<Retained<AVAudioPlayer>>,
}

thread_local! {
    static BACKGROUND: RefCell<Background> = RefCell::default();
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
    /// The time iOS gives after the app left the screen.
    static GRACE: Cell<Option<UIBackgroundTaskIdentifier>> = const { Cell::new(None) };
}

/// Before UIKit runs: iOS only takes the task until then.
pub fn before_launch() {
    let Some(name) = look_name() else {
        return;
    };
    let launch = RcBlock::new(|task: NonNull<AnyObject>| {
        // SAFETY: a `BGTask`, which iOS hands over on the main queue as asked below.
        look(unsafe { task.as_ref() });
    });
    // SAFETY: the class has these methods since iOS 13.
    unsafe {
        let Some(scheduler) = scheduler() else {
            return;
        };
        let main: *mut AnyObject = std::ptr::from_ref(dispatch2::DispatchQueue::main())
            .cast_mut()
            .cast();
        let taken: bool = msg_send![
            &*scheduler,
            registerForTaskWithIdentifier: &*name,
            usingQueue: main,
            launchHandler: &*launch,
        ];
        if !taken {
            tracing::warn!("iOS does not take the look for new messages");
        }
    }
}

pub fn init(cx: &mut App) {
    APP.set(Some(cx.to_async()));
    follow_sound();
    phone_alerts::follow_background(cx, |needs, _| needed(needs));
    cx.on_app_lifecycle(|phase, cx| match phase {
        AppLifecyclePhase::Background => {
            begin_grace();
            needed(phone_alerts::background(cx));
            feed(Event::Background(true));
            schedule_look();
        }
        AppLifecyclePhase::Foreground => {
            feed(Event::Background(false));
            end_grace();
        }
        _ => {}
    })
    .detach();
}

fn needed(needs: phone_alerts::Background) {
    if let Some(sound) = Sound::for_alerts(needs.sound_in_use)
        && let Err(err) = audio::prepare(sound)
    {
        tracing::warn!("cannot restore playback: {err}");
    }
    feed(Event::InUse(needs.sound_in_use));
    feed(Event::Wanted(needs.connected));
}

fn feed(event: Event) {
    let mut event = Some(event);
    while let Some(next) = event.take() {
        let order = BACKGROUND.with_borrow_mut(|background| {
            let playing = background
                .silence
                .as_ref()
                // SAFETY: a player that was made here.
                .is_some_and(|silence| unsafe { silence.isPlaying() });
            background.keep_alive.on(next, playing)
        });
        match order {
            Some(Order::Play) => {
                let played = play();
                if let Err(err) = &played {
                    tracing::warn!("cannot stay connected now: {err}");
                } else {
                    tracing::info!("staying connected in the background");
                }
                event = Some(Event::Started(played.is_ok()));
            }
            Some(Order::Stop { release }) => stop(release),
            Some(Order::Wait { seconds, timer }) => wait(seconds, timer),
            None => {}
        }
    }
}

/// Starts the silence, beside whatever else is heard. As playback only: with the microphone in the
/// category, headphones would play the music of other apps like a phone call.
fn play() -> Result<(), String> {
    let told = |err: Retained<objc2_foundation::NSError>| err.localizedDescription().to_string();
    audio::prepare(Sound::Playback)?;
    // SAFETY: audio session and player calls allowed on the main thread.
    unsafe {
        AVAudioSession::sharedInstance()
            .setActive_error(true)
            .map_err(told)?;
        // A player iOS has stopped may not fit the sound any more, so always a new one.
        let sound = NSData::with_bytes(&silence());
        let player =
            AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &sound).map_err(told)?;
        player.setNumberOfLoops(-1);
        if !player.play() {
            return Err("iOS does not start the sound".into());
        }
        BACKGROUND.with_borrow_mut(|background| background.silence = Some(player));
    }
    Ok(())
}

fn stop(release: bool) {
    let player = BACKGROUND.with_borrow_mut(|background| background.silence.take());
    if let Some(player) = player {
        // SAFETY: a player that was made here.
        unsafe { player.stop() };
    }
    // Taking the sound away would stop what the app itself plays as well.
    if release && !diddy_audio::in_use(diddy_audio::Device::Speakers) {
        // SAFETY: allowed on the main thread.
        let released = unsafe {
            AVAudioSession::sharedInstance().setActive_withOptions_error(
                false,
                AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation,
            )
        };
        if let Err(err) = released {
            tracing::warn!("the sound was not let go: {}", err.localizedDescription());
        }
    }
    tracing::info!("no longer staying connected in the background");
}

/// A second of nothing, as a WAV file.
fn silence() -> Vec<u8> {
    const RATE: u32 = 8000;
    let mut file = Vec::with_capacity(44 + RATE as usize * 2);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + RATE * 2).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    file.extend_from_slice(&RATE.to_le_bytes());
    file.extend_from_slice(&(RATE * 2).to_le_bytes());
    file.extend_from_slice(b"\x02\0\x10\0data");
    file.extend_from_slice(&(RATE * 2).to_le_bytes());
    file.resize(44 + RATE as usize * 2, 0);
    file
}

fn wait(seconds: u32, timer: u32) {
    let Some(app) = APP.with_borrow(Clone::clone) else {
        return;
    };
    let executor = app.background_executor().clone();
    app.spawn(async move |_| {
        executor.timer(Duration::from_secs(seconds.into())).await;
        feed(Event::Timer(timer));
    })
    .detach();
}

fn sound_changed(reset: bool) {
    // Defer until UIKit has returned from a possible change made by the sheet.
    if let Some(app) = APP.with_borrow(Clone::clone) {
        app.spawn(async move |cx| {
            audio::changed(reset);
            cx.update(App::refresh_windows);
        })
        .detach();
    }
}

/// Hears of everything that may have stopped the silence: a phone call, headphones, a restart of
/// the system's sound.
fn follow_sound() {
    let interrupted = RcBlock::new(|notice: NonNull<NSNotification>| {
        // SAFETY: the center hands over an object that lives as long as this call.
        let info = unsafe { notice.as_ref() }.userInfo();
        let kind = info.and_then(|info| {
            // SAFETY: a constant of AVFAudio.
            let key = unsafe { AVAudioSessionInterruptionTypeKey }?;
            info.objectForKey(key)?.downcast::<NSNumber>().ok()
        });
        // 1 when it begins, 0 when it ends.
        let begins = kind.is_some_and(|kind| kind.as_usize() == 1);
        if !begins {
            sound_changed(true);
        }
        feed(if begins {
            Event::Interrupted
        } else {
            Event::Changed
        });
    });
    let changed = RcBlock::new(|_: NonNull<NSNotification>| {
        sound_changed(false);
        feed(Event::Changed);
    });
    let reset = RcBlock::new(|_: NonNull<NSNotification>| {
        sound_changed(true);
        feed(Event::Changed);
    });
    // SAFETY: constants of AVFAudio, and blocks that run on the main queue, where they were made.
    // The observers stay as long as the app.
    unsafe {
        let center = NSNotificationCenter::defaultCenter();
        let main = NSOperationQueue::mainQueue();
        for (name, block) in [
            (AVAudioSessionInterruptionNotification, &interrupted),
            (AVAudioSessionRouteChangeNotification, &changed),
            (AVAudioSessionMediaServicesWereResetNotification, &reset),
        ] {
            center.addObserverForName_object_queue_usingBlock(name, None, Some(&main), block);
        }
    }
}

/// Asks iOS for the time it gives to finish something, about half a minute.
fn begin_grace() {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    end_grace();
    let over = RcBlock::new(end_grace);
    let task = UIApplication::sharedApplication(main)
        .beginBackgroundTaskWithName_expirationHandler(
            Some(&NSString::from_str("sync")),
            Some(&over),
        );
    // SAFETY: a constant of UIKit.
    if task != unsafe { UIBackgroundTaskInvalid } {
        GRACE.set(Some(task));
    }
}

fn end_grace() {
    if let (Some(task), Some(main)) = (GRACE.take(), MainThreadMarker::new()) {
        UIApplication::sharedApplication(main).endBackgroundTask(task);
    }
}

fn scheduler() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"BGTaskScheduler")?;
    // SAFETY: the shared object of that class.
    unsafe { msg_send![class, sharedScheduler] }
}

/// The name of the task in the Info.plist: whoever signs the app may have changed it.
fn look_name() -> Option<Retained<NSString>> {
    let names = NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str("BGTaskSchedulerPermittedIdentifiers"))?;
    let names = names.downcast::<NSArray>().ok()?;
    names.firstObject()?.downcast::<NSString>().ok()
}

/// Asks iOS to let the app look for new messages later. It does so when it likes, and costs no
/// battery worth mentioning.
fn schedule_look() {
    let (Some(name), Some(scheduler)) = (look_name(), scheduler()) else {
        return;
    };
    let Some(class) = AnyClass::get(c"BGAppRefreshTaskRequest") else {
        return;
    };
    // SAFETY: the class and the methods are there since iOS 13.
    unsafe {
        let request: objc2::rc::Allocated<AnyObject> = msg_send![class, alloc];
        let request: Retained<AnyObject> = msg_send![request, initWithIdentifier: &*name];
        let earliest = NSDate::dateWithTimeIntervalSinceNow(NEXT_LOOK_SECONDS);
        let () = msg_send![&*request, setEarliestBeginDate: &*earliest];
        let mut error: *mut objc2_foundation::NSError = std::ptr::null_mut();
        let taken: bool = msg_send![&*scheduler, submitTaskRequest: &*request, error: &mut error];
        if !taken {
            let error = error
                .as_ref()
                .map(|error| error.localizedDescription().to_string());
            tracing::info!(
                "no look for new messages later: {}",
                error.unwrap_or_default()
            );
        }
    }
}

/// iOS lets the app look for new messages: the sync goes on by itself as soon as the app runs, so
/// this only gives it the time.
fn look(task: &AnyObject) {
    schedule_look();
    // SAFETY: the task is ended once, on the main thread.
    let task: Retained<AnyObject> = unsafe { msg_send![task, self] };
    let finish = move |task: &AnyObject, found: bool| {
        let () = unsafe { msg_send![task, setTaskCompletedWithSuccess: Bool::new(found)] };
    };
    let Some(app) = APP.with_borrow(Clone::clone) else {
        // iOS started the app for this, without a screen: nothing of it runs yet.
        finish(&task, false);
        return;
    };
    tracing::info!("looking for new messages");
    app.update(phone_alerts::look);
    let ended = std::rc::Rc::new(Cell::new(false));
    let expired = {
        let (task, ended) = (task.clone(), ended.clone());
        RcBlock::new(move || {
            if !ended.replace(true) {
                finish(&task, false);
            }
        })
    };
    // SAFETY: iOS calls it on the queue of the task, the main one.
    let () = unsafe { msg_send![&*task, setExpirationHandler: &*expired] };
    let executor = app.background_executor().clone();
    app.spawn(async move |_| {
        executor.timer(LOOK).await;
        if !ended.replace(true) {
            finish(&task, true);
        }
    })
    .detach();
}
