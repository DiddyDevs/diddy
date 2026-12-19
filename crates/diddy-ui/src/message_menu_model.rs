//! What the right-click menu of a message offers, in which order and in which
//! words: the previous client's menu (`features/room/message/Message.tsx`,
//! `message.main.*` in `locales/en.json`). Pure, so the order and the wording
//! are unit-tested; `views/message_menu.rs` only draws it.

use crate::icons::Icon;
use crate::message_model::Available;

/// How many recent emojis the menu offers as quick reactions.
pub const QUICK_REACTIONS: usize = 4;

/// The rows of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    AddReaction,
    ViewReactions,
    Reply,
    ReplyInThread,
    EndPoll,
    Edit,
    ReadReceipts,
    ViewSource,
    CopySelection,
    CopyText,
    CopyLink,
    Save,
    Unsave,
    Pin,
    Unpin,
    Delete,
    Report,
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
            Self::ReadReceipts => "Read Receipts",
            Self::ViewSource => "View Source",
            Self::CopySelection => "Copy",
            Self::CopyText => "Copy Text",
            Self::CopyLink => "Copy Link",
            Self::Save => "Save message",
            Self::Unsave => "Remove from saved",
            Self::Pin => "Pin Message",
            Self::Unpin => "Unpin Message",
            Self::Delete => "Delete",
            Self::Report => "Report",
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
            Self::ReadReceipts => Icon::CheckTwice,
            Self::ViewSource => Icon::BlockCode,
            Self::CopySelection | Self::CopyText => Icon::Alphabet,
            Self::CopyLink => Icon::Link,
            Self::Save | Self::Unsave => Icon::Bookmark,
            Self::Pin | Self::Unpin => Icon::Pin,
            Self::Delete => Icon::Delete,
            Self::Report => Icon::Warning,
        })
    }

    /// Delete and Report are red, as in the previous client.
    pub fn is_danger(self) -> bool {
        matches!(self, Self::Delete | Self::Report)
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
        (available.receipts, MenuItem::ReadReceipts),
        (available.source, MenuItem::ViewSource),
        (available.selection, MenuItem::CopySelection),
        (available.copy, MenuItem::CopyText),
        (available.link, MenuItem::CopyLink),
        (available.save == Some(false), MenuItem::Save),
        (available.save == Some(true), MenuItem::Unsave),
        (available.pin && !available.pinned, MenuItem::Pin),
        (available.pin && available.pinned, MenuItem::Unpin),
    ]
    .into_iter()
    .filter_map(|(shown, item)| shown.then_some(item))
    .collect();
    let second: Vec<MenuItem> = [
        (available.delete, MenuItem::Delete),
        (available.report, MenuItem::Report),
    ]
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
            report: true,
            source: true,
            end_poll: true,
            pin: true,
            pinned: false,
            link: true,
            save: Some(false),
            receipts: true,
            selection: false,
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
                    "Read Receipts",
                    "View Source",
                    "Copy Text",
                    "Copy Link",
                    "Save message",
                    "Pin Message"
                ],
                vec!["Delete", "Report"]
            ]
        );
    }

    #[test]
    fn a_selection_offers_copy_before_copy_text() {
        let selected = Available {
            copy: true,
            selection: true,
            ..Available::default()
        };
        assert_eq!(
            menu_groups(selected, false),
            [[MenuItem::CopySelection, MenuItem::CopyText]]
        );
        assert_eq!(MenuItem::CopySelection.label(), "Copy");
        // Without the message's own text there can still be a selection to copy.
        let only = Available {
            selection: true,
            ..Available::default()
        };
        assert_eq!(menu_groups(only, false), [[MenuItem::CopySelection]]);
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
    fn a_pinned_message_offers_unpin() {
        let pinned = Available {
            pin: true,
            pinned: true,
            ..Available::default()
        };
        assert_eq!(menu_groups(pinned, false), [[MenuItem::Unpin]]);
        assert_eq!(MenuItem::Unpin.label(), "Unpin Message");
        let saved = Available {
            save: Some(true),
            ..Available::default()
        };
        assert_eq!(menu_groups(saved, false), [[MenuItem::Unsave]]);
        // Report alone still sits below the hairline, in red.
        let report = Available {
            report: true,
            copy: true,
            ..Available::default()
        };
        assert_eq!(
            menu_groups(report, false),
            [vec![MenuItem::CopyText], vec![MenuItem::Report]]
        );
        assert!(MenuItem::Report.is_danger() && !MenuItem::CopyText.is_danger());
    }

    #[test]
    fn delete_is_offered_only_where_we_may_redact() {
        use diddy_core::{RoomPermissions, can_delete_message};
        // Power level 0 where `redact` needs 50: our own messages only.
        let member = RoomPermissions {
            can_redact_own: true,
            ..RoomPermissions::default()
        };
        let moderator = RoomPermissions {
            can_redact_other: true,
            ..member
        };
        let offers_delete = |is_own: bool, permissions: RoomPermissions| {
            let available = Available {
                copy: true,
                delete: can_delete_message(is_own, permissions),
                report: !is_own,
                ..Available::default()
            };
            menu_groups(available, false)
                .concat()
                .contains(&MenuItem::Delete)
        };
        assert!(offers_delete(true, member));
        assert!(!offers_delete(false, member));
        assert!(offers_delete(false, moderator));
        assert!(!offers_delete(true, RoomPermissions::default()));
        // Someone else's message without the right still offers Report.
        let available = Available {
            copy: true,
            delete: can_delete_message(false, member),
            report: true,
            ..Available::default()
        };
        assert_eq!(
            menu_groups(available, false),
            [vec![MenuItem::CopyText], vec![MenuItem::Report]]
        );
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
