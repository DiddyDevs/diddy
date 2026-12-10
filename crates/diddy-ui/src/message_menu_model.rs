//! What the right-click menu of a message offers, in which order and in which
//! words: the previous client's menu (`features/room/message/Message.tsx`,
//! `message.main.*` in `locales/en.json`). Pure, so the order and the wording
//! are unit-tested; `views/message_menu.rs` only draws it.

use crate::icons::Icon;
use crate::message_model::Available;

/// How many recent emojis the menu offers as quick reactions.
pub const QUICK_REACTIONS: usize = 4;

/// The rows of the menu. The previous client also has Read Receipts, View
/// Source, Save, Pin and Report; they are added here when their features
/// exist, at the place the previous client puts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    AddReaction,
    ViewReactions,
    Reply,
    ReplyInThread,
    EndPoll,
    Edit,
    CopyText,
    CopyLink,
    Delete,
}

impl MenuItem {
    pub fn label(self) -> &'static str {
        match self {
            Self::AddReaction => "Add Reaction",
            Self::ViewReactions => "View Reactions",
            Self::Reply => "Reply",
            Self::ReplyInThread => "Reply in Thread",
            Self::EndPoll => "End Poll",
            Self::Edit => "Edit Message",
            Self::CopyText => "Copy Text",
            Self::CopyLink => "Copy Link",
            Self::Delete => "Delete",
        }
    }

    /// The trailing icon; "End Poll" has none in the previous client.
    pub fn icon(self) -> Option<Icon> {
        Some(match self {
            Self::AddReaction => Icon::SmilePlus,
            Self::ViewReactions => Icon::Smile,
            Self::Reply => Icon::ReplyArrow,
            Self::ReplyInThread => Icon::ThreadPlus,
            Self::EndPoll => return None,
            Self::Edit => Icon::Pencil,
            Self::CopyText => Icon::Alphabet,
            Self::CopyLink => Icon::Link,
            Self::Delete => Icon::Delete,
        })
    }
}

/// The groups of rows, split by hairlines. The first group comes after the
/// quick reactions.
pub fn menu_groups(available: Available, has_reactions: bool) -> Vec<Vec<MenuItem>> {
    let first: Vec<MenuItem> = [
        (available.react, MenuItem::AddReaction),
        (has_reactions, MenuItem::ViewReactions),
        (available.reply, MenuItem::Reply),
        (available.thread, MenuItem::ReplyInThread),
        (available.end_poll, MenuItem::EndPoll),
        (available.edit, MenuItem::Edit),
        (available.copy, MenuItem::CopyText),
        (available.link, MenuItem::CopyLink),
    ]
    .into_iter()
    .filter_map(|(shown, item)| shown.then_some(item))
    .collect();
    let second: Vec<MenuItem> = [(available.delete, MenuItem::Delete)]
        .into_iter()
        .filter_map(|(shown, item)| shown.then_some(item))
        .collect();
    [first, second]
        .into_iter()
        .filter(|group| !group.is_empty())
        .collect()
}

/// The emojis of the quick-reaction row: the most used ones, and none at all
/// where reacting is not possible (the previous client shows no row then).
pub fn quick_reactions(ranked: &[String], can_react: bool) -> Vec<String> {
    if !can_react {
        return Vec::new();
    }
    ranked.iter().take(QUICK_REACTIONS).cloned().collect()
}

/// The `matrix.to` link of an event: `https://matrix.to/#/!room/$event?via=a&via=b`.
pub fn event_permalink(room_id: &str, event_id: &str, via: &[String]) -> String {
    let mut link = format!("https://matrix.to/#/{room_id}/{event_id}");
    for (ix, server) in via.iter().enumerate() {
        link.push(if ix == 0 { '?' } else { '&' });
        link.push_str("via=");
        link.push_str(server);
    }
    link
}

#[cfg(test)]
mod tests {
    use super::*;

    fn everything() -> Available {
        Available {
            react: true,
            reply: true,
            thread: true,
            edit: true,
            delete: true,
            copy: true,
            end_poll: true,
            link: true,
        }
    }

    #[test]
    fn the_menu_follows_the_previous_clients_order() {
        let groups = menu_groups(everything(), true);
        let labels: Vec<Vec<&str>> = groups
            .iter()
            .map(|group| group.iter().map(|item| item.label()).collect())
            .collect();
        assert_eq!(
            labels,
            [
                vec![
                    "Add Reaction",
                    "View Reactions",
                    "Reply",
                    "Reply in Thread",
                    "End Poll",
                    "Edit Message",
                    "Copy Text",
                    "Copy Link"
                ],
                vec!["Delete"]
            ]
        );
    }

    #[test]
    fn rows_that_do_not_apply_are_left_out() {
        let available = Available {
            copy: true,
            link: true,
            ..Available::default()
        };
        let groups = menu_groups(available, false);
        assert_eq!(groups, [[MenuItem::CopyText, MenuItem::CopyLink]]);
        assert!(menu_groups(Available::default(), false).is_empty());
        // In a thread there is no "Reply in Thread".
        let mut in_thread = everything();
        in_thread.thread = false;
        assert!(!menu_groups(in_thread, true)[0].contains(&MenuItem::ReplyInThread));
    }

    #[test]
    fn four_recent_emojis_and_only_when_reacting_works() {
        let ranked: Vec<String> = ["👍", "❤️", "😂", "😮", "😢"].map(str::to_owned).to_vec();
        assert_eq!(quick_reactions(&ranked, true), ranked[..4]);
        assert!(quick_reactions(&ranked, false).is_empty());
        assert!(quick_reactions(&[], true).is_empty());
    }

    #[test]
    fn permalinks_carry_the_via_servers() {
        assert_eq!(
            event_permalink("!r:a.org", "$e", &["a.org".into(), "b.org".into()]),
            "https://matrix.to/#/!r:a.org/$e?via=a.org&via=b.org"
        );
        assert_eq!(
            event_permalink("!r:a.org", "$e", &[]),
            "https://matrix.to/#/!r:a.org/$e"
        );
    }
}
