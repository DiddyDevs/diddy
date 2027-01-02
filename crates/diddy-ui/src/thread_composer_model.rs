//! What the composer of a thread panel is writing: a message, a reply or the
//! new text of a message. An edit borrows the composer; what was being written
//! before comes back after it, however it ends.

use diddy_core::Mention;

use crate::message_model::ComposerMode;
use crate::unsaved_edit_model::UnsavedEdit;
use crate::unsent_model::{self, Unsent};

#[derive(Clone, Debug, Default)]
pub struct ThreadComposer {
    mode: ComposerMode,
    /// The mentions and custom emoji of the message being edited.
    edit_mentions: Vec<Mention>,
    /// What was being written when the edit took the composer.
    before_edit: (ComposerMode, String),
}

impl ThreadComposer {
    pub fn mode(&self) -> &ComposerMode {
        &self.mode
    }

    pub fn is_editing(&self) -> bool {
        matches!(self.mode, ComposerMode::Edit { .. })
    }

    /// What the edit keeps of the message; nothing outside of an edit.
    pub fn edit_mentions(&self) -> &[Mention] {
        &self.edit_mentions
    }

    /// For the custom emoji picked during an edit.
    pub fn edit_mentions_mut(&mut self) -> &mut Vec<Mention> {
        &mut self.edit_mentions
    }

    /// What there is to keep of the composer, which holds `typed`: the mode and
    /// the text. The text of an edit is never a draft: during one, this is what
    /// was being written before it.
    pub fn draft<'a>(&'a self, typed: &'a str) -> (&'a ComposerMode, &'a str) {
        match self.mode {
            ComposerMode::Edit { .. } => (&self.before_edit.0, self.before_edit.1.as_str()),
            _ => (&self.mode, typed),
        }
    }

    /// The edit in the composer, which holds `typed`.
    pub fn edit(&self, typed: &str) -> Option<UnsavedEdit> {
        let ComposerMode::Edit {
            event_id,
            original,
            named,
            seen,
        } = &self.mode
        else {
            return None;
        };
        Some(UnsavedEdit {
            event_id: event_id.clone(),
            text: typed.to_owned(),
            mentions: self.edit_mentions.clone(),
            original: original.clone(),
            named: named.clone(),
            seen: seen.clone(),
        })
    }

    /// `edit` takes the composer, which holds `typed`, or the place of the edit
    /// there. Returns the text for the composer.
    pub fn take_edit(&mut self, edit: UnsavedEdit, typed: &str) -> String {
        self.begin_edit(edit.mode(), edit.mentions, typed);
        edit.text
    }

    /// An edit takes the composer, which holds `typed`.
    pub fn begin_edit(&mut self, mode: ComposerMode, mentions: Vec<Mention>, typed: &str) {
        if !self.is_editing() {
            self.before_edit = (std::mem::take(&mut self.mode), typed.to_owned());
        }
        self.mode = mode;
        self.edit_mentions = mentions;
    }

    /// The next message answers the one in `mode`. Returns the text for the
    /// composer if an edit ends here: its text is not the reply.
    pub fn begin_reply(&mut self, mode: ComposerMode) -> Option<String> {
        let text = self.end_edit();
        self.mode = mode;
        text
    }

    /// Escape or the bar's cross: ends the edit, or the reply without its
    /// text. Returns the text for the composer if it changes.
    pub fn cancel(&mut self) -> Option<String> {
        let text = self.end_edit();
        if text.is_none() {
            self.mode = ComposerMode::Send;
        }
        text
    }

    /// The text was sent. Returns what the composer holds next.
    pub fn sent(&mut self) -> String {
        self.cancel().unwrap_or_default()
    }

    /// Whether what could not be sent can go back into the composer, which
    /// holds `typed` and maybe files (`staged`): an edit borrows it, everything
    /// else needs it empty.
    pub fn takes(&self, message: &Unsent, typed: &str, staged: bool) -> bool {
        if message.voice.is_some() {
            return false;
        }
        match message.mode {
            ComposerMode::Edit { .. } => !self.is_editing(),
            _ => self.mode.is_send() && typed.trim().is_empty() && !staged,
        }
    }

    /// Puts back what could not be sent, after what is being written. Not
    /// during an edit. Returns the text for the composer.
    pub fn put_back(&mut self, message: Unsent, typed: &str) -> String {
        if matches!(message.mode, ComposerMode::Edit { .. }) {
            self.begin_edit(message.mode, message.mentions, typed);
            return message.text;
        }
        if self.mode.is_send() {
            self.mode = message.mode;
        }
        unsent_model::joined(typed, &message.text)
    }

    fn end_edit(&mut self) -> Option<String> {
        if !self.is_editing() {
            return None;
        }
        let (mode, text) = std::mem::take(&mut self.before_edit);
        self.mode = mode;
        self.edit_mentions.clear();
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(id: &str) -> ComposerMode {
        ComposerMode::Edit {
            event_id: id.into(),
            original: "old".into(),
            named: Vec::new(),
            seen: vec!["old".into()],
        }
    }

    fn reply(id: &str) -> ComposerMode {
        ComposerMode::Reply {
            event_id: id.into(),
            sender: "Al".into(),
            sender_id: "@al:x".into(),
            snippet: "hey".into(),
        }
    }

    fn named() -> Vec<Mention> {
        vec![Mention {
            label: "Al".into(),
            target: "@al:x".into(),
        }]
    }

    #[test]
    fn a_reply_does_not_send_the_text_of_the_edit() {
        let mut composer = ThreadComposer::default();
        composer.begin_edit(edit("$1"), named(), "half a thought");
        assert_eq!(composer.edit_mentions(), named());
        assert_eq!(
            composer.begin_reply(reply("$2")),
            Some("half a thought".into())
        );
        assert_eq!(composer.mode(), &reply("$2"));
        assert!(composer.edit_mentions().is_empty());
        // The draft came back once, not again after the reply.
        assert_eq!(composer.sent(), "");
        assert!(composer.mode().is_send());

        // Without a draft the composer is empty, not left with the edit.
        composer.begin_edit(edit("$1"), Vec::new(), "");
        assert_eq!(composer.begin_reply(reply("$2")), Some(String::new()));
    }

    #[test]
    fn the_draft_during_an_edit_is_what_was_written_before_it() {
        let mut composer = ThreadComposer::default();
        composer.begin_reply(reply("$1"));
        assert_eq!(composer.draft("half"), (&reply("$1"), "half"));
        composer.begin_edit(edit("$2"), named(), "half");
        composer.begin_edit(edit("$3"), Vec::new(), "the new text");
        assert_eq!(composer.draft("the newer text"), (&reply("$1"), "half"));
        composer.cancel();
        assert_eq!(composer.draft("half"), (&reply("$1"), "half"));
    }

    #[test]
    fn an_edit_that_was_left_comes_back_over_the_draft() {
        let mut composer = ThreadComposer::default();
        assert_eq!(composer.edit("half"), None);
        composer.begin_reply(reply("$1"));
        let left = UnsavedEdit {
            event_id: "$2".into(),
            text: "the new text".into(),
            mentions: named(),
            original: "old".into(),
            named: Vec::new(),
            seen: vec!["old".into()],
        };
        assert_eq!(composer.take_edit(left.clone(), "half"), "the new text");
        assert_eq!(composer.mode(), &edit("$2"));
        assert_eq!(composer.edit("the new text"), Some(left));
        assert_eq!(composer.draft("the new text"), (&reply("$1"), "half"));
        assert_eq!(composer.cancel(), Some("half".into()));
        assert_eq!(composer.edit("half"), None);
    }

    #[test]
    fn a_reply_keeps_what_is_being_typed() {
        let mut composer = ThreadComposer::default();
        assert_eq!(composer.begin_reply(reply("$1")), None);
        assert_eq!(composer.begin_reply(reply("$2")), None);
        assert_eq!(composer.mode(), &reply("$2"));
        assert_eq!(composer.cancel(), None);
        assert!(composer.mode().is_send());
    }

    #[test]
    fn a_half_written_reply_waits_for_the_edit() {
        let ends: [fn(&mut ThreadComposer) -> String; 2] = [ThreadComposer::sent, |composer| {
            composer.cancel().expect("the edit ends")
        }];
        for end in ends {
            let mut composer = ThreadComposer::default();
            composer.begin_reply(reply("$1"));
            composer.begin_edit(edit("$2"), named(), "I think");
            // Another message is edited instead: the reply still waits.
            composer.begin_edit(edit("$3"), Vec::new(), "old");
            assert_eq!(end(&mut composer), "I think");
            assert_eq!(composer.mode(), &reply("$1"));
        }
    }

    #[test]
    fn what_was_not_sent_comes_back_when_nothing_is_in_its_way() {
        let unsent = |mode: ComposerMode| Unsent {
            text: "on my way".into(),
            mentions: named(),
            mode,
            ..Unsent::default()
        };
        let mut composer = ThreadComposer::default();
        assert!(composer.takes(&unsent(reply("$1")), " ", false));
        assert!(!composer.takes(&unsent(reply("$1")), "something new", false));
        // Its text would become the caption of other files.
        assert!(!composer.takes(&unsent(reply("$1")), "", true));
        assert_eq!(composer.put_back(unsent(reply("$1")), ""), "on my way");
        assert_eq!(composer.mode(), &reply("$1"));
        let voice = Unsent {
            voice: Some(diddy_core::VoiceClip::default()),
            ..Unsent::default()
        };
        assert!(!ThreadComposer::default().takes(&voice, "", false));
        // Only the user puts it after what is being written.
        assert!(!composer.takes(&unsent(ComposerMode::Send), "", false));
        assert_eq!(
            composer.put_back(unsent(reply("$2")), "something new"),
            "something new\non my way"
        );
        assert_eq!(composer.mode(), &reply("$1"));

        // An edit borrows the composer, as when it began.
        assert!(composer.takes(&unsent(edit("$3")), "something new", true));
        assert_eq!(
            composer.put_back(unsent(edit("$3")), "something new"),
            "on my way"
        );
        assert_eq!(composer.edit_mentions(), named());
        assert!(!composer.takes(&unsent(edit("$4")), "on my way", false));
        assert_eq!(composer.cancel(), Some("something new".into()));
        assert_eq!(composer.mode(), &reply("$1"));
    }
}
