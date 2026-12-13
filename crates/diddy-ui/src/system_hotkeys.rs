//! The keys Diddy reads from the system while it is in the background (push
//! to talk, #84, and the soundboard's keys, #299): one manager for all of
//! them, because the system gives a key to one registration only.
//!
//! Windows, macOS and Linux on X11 report global keys; Wayland has no global
//! keys for applications, so there the owners hear their keys only while a
//! Diddy window has focus.

use std::collections::HashMap;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager};
use gpui::{App, BorrowAppContext as _, Global};

/// Who asks for keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Owner {
    AgentVoice,
    PushToTalk,
    Soundboard,
}

#[derive(Default)]
struct SystemHotkeys {
    /// Made on first use; `None` after it failed (Wayland without X).
    manager: Option<GlobalHotKeyManager>,
    manager_failed: bool,
    wanted: HashMap<Owner, Vec<HotKey>>,
    registered: Vec<HotKey>,
}

impl Global for SystemHotkeys {}

/// What to give back to the system and what to ask it for, so that exactly
/// the `desired` keys are registered afterwards. Each key once, whatever the
/// number of owners that want it.
pub(crate) fn diff(registered: &[HotKey], desired: &[HotKey]) -> (Vec<HotKey>, Vec<HotKey>) {
    let release = registered
        .iter()
        .filter(|key| !desired.iter().any(|other| other.id() == key.id()))
        .copied()
        .collect();
    let mut take: Vec<HotKey> = Vec::new();
    for key in desired {
        let known = registered
            .iter()
            .chain(&take)
            .any(|other| other.id() == key.id());
        if !known {
            take.push(*key);
        }
    }
    (release, take)
}

/// Call once; `on_key` hears every key press and release of the registered
/// keys, on the UI thread.
pub(crate) fn init(on_key: fn(GlobalHotKeyEvent, &mut App), cx: &mut App) {
    cx.set_global(SystemHotkeys::default());
    let (sender, receiver) = async_channel::unbounded();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        let _ = sender.try_send(event);
    }));
    cx.spawn(async move |cx| {
        while let Ok(event) = receiver.recv().await {
            cx.update(|cx| on_key(event, cx));
        }
    })
    .detach();
}

/// The keys `owner` wants from the system now, in place of the ones before.
pub(crate) fn set(owner: Owner, keys: Vec<HotKey>, cx: &mut App) {
    cx.update_global::<SystemHotkeys, _>(|system, _| {
        if system
            .wanted
            .get(&owner)
            .map_or(keys.is_empty(), |old| *old == keys)
        {
            return;
        }
        if keys.is_empty() {
            system.wanted.remove(&owner);
        } else {
            system.wanted.insert(owner, keys);
        }
        system.apply();
    });
}

/// Whether `id` is a key `owner` asked for.
pub(crate) fn owns(owner: Owner, id: u32, cx: &App) -> bool {
    cx.try_global::<SystemHotkeys>()
        .and_then(|system| system.wanted.get(&owner))
        .is_some_and(|keys| keys.iter().any(|key| key.id() == id))
}

impl SystemHotkeys {
    fn apply(&mut self) {
        let mut desired: Vec<HotKey> = self.wanted.values().flatten().copied().collect();
        desired.sort_by_key(|key| key.id());
        let (release, take) = diff(&self.registered, &desired);
        if !release.is_empty()
            && let Some(manager) = &self.manager
        {
            for key in release {
                if let Err(err) = manager.unregister(key) {
                    tracing::warn!("releasing a global key failed: {err}");
                }
                self.registered.retain(|other| other.id() != key.id());
            }
        }
        if take.is_empty() {
            return;
        }
        if self.manager.is_none() && !self.manager_failed {
            match GlobalHotKeyManager::new() {
                Ok(manager) => self.manager = Some(manager),
                Err(err) => {
                    self.manager_failed = true;
                    tracing::info!("global keys work only while Diddy has focus here: {err}");
                }
            }
        }
        let Some(manager) = &self.manager else {
            return;
        };
        for key in take {
            match manager.register(key) {
                Ok(()) => self.registered.push(key),
                Err(err) => tracing::warn!("a key could not be read in the background: {err}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use global_hotkey::hotkey::{Code, Modifiers};

    use super::*;

    fn key(code: Code) -> HotKey {
        HotKey::new(Some(Modifiers::CONTROL), code)
    }

    #[test]
    fn only_the_changes_reach_the_system() {
        let (a, b, c) = (key(Code::KeyA), key(Code::KeyB), key(Code::KeyC));
        let (release, take) = diff(&[a, b], &[b, c]);
        assert_eq!((release, take), (vec![a], vec![c]));
        assert_eq!(diff(&[a], &[a]), (vec![], vec![]));
        assert_eq!(diff(&[], &[]), (vec![], vec![]));
    }

    #[test]
    fn a_key_wanted_twice_is_taken_once() {
        let a = key(Code::KeyA);
        assert_eq!(diff(&[], &[a, a]), (vec![], vec![a]));
    }
}
