//! Notifications on a phone, where the system wants to be asked, plays their sounds itself and
//! only lets an app run in the background for a reason. Does nothing on other systems.

use std::path::{Path, PathBuf};
use std::time::Duration;

use diddy_audio::{AppSound, CustomSounds, Device};
use diddy_core::SessionState;
use gpui::{App, Global, SystemNotification};

use crate::audio::{self, Audio};
use crate::native::{self, Notice};
pub use crate::phone_alerts_model::Access;
use crate::phone_alerts_model::{self as model, Moment};
use crate::settings as prefs;
use crate::state::{AppState, on_unread};
use crate::tapped_model::{Account, Next, Tapped};
use crate::views::onboarding::GuideAhead;
use crate::{components, desktop};

#[derive(Default)]
struct Alerts {
    access: Access,
    /// The system's question is on the screen.
    asking: bool,
    badge: Option<u64>,
    /// The volume and the user's own sounds that the files were written for.
    sounds: Option<Vec<String>>,
    tapped: Tapped,
    /// How often the user had moved when the notification was tapped.
    moves: u64,
}

impl Global for Alerts {}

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

/// Something changed that the badge, the sounds, the question or a tap may wait for.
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
    if cx.global::<Alerts>().tapped.waits() {
        // Not from within what the state is changing.
        cx.defer(open_tapped);
    }
    if asks_now(cx) {
        ask(cx);
    }
}

fn asks_now(cx: &mut App) -> bool {
    let alerts = cx.global::<Alerts>();
    if alerts.access != Access::NotAsked || alerts.asking {
        return false;
    }
    let state = AppState::global(cx).read(cx);
    let moment = Moment {
        signed_in: matches!(state.session, SessionState::LoggedIn { .. }) && !state.session_expired,
        chats_listed: !state.rooms.is_empty(),
        in_front: state.window_focused(),
    };
    model::asks_now(Access::NotAsked, prefs::get(cx).show_notifications, moment)
}

/// Lets the system ask, once no dialog is open.
fn ask(cx: &mut App) {
    cx.global_mut::<Alerts>().asking = true;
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
                cx.global_mut::<Alerts>().asking = false;
                let asks = asks_now(cx);
                cx.global_mut::<Alerts>().asking = asks;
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
            cx.update(|cx| set_access(access, cx));
        }
    })
    .detach();
}

/// Reads again what the user allows: they may come back from the settings of the phone.
pub(crate) fn refresh_access(cx: &mut App) {
    let Some(native) = native::native(cx).filter(|_| cx.has_global::<Alerts>()) else {
        return;
    };
    let access = (native.notification_access)(false);
    cx.spawn(async move |cx| {
        let access = access.await;
        cx.update(|cx| set_access(access, cx));
    })
    .detach();
}

fn set_access(access: Access, cx: &mut App) {
    let alerts = cx.global_mut::<Alerts>();
    alerts.asking = false;
    if alerts.access != access {
        alerts.access = access;
        cx.refresh_windows();
        changed(cx);
    }
}

/// What the user allows, `None` where nobody asks.
pub(crate) fn access(cx: &App) -> Option<Access> {
    cx.try_global::<Alerts>().map(|alerts| alerts.access)
}

/// Whether the app itself plays the sounds of what arrives.
pub(crate) fn app_sounds(window_focused: bool, cx: &App) -> bool {
    model::app_sounds(native::native(cx).is_some(), window_focused)
}

fn alert_file(sound: AppSound, cx: &App) -> Option<String> {
    let own = cx.try_global::<Audio>().map(|audio| &audio.custom_sounds);
    selected_file(sound, prefs::get(cx), own)
}

fn selected_file(
    sound: AppSound,
    settings: &diddy_core::settings::Settings,
    own: Option<&CustomSounds>,
) -> Option<String> {
    if settings.sound_volume == 0 || !audio::config_for(settings).is_enabled(sound) {
        return None;
    }
    let name = own.and_then(|sounds| sounds.name(sound));
    Some(model::sound_file(
        sound,
        name.as_deref(),
        settings.sound_volume,
    ))
}

/// The phone owns background sounds and handles foreground arrivals outside the media player.
pub(crate) fn play_arrival(sound: AppSound, window_focused: bool, cx: &App) {
    if !app_sounds(window_focused, cx) {
        return;
    }
    if let Some(native) = native::native(cx) {
        if let Some(folder) = cx.try_global::<SoundFolder>()
            && let Some(file) = alert_file(sound, cx)
        {
            (native.play_alert)(&folder.0.join(file));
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
    let sound = sound.and_then(|sound| alert_file(sound, cx));
    (native.notify)(&Notice {
        thread: notification.tag.clone(),
        notification,
        sound,
        in_front,
    });
    None
}

/// Where the system looks for the sounds of notifications. Set by the app.
pub struct SoundFolder(pub PathBuf);

impl Global for SoundFolder {}

/// Writes the sounds of the notifications as the settings want them.
fn write_sounds(cx: &mut App) {
    let volume = prefs::get(cx).sound_volume;
    let (Some(folder), Some(audio)) = (cx.try_global::<SoundFolder>(), cx.try_global::<Audio>())
    else {
        return;
    };
    let (folder, own) = (folder.0.clone(), audio.custom_sounds.clone());
    let files = model::SOUNDS.map(|sound| {
        let name = own.name(sound);
        model::sound_file(sound, name.as_deref(), volume)
    });
    if cx.global::<Alerts>().sounds.as_deref() == Some(&files) {
        return;
    }
    cx.global_mut::<Alerts>().sounds = Some(files.to_vec());
    cx.background_executor()
        .spawn(async move {
            if let Err(err) = write_files(&folder, &files, &own, volume) {
                tracing::warn!("no sounds for the notifications: {err:#}");
            }
        })
        .detach();
}

fn write_files(
    folder: &Path,
    files: &[String],
    own: &CustomSounds,
    volume: u8,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(folder)?;
    for (sound, file) in model::SOUNDS.into_iter().zip(files) {
        let path = folder.join(file);
        if !path.exists() {
            std::fs::write(path, diddy_audio::notification_wav(sound, own, volume)?)?;
        }
    }
    for entry in std::fs::read_dir(folder)?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("diddy-") && !files.iter().any(|file| *file == name) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// A notification was tapped; opens what it is about as soon as its account is there.
pub(crate) fn tapped(tag: &str, cx: &mut App) {
    let moves = AppState::global(cx).read(cx).moves();
    let alerts = cx.global_mut::<Alerts>();
    alerts.tapped.tap(tag);
    alerts.moves = moves;
    open_tapped(cx);
}

fn open_tapped(cx: &mut App) {
    let state = AppState::global(cx).read(cx);
    if state.moves() != cx.global::<Alerts>().moves {
        cx.global_mut::<Alerts>().tapped.left();
        return;
    }
    let accounts = |tag: &str| account(tag, state);
    let mut tapped = cx.global::<Alerts>().tapped.clone();
    let next = tapped.take(accounts);
    cx.global_mut::<Alerts>().tapped = tapped;
    if let Some((tag, Next::Open | Next::Switch)) = next {
        desktop::open_from_notification(&tag, cx);
    }
}

fn account(tag: &str, state: &AppState) -> Account {
    let (account, _) = desktop::parse_tag(tag);
    let on_screen = account.is_none_or(|id| id == state.core().account_id());
    if on_screen {
        return match state.session {
            _ if state.session_expired => Account::Gone,
            SessionState::LoggedIn { .. } => Account::OnScreen,
            SessionState::Restoring => Account::Coming,
            SessionState::LoggedOut => Account::Gone,
        };
    }
    let behind = state
        .background_accounts()
        .iter()
        .find(|running| account == Some(running.account_id().as_str()));
    match behind {
        Some(running) if matches!(running.session, SessionState::LoggedIn { .. }) => {
            Account::Behind
        }
        Some(running) if matches!(running.session, SessionState::LoggedOut) => Account::Gone,
        Some(_) => Account::Coming,
        // The accounts behind start after the one on screen; once that is there, so are they.
        None if matches!(state.session, SessionState::Restoring) => Account::Coming,
        None => Account::Gone,
    }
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
    fn foreground_and_background_alerts_share_the_sound_switches_and_volume() {
        let mut settings = diddy_core::settings::Settings {
            sound_volume: 35,
            ..Default::default()
        };
        let sound = AppSound::Message;
        assert_eq!(
            selected_file(sound, &settings, None),
            Some(model::sound_file(sound, None, 35))
        );
        settings.notification_sounds = false;
        assert_eq!(selected_file(sound, &settings, None), None);
        settings.notification_sounds = true;
        settings.set_sound_enabled(sound.id(), false);
        assert_eq!(selected_file(sound, &settings, None), None);
        settings.set_sound_enabled(sound.id(), true);
        settings.sound_volume = 0;
        assert_eq!(selected_file(sound, &settings, None), None);
    }

    #[test]
    fn the_folder_has_the_sounds_of_the_settings_and_nothing_older() {
        let folder = tempfile::tempdir().unwrap();
        let own = CustomSounds::new(folder.path());
        std::fs::write(folder.path().join("other.txt"), "").unwrap();
        for volume in [100, 40] {
            let files = model::SOUNDS.map(|sound| model::sound_file(sound, None, volume));
            write_files(folder.path(), &files, &own, volume).unwrap();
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
