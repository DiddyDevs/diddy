//! Notifications on a phone, where the system wants to be asked, plays their sounds itself and
//! only lets an app run in the background for a reason. Does nothing on other systems.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use diddy_audio::{AppSound, CustomSounds, Device};
use diddy_core::SessionState;
use gpui::{App, Global, SystemNotification};
use web_time::{Duration, Instant};

use crate::alert_files::Batch;
use crate::audio::{self, Audio};
use crate::components;
use crate::native::{self, Notice};
pub use crate::phone_alerts_model::Access;
use crate::phone_alerts_model::{self as model, Moment, Prompt};
use crate::settings as prefs;
use crate::state::{AppState, on_unread};
use crate::views::onboarding::GuideAhead;

#[cfg(test)]
mod spec;

#[derive(Clone, Copy, Debug)]
enum AccessSource {
    Refresh(u64),
    Prompt,
}

#[derive(Default)]
struct Alerts {
    prompt: Prompt,
    generation: u64,
    badge: Option<u64>,
    sounds: RefCell<Sounds>,
}

impl Global for Alerts {}

impl Alerts {
    fn begin_refresh(&mut self) -> AccessSource {
        self.generation += 1;
        AccessSource::Refresh(self.generation)
    }

    fn update_access(&mut self, source: AccessSource, access: Access) -> bool {
        match source {
            AccessSource::Refresh(generation) if generation != self.generation => return false,
            AccessSource::Refresh(_) => {}
            AccessSource::Prompt => {
                // Even an unchanged answer supersedes reads started while asking.
                self.generation += 1;
                self.prompt.pending = false;
            }
        }
        if self.prompt.access == access {
            return false;
        }
        self.prompt.access = access;
        // iOS may have ignored the last badge request before permission was granted.
        self.badge = None;
        true
    }
}

pub(crate) fn init(cx: &mut App) {
    if native::native(cx).is_none() {
        return;
    }
    cx.set_global(Alerts::default());
    refresh_access(cx);
    let state = AppState::global(cx);
    on_unread(&state, cx, changed);
    cx.observe(&prefs::store(cx), |_, cx| changed(cx)).detach();
    changed(cx);
}

/// Something changed that the badge, the sounds, or the question may wait for.
fn changed(cx: &mut App) {
    let Some(native) = native::native(cx) else {
        return;
    };
    let unread = AppState::global(cx).read(cx).unread_total();
    let badge = model::badge(prefs::get(cx), unread);
    if cx.global::<Alerts>().badge != Some(badge) {
        cx.global_mut::<Alerts>().badge = Some(badge);
        (native.badge)(badge);
    }
    write_sounds(cx);
    let now = moment(cx);
    let enabled = prefs::get(cx).show_notifications;
    let prompt = &mut cx.global_mut::<Alerts>().prompt;
    if prompt.consider(prompt.access, enabled, now) {
        ask(cx);
    }
}

fn moment(cx: &App) -> Moment {
    let state = AppState::global(cx).read(cx);
    Moment {
        signed_in: matches!(state.session, SessionState::LoggedIn { .. }) && !state.session_expired,
        chats_listed: !state.rooms.is_empty(),
        in_front: state.window_focused(),
    }
}

/// Lets the system ask, once no dialog is open.
fn ask(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            // The chats are drawn first, and what greets a new account opens.
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let free = cx.update(|cx| {
                let dialog = crate::main_window(cx).and_then(|window| {
                    window
                        .update(cx, |_, window, _| components::focus::in_dialog(window))
                        .ok()
                });
                let now = moment(cx);
                let enabled = prefs::get(cx).show_notifications;
                let asks = cx.global_mut::<Alerts>().prompt.after_delay(enabled, now);
                let guide = cx.try_global::<GuideAhead>().is_none_or(|guide| guide.0);
                asks.then_some(dialog == Some(false) && !guide)
            });
            match free {
                Some(true) => break,
                Some(false) => {}
                // Signed out or left in the meantime: the next change asks again.
                None => return,
            }
        }
        let access =
            cx.update(|cx| native::native(cx).map(|native| (native.notification_access)(true)));
        if let Some(access) = access {
            let access = access.await;
            cx.update(|cx| set_access(AccessSource::Prompt, access, cx));
        }
    })
    .detach();
}

/// Reads again what the user allows: they may come back from the settings of the phone.
pub(crate) fn refresh_access(cx: &mut App) {
    let Some(native) = native::native(cx).filter(|_| cx.has_global::<Alerts>()) else {
        return;
    };
    let source = cx.global_mut::<Alerts>().begin_refresh();
    let access = (native.notification_access)(false);
    cx.spawn(async move |cx| {
        let access = access.await;
        cx.update(|cx| set_access(source, access, cx));
    })
    .detach();
}

fn set_access(source: AccessSource, access: Access, cx: &mut App) {
    let alerts = cx.global_mut::<Alerts>();
    let updated = alerts.update_access(source, access);
    // Activation can change eligibility even when permission is unchanged.
    let retry = matches!(source, AccessSource::Refresh(id) if id == alerts.generation);
    if updated {
        cx.refresh_windows();
    }
    if updated || retry {
        changed(cx);
    }
}

/// What the user allows, `None` where nobody asks.
pub(crate) fn access(cx: &App) -> Option<Access> {
    cx.try_global::<Alerts>().map(|alerts| alerts.prompt.access)
}

/// Whether the app itself plays the sounds of what arrives.
pub(crate) fn app_sounds(window_focused: bool, cx: &App) -> bool {
    model::app_sounds(native::native(cx).is_some(), window_focused)
}

type Files = HashMap<AppSound, String>;

#[derive(Default)]
struct Sounds {
    files: Batch<Files>,
    // Coalesce a burst while the files are being prepared.
    arrival: Option<(AppSound, Instant)>,
}

impl Sounds {
    /// Never queue message text behind a write. It may be private or obsolete by
    /// the time the file is ready. An unknown filename could play iOS's default.
    fn notice(
        &self,
        notification: SystemNotification,
        sound: Option<AppSound>,
        volume: u8,
        in_front: bool,
    ) -> Notice {
        Notice {
            thread: notification.tag.clone(),
            notification,
            sound: sound.and_then(|sound| self.files.ready(volume)?.get(&sound).cloned()),
            in_front,
        }
    }

    fn take_arrival(&mut self, settings: &diddy_core::settings::Settings) -> Option<String> {
        let (sound, received) = self.arrival.take()?;
        if received.elapsed() >= crate::toast_model::TOAST_DURATION || !enabled(sound, settings) {
            return None;
        }
        self.files
            .ready(settings.sound_volume)?
            .get(&sound)
            .cloned()
    }
}

fn enabled(sound: AppSound, settings: &diddy_core::settings::Settings) -> bool {
    settings.sound_volume > 0 && audio::config_for(settings).is_enabled(sound)
}

pub(crate) fn cancel_arrival(cx: &App) {
    if let Some(alerts) = cx.try_global::<Alerts>() {
        alerts.sounds.borrow_mut().arrival = None;
    }
}

/// The phone owns background sounds and handles foreground arrivals outside the media player.
pub(crate) fn play_arrival(sound: AppSound, window_focused: bool, cx: &App) {
    if !app_sounds(window_focused, cx) {
        return;
    }
    if native::native(cx).is_some() {
        if enabled(sound, prefs::get(cx)) {
            cx.global::<Alerts>().sounds.borrow_mut().arrival = Some((sound, Instant::now()));
            write_sounds(cx);
        }
    } else if let Some(audio) = cx.try_global::<Audio>() {
        audio.player.play(sound);
    }
}

/// Hands `notification` to the phone. Returns it where there is none.
pub(crate) fn post(
    notification: SystemNotification,
    sound: Option<AppSound>,
    in_front: bool,
    cx: &App,
) -> Option<SystemNotification> {
    let Some(native) = native::native(cx) else {
        return Some(notification);
    };
    let settings = prefs::get(cx);
    let sound = sound.filter(|sound| enabled(*sound, settings));
    let notice = cx.global::<Alerts>().sounds.borrow().notice(
        notification,
        sound,
        settings.sound_volume,
        in_front,
    );
    let missing = sound.is_some() && notice.sound.is_none();
    (native.notify)(&notice);
    if missing {
        // Retry for future notifications only. This one has already been sent.
        write_sounds(cx);
    }
    None
}

/// Where the system looks for the sounds of notifications. Set by the app.
pub struct SoundFolder(pub PathBuf);

impl Global for SoundFolder {}

/// Called even if the settings view closed while the file was being replaced.
pub(crate) fn sound_changed(sound: AppSound, cx: &App) {
    if model::SOUNDS.contains(&sound)
        && let Some(alerts) = cx.try_global::<Alerts>()
    {
        alerts.sounds.borrow_mut().files.invalidate();
        write_sounds(cx);
    }
}

fn play_pending_arrival(cx: &App) {
    let Some(native) = native::native(cx) else {
        return;
    };
    let arrival = cx
        .global::<Alerts>()
        .sounds
        .borrow_mut()
        .take_arrival(prefs::get(cx));
    if let Some(file) = arrival
        && let Some(folder) = cx.try_global::<SoundFolder>()
    {
        (native.play_alert)(&folder.0.join(file));
    }
}

fn write_sounds(cx: &App) {
    let volume = prefs::get(cx).sound_volume;
    let (Some(folder), Some(audio)) = (cx.try_global::<SoundFolder>(), cx.try_global::<Audio>())
    else {
        play_pending_arrival(cx);
        return;
    };
    let sounds = &cx.global::<Alerts>().sounds;
    if !sounds.borrow_mut().files.start(volume) {
        if sounds.borrow().files.ready(volume).is_some() {
            play_pending_arrival(cx);
        }
        return;
    }
    let (folder, own) = (folder.0.clone(), audio.custom_sounds.clone());
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                write_files(&folder, &own, volume).or_else(|_| write_files(&folder, &own, volume))
            })
            .await;
        if let Err(err) = &result {
            tracing::warn!("no sounds for the notifications: {err:#}");
        }
        cx.update(|cx| {
            let current = cx
                .global::<Alerts>()
                .sounds
                .borrow_mut()
                .files
                .finish(prefs::get(cx).sound_volume, result.ok());
            if current {
                play_pending_arrival(cx);
            } else {
                write_sounds(cx);
            }
        });
    })
    .detach();
}

fn write_files(folder: &Path, own: &CustomSounds, volume: u8) -> anyhow::Result<Files> {
    std::fs::create_dir_all(folder)?;
    let mut files = Files::new();
    for sound in model::SOUNDS {
        let wav = diddy_audio::notification_wav(sound, own, volume)?;
        let name = model::sound_file(sound, &wav);
        let path = folder.join(&name);
        if !path.is_file() {
            let temp = folder.join(".diddy-sound.tmp");
            std::fs::write(&temp, wav)?;
            std::fs::rename(temp, path)?;
        }
        files.insert(sound, name);
    }
    for entry in std::fs::read_dir(folder)?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("diddy-") && !files.values().any(|file| *file == name) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(files)
}

/// What the app needs of the system while it is in the background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Background {
    /// To stay connected.
    pub connected: bool,
    /// A call or the microphone has the sound, and keeps the app running by itself.
    pub sound_in_use: bool,
}

/// What the app needs now.
pub fn background(cx: &App) -> Background {
    let state = AppState::global(cx).read(cx);
    let signed_in = |session: &SessionState| matches!(session, SessionState::LoggedIn { .. });
    let accounts = state.background_accounts();
    let any = signed_in(&state.session) || accounts.iter().any(|it| signed_in(&it.session));
    let in_call = state.calls.active_room().is_some() || state.calls.phone_role.work.is_some();
    Background {
        connected: model::stays_connected(prefs::get(cx), access(cx).unwrap_or_default(), any),
        sound_in_use: in_call || diddy_audio::in_use(Device::Microphone),
    }
}

/// Calls `apply` with what the app needs now, and again whenever that changes.
pub fn follow_background(cx: &mut App, apply: impl Fn(Background, &mut App) + 'static) {
    let state = AppState::global(cx);
    let mut last = None;
    let apply = std::rc::Rc::new(std::cell::RefCell::new(move |cx: &mut App| {
        let now = background(cx);
        if last != Some(now) {
            last = Some(now);
            apply(now, cx);
        }
    }));
    let again = apply.clone();
    cx.observe(&state, move |_, cx| again.borrow_mut()(cx))
        .detach();
    let again = apply.clone();
    cx.observe(&prefs::store(cx), move |_, cx| again.borrow_mut()(cx))
        .detach();
    let again = apply.clone();
    cx.observe_global::<Alerts>(move |cx| again.borrow_mut()(cx))
        .detach();
    apply.borrow_mut()(cx);
}

/// The system lets the app look for new messages: it asks at once, over connections that work.
pub fn look(cx: &mut App) {
    crate::wake::woke(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_refresh_cannot_undo_the_prompt_answer() {
        for answer in [Access::Allowed, Access::Denied] {
            let mut alerts = Alerts {
                prompt: Prompt {
                    access: Access::NotAsked,
                    pending: true,
                },
                ..Default::default()
            };
            let refresh = alerts.begin_refresh();
            assert!(alerts.update_access(AccessSource::Prompt, answer));
            assert!(!alerts.prompt.pending);
            alerts.badge = Some(7);
            assert!(!alerts.update_access(refresh, Access::NotAsked));
            assert_eq!(alerts.prompt.access, answer);
            assert_eq!(alerts.badge, Some(7));

            let settings = alerts.begin_refresh();
            assert!(alerts.update_access(settings, Access::NotAsked));
        }
    }

    #[test]
    fn refresh_does_not_release_a_pending_prompt() {
        let mut alerts = Alerts {
            prompt: Prompt {
                access: Access::NotAsked,
                pending: true,
            },
            ..Default::default()
        };
        let first = alerts.begin_refresh();
        assert!(!alerts.update_access(first, Access::NotAsked));
        assert!(alerts.prompt.pending);
        let second = alerts.begin_refresh();
        assert!(alerts.update_access(second, Access::Allowed));
        let pending = alerts.begin_refresh();
        assert!(!alerts.update_access(AccessSource::Prompt, Access::Allowed));
        assert!(!alerts.update_access(pending, Access::Denied));
        assert_eq!(alerts.prompt.access, Access::Allowed);
    }

    #[test]
    fn granting_access_retries_an_unchanged_badge_once() {
        for access in [Access::NotAsked, Access::Denied] {
            for count in [0, 7] {
                let mut alerts = Alerts {
                    prompt: Prompt {
                        access,
                        pending: true,
                    },
                    badge: Some(count),
                    ..Default::default()
                };
                let refresh = alerts.begin_refresh();
                assert!(alerts.update_access(refresh, Access::Allowed));
                assert!(alerts.prompt.pending);
                assert_eq!(alerts.badge, None);

                alerts.badge = Some(count);
                assert!(!alerts.update_access(AccessSource::Prompt, Access::Allowed));
                assert_eq!(alerts.badge, Some(count));
            }
        }
    }

    #[test]
    fn foreground_and_background_alerts_share_the_sound_switches_and_volume() {
        let mut settings = diddy_core::settings::Settings {
            sound_volume: 35,
            ..Default::default()
        };
        let sound = AppSound::Message;
        assert!(enabled(sound, &settings));
        settings.notification_sounds = false;
        assert!(!enabled(sound, &settings));
        settings.notification_sounds = true;
        settings.set_sound_enabled(sound.id(), false);
        assert!(!enabled(sound, &settings));
        settings.set_sound_enabled(sound.id(), true);
        settings.sound_volume = 0;
        assert!(!enabled(sound, &settings));
    }

    #[test]
    fn system_notices_are_immediate_and_only_use_ready_files() {
        let mut sounds = Sounds::default();
        let sound = AppSound::Message;
        let message = |text: &'static str| SystemNotification {
            tag: "room".into(),
            title: "Chat".into(),
            body: text.into(),
            actions: Vec::new(),
        };
        assert!(sounds.files.start(40));
        let first = sounds.notice(message("A"), Some(sound), 40, false);
        assert_eq!(&*first.notification.body, "A");
        assert_eq!(first.sound, None);
        assert!(
            sounds
                .files
                .finish(40, Some(Files::from([(sound, "ready.wav".into())])))
        );
        assert!(sounds.arrival.is_none());
        let next = sounds.notice(message("B"), Some(sound), 40, false);
        assert_eq!(&*next.notification.body, "B");
        assert_eq!(next.sound.as_deref(), Some("ready.wav"));
        assert_eq!(
            sounds.notice(message("C"), Some(sound), 20, false).sound,
            None
        );
        assert_eq!(sounds.notice(message("D"), None, 40, false).sound, None);
    }

    #[test]
    fn pending_arrivals_use_the_latest_files_once_and_respect_mute() {
        let mut settings = diddy_core::settings::Settings::default();
        let mut sounds = Sounds::default();
        let sound = AppSound::Message;
        let volume = settings.sound_volume;
        assert!(sounds.files.start(volume));
        sounds.arrival = Some((sound, Instant::now()));
        sounds.files.invalidate();
        assert!(
            !sounds
                .files
                .finish(volume, Some(Files::from([(sound, "old".into())])))
        );
        assert!(sounds.files.start(volume));
        assert!(
            sounds
                .files
                .finish(volume, Some(Files::from([(sound, "new".into())])))
        );
        assert_eq!(sounds.take_arrival(&settings).as_deref(), Some("new"));
        assert_eq!(sounds.take_arrival(&settings), None);
        sounds.arrival = Some((sound, Instant::now()));
        settings.notification_sounds = false;
        assert_eq!(sounds.take_arrival(&settings), None);
        settings.notification_sounds = true;
        assert_eq!(sounds.take_arrival(&settings), None);
        sounds.arrival = Some((sound, Instant::now() - crate::toast_model::TOAST_DURATION));
        assert_eq!(sounds.take_arrival(&settings), None);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn replacing_the_same_filename_and_resetting_change_the_published_audio() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("published");
        let own = CustomSounds::new(root.path());
        let sound = AppSound::Message;
        let source = root.path().join("ping.wav");
        let standard = write_files(&folder, &own, 100).unwrap()[&sound].clone();
        let mut last = standard.clone();
        for volume in [50, 20] {
            let wav = diddy_audio::notification_wav(sound, &own, volume).unwrap();
            std::fs::write(&source, wav).unwrap();
            own.set(sound, &source).unwrap();
            let files = write_files(&folder, &own, 100).unwrap();
            assert_ne!(files[&sound], last);
            last = files[&sound].clone();
            assert_eq!(
                std::fs::read(folder.join(&last)).unwrap(),
                diddy_audio::notification_wav(sound, &own, 100).unwrap()
            );
        }
        own.reset(sound).unwrap();
        assert_eq!(write_files(&folder, &own, 100).unwrap()[&sound], standard);
    }

    #[test]
    fn the_folder_has_the_sounds_of_the_settings_and_nothing_older() {
        let folder = tempfile::tempdir().unwrap();
        let own = CustomSounds::new(folder.path());
        std::fs::write(folder.path().join("other.txt"), "").unwrap();
        for volume in [100, 40] {
            let files: Vec<_> = write_files(folder.path(), &own, volume)
                .unwrap()
                .into_values()
                .collect();
            let mut there: Vec<String> = std::fs::read_dir(folder.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            there.sort();
            let mut expected = [files.as_slice(), &["other.txt".to_owned()]].concat();
            expected.sort();
            assert_eq!(there, expected);
        }
    }
}
