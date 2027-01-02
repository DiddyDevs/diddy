//! System notifications on Linux. GPUI shows them but cannot take one back:
//! it forgets the id the notification server gave it. So Diddy posts them
//! itself over the same freedesktop interface, with the same crate, keeps the
//! id and closes by it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gpui::{App, Global, SystemNotification};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// The action the server reports for a click on the notification itself.
const DEFAULT_ACTION: &str = "default";
/// What `notify-rust` reports when it closes without a click.
const CLOSED: &str = "__closed";

/// The notifications that are up, by tag.
#[derive(Default)]
struct Shown {
    serial: u64,
    by_tag: HashMap<String, Entry>,
}

struct Entry {
    /// Which posting of the tag this is.
    serial: u64,
    /// `None` until the server has answered.
    id: Option<u32>,
}

impl Shown {
    /// A notification is about to be posted: its number, and the id of the
    /// one it replaces.
    fn posting(&mut self, tag: &str) -> (u64, Option<u32>) {
        self.serial += 1;
        let entry = Entry {
            serial: self.serial,
            id: None,
        };
        let replaced = self.by_tag.insert(tag.to_owned(), entry);
        (self.serial, replaced.and_then(|entry| entry.id))
    }

    /// The server gave posting `serial` the id `id`. `false` if it is not
    /// wanted any more (withdrawn or replaced meanwhile): close it.
    fn posted(&mut self, tag: &str, serial: u64, id: u32) -> bool {
        match self.by_tag.get_mut(tag) {
            Some(entry) if entry.serial == serial => {
                entry.id = Some(id);
                true
            }
            _ => false,
        }
    }

    /// The notification of `tag` is to go: the id to close, if the server
    /// has answered yet.
    fn withdraw(&mut self, tag: &str) -> Option<u32> {
        self.by_tag.remove(tag).and_then(|entry| entry.id)
    }

    /// Posting `serial` is gone from the screen.
    fn closed(&mut self, tag: &str, serial: u64) {
        if self
            .by_tag
            .get(tag)
            .is_some_and(|entry| entry.serial == serial)
        {
            self.by_tag.remove(tag);
        }
    }
}

struct Notifications {
    shown: Arc<Mutex<Shown>>,
    /// Tags of clicked notifications.
    clicked: async_channel::Sender<String>,
}

impl Global for Notifications {}

fn lock(shown: &Mutex<Shown>) -> MutexGuard<'_, Shown> {
    shown.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `on_click` gets the tag of a notification the user clicked.
pub(crate) fn init(on_click: fn(&str, &mut App), cx: &mut App) {
    let (clicked, clicks) = async_channel::unbounded::<String>();
    cx.set_global(Notifications {
        shown: Arc::default(),
        clicked,
    });
    cx.spawn(async move |cx| {
        while let Ok(tag) = clicks.recv().await {
            cx.update(|cx| on_click(&tag, cx));
        }
    })
    .detach();
}

fn outgoing(app_name: &str, notification: &SystemNotification) -> notify_rust::Notification {
    let mut builder = notify_rust::Notification::new();
    builder
        .appname(app_name)
        // Diddy decides whether to play a sound for every account. A daemon
        // sound would break silent alerts and double audible ones.
        .hint(notify_rust::Hint::SuppressSound(true))
        .summary(&notification.title)
        .body(&notification.body)
        .action(DEFAULT_ACTION, DEFAULT_ACTION);
    for action in &notification.actions {
        builder.action(&action.id, &action.label);
    }
    builder
}

/// Shows `notification`, replacing the one with the same tag.
pub(crate) fn show(app_name: &'static str, notification: SystemNotification, cx: &App) {
    let Some(notifications) = cx.try_global::<Notifications>() else {
        return;
    };
    let shown = notifications.shown.clone();
    let clicked = notifications.clicked.clone();
    let tag = notification.tag.to_string();
    let (serial, replaced) = lock(&shown).posting(&tag);
    // Talking to the session bus blocks, and so does waiting for a click.
    spawn("system-notification", move || {
        if let Some(id) = replaced {
            close(id);
        }
        let builder = outgoing(app_name, &notification);
        let handle = match builder.show() {
            Ok(handle) => handle,
            Err(error) => {
                tracing::warn!("could not show a system notification: {error}");
                lock(&shown).closed(&tag, serial);
                return;
            }
        };
        let id = handle.id();
        let wanted = lock(&shown).posted(&tag, serial, id);
        if !wanted {
            close(id);
            return;
        }
        // Returns once the notification is gone.
        handle.wait_for_action(|action| {
            if action != CLOSED {
                let _ = clicked.try_send(tag.clone());
            }
        });
        lock(&shown).closed(&tag, serial);
    });
}

/// Takes back the notification with `tag`, if it is still up.
pub(crate) fn withdraw(tag: &str, cx: &App) {
    let Some(notifications) = cx.try_global::<Notifications>() else {
        return;
    };
    if let Some(id) = lock(&notifications.shown).withdraw(tag) {
        spawn("close-notification", move || close(id));
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name(name.into()).spawn(work) {
        tracing::warn!("could not start the notification thread: {error}");
    }
}

fn close(id: u32) {
    let result = zbus::block_on(async {
        let bus = zbus::Connection::session().await?;
        bus.call_method(Some(SERVICE), PATH, Some(SERVICE), "CloseNotification", &id)
            .await
    });
    if let Err(error) = result {
        // Some servers answer with an error when it is already gone.
        tracing::debug!("could not close a system notification: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_sound_is_disabled_for_every_account_regardless_of_local_playback() {
        // The local sound choice never reaches the Linux builder.
        for account in ["active", "background"] {
            let notification = SystemNotification {
                tag: crate::desktop::notification_tag(account, "!room:example.org").into(),
                title: "Room".into(),
                body: "Message".into(),
                actions: Vec::new(),
            };
            let outgoing = outgoing("Diddy", &notification);
            assert!(
                outgoing
                    .hints
                    .iter()
                    .any(|hint| matches!(hint, notify_rust::Hint::SuppressSound(true)))
            );
        }
    }

    #[test]
    fn a_posted_notification_is_withdrawn_by_its_id() {
        let mut shown = Shown::default();
        let (serial, replaced) = shown.posting("a");
        assert_eq!(replaced, None);
        assert!(shown.posted("a", serial, 7));
        assert_eq!(shown.withdraw("a"), Some(7));
        assert_eq!(shown.withdraw("a"), None);
    }

    #[test]
    fn a_newer_one_replaces_the_older() {
        let mut shown = Shown::default();
        let (first, _) = shown.posting("a");
        assert!(shown.posted("a", first, 7));
        let (second, replaced) = shown.posting("a");
        assert_eq!(replaced, Some(7));
        // The old one closing says nothing about the new one.
        shown.closed("a", first);
        assert!(shown.posted("a", second, 8));
        assert_eq!(shown.withdraw("a"), Some(8));
    }

    #[test]
    fn one_withdrawn_before_the_server_answered_is_closed_on_arrival() {
        let mut shown = Shown::default();
        let (serial, _) = shown.posting("a");
        assert_eq!(shown.withdraw("a"), None);
        assert!(!shown.posted("a", serial, 7));
    }

    #[test]
    fn a_closed_one_is_forgotten() {
        let mut shown = Shown::default();
        let (serial, _) = shown.posting("a");
        assert!(shown.posted("a", serial, 7));
        shown.closed("a", serial);
        assert_eq!(shown.withdraw("a"), None);
    }
}
