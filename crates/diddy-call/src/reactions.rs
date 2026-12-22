//! Emoji reactions in a call (#87), as Element Call sends and shows them.
//!
//! The SDK does the protocol: an `io.element.call.reaction` event that relates
//! (`m.reference`) to the sender's call membership, with `emoji` and `name`.
//! On the way in it only hands over a reaction whose membership event belongs
//! to its sender, that is recent (not replayed history) and whose sender has
//! none showing yet. What is left to us is here: which emoji each tile shows
//! and for how long.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::time::{Duration, Instant};

use matrix_rtc_call::{DEFAULT_REACTION_ACTIVE_MS, ReactionError};
use unicode_segmentation::UnicodeSegmentation as _;

/// Element Call's reactions, in the order its picker shows them.
pub use matrix_rtc_call::KNOWN_REACTIONS;

/// How long a reaction stays on its sender's tile, as in Element Call.
pub const SHOWN_FOR: Duration = Duration::from_millis(DEFAULT_REACTION_ACTIVE_MS);

/// The most code points one emoji may have. The longest of Unicode's own have
/// ten; a single grapheme can be far longer, a letter under a pile of
/// combining marks for one.
const MAX_EMOJI_CHARS: usize = 16;

/// What a tile shows of a reaction's `emoji`, which the sender chose freely:
/// its first grapheme, or nothing if that is no sensible single symbol.
pub fn reaction_emoji(sent: &str) -> Option<&str> {
    let first = sent.trim().graphemes(true).next()?;
    (first.chars().count() <= MAX_EMOJI_CHARS && !first.chars().any(char::is_control))
        .then_some(first)
}

/// The `name` to send with `emoji`, which peers pick a sound by.
pub fn reaction_name(emoji: &str) -> &'static str {
    KNOWN_REACTIONS
        .iter()
        .find(|reaction| reaction.emoji == emoji)
        .map_or("generic", |reaction| reaction.name)
}

/// What to tell the user when our reaction was not sent, if anything.
/// `reaction` is the SDK's reason when it is one of its reaction errors.
pub fn reaction_failure(reaction: Option<&ReactionError>, error: &dyn Display) -> Option<String> {
    Some(match reaction {
        // Our last one still shows: Element Call ignores the click as well.
        Some(ReactionError::Cooldown { .. }) => return None,
        Some(ReactionError::NotJoined | ReactionError::NoSession) => {
            "You can react once you are in the call.".to_owned()
        }
        Some(ReactionError::Disabled) => "Reactions are turned off in this call.".to_owned(),
        Some(ReactionError::NotSent) => "Your reaction could not be sent.".to_owned(),
        _ => format!("Could not send your reaction: {error}"),
    })
}

#[derive(Clone, Debug)]
struct Showing {
    emoji: String,
    until: Instant,
}

/// The reactions on the tiles, one per member (`member.id`) at most.
#[derive(Clone, Debug, Default)]
pub struct Reactions {
    showing: BTreeMap<String, Showing>,
}

impl Reactions {
    /// `member` reacted. Ignored while an earlier one of theirs still shows.
    pub fn receive(&mut self, member: &str, emoji: &str, now: Instant) {
        let Some(emoji) = reaction_emoji(emoji) else {
            return;
        };
        if self.showing.get(member).is_some_and(|old| old.until > now) {
            return;
        }
        let emoji = emoji.to_owned();
        let until = now + SHOWN_FOR;
        self.showing
            .insert(member.to_owned(), Showing { emoji, until });
    }

    /// Takes down the reactions whose time is up.
    pub fn expire(&mut self, now: Instant) {
        self.showing.retain(|_, showing| showing.until > now);
    }

    /// What `member`'s tile shows.
    pub fn of(&self, member: &str) -> Option<&str> {
        self.showing
            .get(member)
            .map(|showing| showing.emoji.as_str())
    }

    /// When [`Self::expire`] has something to do next.
    pub fn next_change(&self) -> Option<Instant> {
        self.showing.values().map(|showing| showing.until).min()
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_emoji_reaches_a_tile() {
        assert_eq!(reaction_emoji("👍"), Some("👍"));
        assert_eq!(reaction_emoji("  🎉🎉🎉 and a long text"), Some("🎉"));
        assert_eq!(reaction_emoji("hello"), Some("h"));
        // One symbol of several code points stays whole.
        assert_eq!(reaction_emoji("😵‍💫"), Some("😵‍💫"));
        assert_eq!(reaction_emoji("🧑🏻‍❤️‍💋‍🧑🏿"), Some("🧑🏻‍❤️‍💋‍🧑🏿"));
        for nothing in ["", "   ", "\n\t", "\u{0}", "\u{7}bell"] {
            assert_eq!(reaction_emoji(nothing), None, "{nothing:?}");
        }
        let zalgo = format!("a{}", "\u{0301}".repeat(5000));
        assert_eq!(reaction_emoji(&zalgo), None);
    }

    #[test]
    fn every_offered_reaction_is_sent_by_its_name() {
        for reaction in KNOWN_REACTIONS {
            assert_eq!(reaction_emoji(reaction.emoji), Some(reaction.emoji));
            assert_eq!(reaction_name(reaction.emoji), reaction.name);
        }
        assert_eq!(reaction_name("🦄"), "generic");
    }

    #[test]
    fn a_reaction_shows_for_its_time() {
        let start = Instant::now();
        let mut reactions = Reactions::default();
        reactions.receive("bob", "👏", start);
        reactions.receive("eve", "🎉", start + Duration::from_secs(1));
        // A second one of Bob's while the first shows is ignored.
        reactions.receive("bob", "🐶", start + Duration::from_secs(2));
        assert_eq!(reactions.of("bob"), Some("👏"));
        assert_eq!(reactions.next_change(), Some(start + SHOWN_FOR));

        reactions.expire(start + SHOWN_FOR - Duration::from_millis(1));
        assert_eq!(reactions.of("bob"), Some("👏"));
        reactions.expire(start + SHOWN_FOR);
        assert_eq!(reactions.of("bob"), None);
        assert_eq!(reactions.of("eve"), Some("🎉"));
        assert_eq!(
            reactions.next_change(),
            Some(start + Duration::from_secs(1) + SHOWN_FOR)
        );
    }

    #[test]
    fn a_new_reaction_need_not_wait_for_the_timer() {
        let start = Instant::now();
        let mut reactions = Reactions::default();
        reactions.receive("bob", "👏", start);
        reactions.receive("bob", "🐶", start + SHOWN_FOR);
        assert_eq!(reactions.of("bob"), Some("🐶"));
    }

    #[test]
    fn send_failures_are_worded_for_the_user() {
        let cooldown = ReactionError::Cooldown { remaining_ms: 900 };
        assert_eq!(reaction_failure(Some(&cooldown), &cooldown), None);
        let worded = |error: ReactionError| reaction_failure(Some(&error), &error);
        assert_eq!(
            worded(ReactionError::NotJoined).as_deref(),
            Some("You can react once you are in the call.")
        );
        assert_eq!(
            worded(ReactionError::Disabled).as_deref(),
            Some("Reactions are turned off in this call.")
        );
        assert_eq!(
            worded(ReactionError::NotSent).as_deref(),
            Some("Your reaction could not be sent.")
        );
        assert_eq!(
            reaction_failure(None, &"signalling failed").as_deref(),
            Some("Could not send your reaction: signalling failed")
        );
    }
}
