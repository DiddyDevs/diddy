//! Messages that could not be sent and never reached the timeline, whose
//! failed messages offer Retry: an answer to a message that is not loaded, a
//! message to a thread that did not open yet, a file that is too large. They go
//! back to where they were written. If something else is being written there by
//! now, or the place is gone, they wait here and its composer offers them. So
//! does a voice message, which no composer can hold: it is sent again from here.
//!
//! This is memory only, like the files waiting to be sent: a message that finds
//! its room's draft empty becomes the draft, which is also on the disk.

use diddy_core::{AttachmentSource, Mention, VoiceClip};
use gpui::prelude::*;
use gpui::{App, AsyncWindowContext, Context, Entity, Global, WeakEntity, Window};

use crate::media_model::format_duration;
use crate::message_model::{ComposerMode, edit_failed_text};
use crate::state::AppState;

/// Where a message was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The user ID of the account.
    pub account: String,
    pub room_id: String,
    pub thread_root: Option<String>,
}

impl Place {
    /// `room_id` or the thread in it, for the account on screen.
    pub fn new(room_id: &str, thread_root: Option<&str>, cx: &App) -> Self {
        let state = AppState::global(cx).read(cx);
        Self {
            account: state.own_user_id().unwrap_or_default().to_owned(),
            room_id: room_id.to_owned(),
            thread_root: thread_root.map(str::to_owned),
        }
    }
}

/// A file that was to be sent.
#[derive(Clone, Debug)]
pub struct UnsentFile {
    pub name: String,
    pub size: u64,
    pub source: AttachmentSource,
    pub spoiler: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Unsent {
    /// As typed, before shortcodes became emoji.
    pub text: String,
    pub mentions: Vec<Mention>,
    /// What it answers, or which message it was to change.
    pub mode: ComposerMode,
    pub files: Vec<UnsentFile>,
    /// A voice message, which has neither text nor files.
    pub voice: Option<VoiceClip>,
    pub error: String,
}

impl Unsent {
    /// What did not go out of files sent one after the other with this
    /// message, whose text went with the first. `None` if all of them did.
    pub fn after_files(self, first_sent: bool, failed: Vec<(UnsentFile, String)>) -> Option<Self> {
        if failed.is_empty() {
            return None;
        }
        let errors: Vec<_> = failed
            .iter()
            .map(|(file, error)| format!("{}: {error}", file.name))
            .collect();
        Some(Self {
            files: failed.into_iter().map(|(file, _)| file).collect(),
            error: errors.join("\n"),
            ..if first_sent { Self::default() } else { self }
        })
    }

    /// What it says, or the names of its files.
    pub fn summary(&self) -> String {
        if let Some(clip) = &self.voice {
            let length = format_duration(clip.duration_ms);
            format!("{} ({length})", diddy_i18n::t!("Voice message"))
        } else if self.text.trim().is_empty() {
            let names: Vec<_> = self.files.iter().map(|file| file.name.as_str()).collect();
            names.join(", ")
        } else {
            self.text.split_whitespace().collect::<Vec<_>>().join(" ")
        }
    }

    /// Why it was not sent, for the line at the composer.
    pub fn error_text(&self) -> String {
        match self.mode {
            ComposerMode::Edit { .. } => edit_failed_text(&self.error),
            _ => diddy_i18n::t!("Not sent: {{reason}}", reason = self.error),
        }
    }
}

/// The messages waiting to be put back, oldest first.
#[derive(Clone, Debug, Default)]
pub struct UnsentMessages {
    waiting: Vec<(u64, Place, Unsent)>,
    next_id: u64,
}

impl UnsentMessages {
    pub fn keep(&mut self, place: Place, message: Unsent) {
        self.next_id += 1;
        self.waiting.push((self.next_id, place, message));
    }

    pub fn at<'a>(&'a self, place: &'a Place) -> impl Iterator<Item = (u64, &'a Unsent)> {
        self.waiting
            .iter()
            .filter(move |(_, at, _)| at == place)
            .map(|(id, _, message)| (*id, message))
    }

    /// Put back or discarded.
    pub fn take(&mut self, id: u64) -> Option<Unsent> {
        let at = self.waiting.iter().position(|(of, _, _)| *of == id)?;
        Some(self.waiting.remove(at).2)
    }
}

/// What was typed and more on a line of its own after it.
pub fn joined(typed: &str, more: &str) -> String {
    if typed.trim().is_empty() {
        more.to_owned()
    } else {
        format!("{}\n{more}", typed.trim_end())
    }
}

struct GlobalUnsent(Entity<UnsentMessages>);

impl Global for GlobalUnsent {}

/// The messages of all accounts, created on first use.
pub fn store(cx: &mut App) -> Entity<UnsentMessages> {
    if let Some(global) = cx.try_global::<GlobalUnsent>() {
        return global.0.clone();
    }
    let store = cx.new(|_| UnsentMessages::default());
    cx.set_global(GlobalUnsent(store.clone()));
    store
}

/// Keeps `message` until the composer of its place puts it back.
pub fn keep(place: Place, message: Unsent, cx: &mut App) {
    store(cx).update(cx, |store, cx| {
        store.keep(place, message);
        cx.notify();
    });
}

/// Hands `message` back to the view it was written in. If that is gone, a toast
/// tells and the message waits for the next one.
pub fn give_back<V: 'static>(
    view: &WeakEntity<V>,
    place: Place,
    message: Unsent,
    cx: &mut AsyncWindowContext,
    take: impl FnOnce(&mut V, Place, Unsent, &mut Window, &mut Context<V>),
) {
    let mut returned = Some((place, message));
    view.update_in(cx, |view, window, cx| {
        if let Some((place, message)) = returned.take() {
            take(view, place, message, window, cx);
        }
    })
    .ok();
    if let Some((place, message)) = returned {
        // The window may be gone as well.
        gpui::AsyncApp::update(cx, |cx| {
            AppState::global(cx).update(cx, |state, cx| state.tell_not_sent(&place, &message, cx));
            keep(place, message, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> UnsentFile {
        UnsentFile {
            name: name.into(),
            size: 1,
            source: AttachmentSource::Path(name.into()),
            spoiler: false,
        }
    }

    fn written() -> Unsent {
        Unsent {
            text: "look  at\nthis".into(),
            mode: ComposerMode::Reply {
                event_id: "$1".into(),
                sender: "Al".into(),
                sender_id: "@al:x".into(),
                snippet: "hey".into(),
            },
            ..Unsent::default()
        }
    }

    #[test]
    fn the_caption_comes_back_with_the_file_it_was_under() {
        let too_large = |name: &str| (file(name), "too large".to_owned());
        // The second of the two went out.
        let left = written()
            .after_files(false, vec![too_large("a.png")])
            .unwrap();
        assert_eq!(left.text, written().text);
        assert_eq!(left.mode, written().mode);
        assert_eq!(left.files.len(), 1);
        assert_eq!(left.error, "a.png: too large");
        assert_eq!(left.summary(), "look at this");

        // The caption is out: it does not go under another file as well.
        let left = written()
            .after_files(true, vec![too_large("b.png"), too_large("c.png")])
            .unwrap();
        assert_eq!((left.text.as_str(), &left.mode), ("", &ComposerMode::Send));
        assert_eq!(left.summary(), "b.png, c.png");

        assert!(written().after_files(true, Vec::new()).is_none());
    }

    #[test]
    fn a_voice_message_is_told_by_its_length() {
        let message = Unsent {
            voice: Some(VoiceClip {
                duration_ms: 65_000,
                ..VoiceClip::default()
            }),
            ..Unsent::default()
        };
        assert_eq!(message.summary(), "Voice message (1:05)");
    }

    #[test]
    fn a_message_waits_where_it_was_written() {
        let place = |account: &str, room: &str, thread: Option<&str>| Place {
            account: account.into(),
            room_id: room.into(),
            thread_root: thread.map(Into::into),
        };
        let mut store = UnsentMessages::default();
        store.keep(place("@me:x", "!a:x", None), written());
        store.keep(place("@me:x", "!a:x", Some("$t")), Unsent::default());
        let at = |store: &UnsentMessages, place: &Place| {
            store.at(place).map(|(id, _)| id).collect::<Vec<_>>()
        };
        let here = place("@me:x", "!a:x", None);
        assert_eq!(at(&store, &here), [1]);
        assert_eq!(at(&store, &place("@me:x", "!a:x", Some("$t"))), [2]);
        assert!(at(&store, &place("@me:x", "!b:x", None)).is_empty());
        assert!(at(&store, &place("@work:x", "!a:x", None)).is_empty());
        assert_eq!(store.take(1).unwrap().text, written().text);
        assert!(store.take(1).is_none());
        assert!(at(&store, &here).is_empty());
    }
}
