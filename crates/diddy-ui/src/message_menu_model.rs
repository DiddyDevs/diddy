use diddy_core::RoomLink;
use emojis::SkinTone;

use crate::emoji::with_tone;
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
    ReplyPrivately,
    EndPoll,
    Edit,
    ReadReceipts,
    ViewSource,
    CopySelection,
    CopyText,
    CopyPicture,
    Download,
    ShowInFolder,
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
            Self::AddReaction => diddy_i18n::t!("Add Reaction"),
            Self::ViewReactions => diddy_i18n::t!("View Reactions"),
            Self::Reply => diddy_i18n::t!("Reply"),
            Self::ReplyInThread => diddy_i18n::t!("Reply in Thread"),
            Self::ReplyPrivately => diddy_i18n::t!("Reply Privately"),
            Self::EndPoll => diddy_i18n::t!("End Poll"),
            Self::Edit => diddy_i18n::t!("Edit Message"),
            Self::ReadReceipts => diddy_i18n::t!("Read Receipts"),
            Self::ViewSource => diddy_i18n::t!("View Source"),
            Self::CopySelection => diddy_i18n::t!("Copy"),
            Self::CopyText => diddy_i18n::t!("Copy Text"),
            Self::CopyPicture => diddy_i18n::t!("Copy Picture"),
            Self::Download => diddy_i18n::t!("Download"),
            Self::ShowInFolder => diddy_i18n::t!("Show in Folder"),
            Self::CopyLink => diddy_i18n::t!("Copy Link"),
            Self::Save => diddy_i18n::t!("Save message"),
            Self::Unsave => diddy_i18n::t!("Remove from saved"),
            Self::Pin => diddy_i18n::t!("Pin Message"),
            Self::Unpin => diddy_i18n::t!("Unpin Message"),
            Self::Delete => diddy_i18n::t!("Delete"),
            Self::Report => diddy_i18n::t!("Report"),
        }
    }

    pub fn icon(self) -> Option<Icon> {
        Some(match self {
            Self::AddReaction => Icon::SmilePlus,
            Self::ViewReactions => Icon::Smile,
            Self::Reply => Icon::ReplyArrow,
            Self::ReplyInThread => Icon::ThreadPlus,
            Self::ReplyPrivately => Icon::Message,
            Self::EndPoll => return None,
            Self::Edit => Icon::Pencil,
            Self::ReadReceipts => Icon::CheckTwice,
            Self::ViewSource => Icon::BlockCode,
            Self::CopySelection | Self::CopyText => Icon::Alphabet,
            // There is no icon for copying.
            Self::CopyPicture => Icon::Photo,
            Self::Download => Icon::Download,
            Self::ShowInFolder => Icon::External,
            Self::CopyLink => Icon::Link,
            Self::Save | Self::Unsave => Icon::Bookmark,
            Self::Pin | Self::Unpin => Icon::Pin,
            Self::Delete => Icon::Delete,
            Self::Report => Icon::Warning,
        })
    }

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
        (available.reply_privately, MenuItem::ReplyPrivately),
        (available.end_poll, MenuItem::EndPoll),
        (available.edit, MenuItem::Edit),
        (available.receipts, MenuItem::ReadReceipts),
        (available.source, MenuItem::ViewSource),
        (available.selection, MenuItem::CopySelection),
        (available.copy, MenuItem::CopyText),
        (available.copy_picture, MenuItem::CopyPicture),
        (available.download, MenuItem::Download),
        (available.show_in_folder, MenuItem::ShowInFolder),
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

/// The same rows as a phone groups them: what one answers or changes, what is about the message,
/// and what takes it away. Adding a reaction is over the message there.
pub fn phone_groups(available: Available, has_reactions: bool) -> Vec<Vec<MenuItem>> {
    use MenuItem::*;
    let all: Vec<MenuItem> = menu_groups(available, has_reactions).concat();
    [
        &[
            Reply,
            ReplyInThread,
            ReplyPrivately,
            CopySelection,
            CopyText,
            Edit,
            EndPoll,
            CopyPicture,
            Download,
            ShowInFolder,
        ][..],
        &[
            Pin,
            Unpin,
            CopyLink,
            Save,
            Unsave,
            ReadReceipts,
            ViewReactions,
            ViewSource,
        ],
        &[Report, Delete],
    ]
    .into_iter()
    .map(|group| {
        let shown = group.iter().filter(|item| all.contains(item));
        shown.copied().collect::<Vec<_>>()
    })
    .filter(|group| !group.is_empty())
    .collect()
}

/// How many reactions a phone offers over the message.
const PHONE_REACTIONS: usize = 6;

/// The emojis used most, filled up with common ones.
pub fn phone_reactions(ranked: &[String], tone: SkinTone) -> Vec<String> {
    let common = ["👍", "❤️", "😂", "😮", "😢", "🔥"].map(|emoji| with_tone(emoji, tone));
    let mut reactions: Vec<String> = Vec::new();
    for emoji in ranked.iter().take(PHONE_REACTIONS).chain(&common) {
        if reactions.len() < PHONE_REACTIONS && !reactions.contains(emoji) {
            reactions.push(emoji.clone());
        }
    }
    reactions
}

pub fn quick_reactions(ranked: &[String], can_react: bool) -> Vec<String> {
    if !can_react {
        return Vec::new();
    }
    ranked.iter().take(QUICK_REACTIONS).cloned().collect()
}

/// How many quick reactions the action bar of a message offers.
pub const BAR_REACTIONS: usize = 3;

/// The quick reactions of the action bar: the emojis used most, filled up with
/// common ones, in `tone`, so that there are always [`BAR_REACTIONS`].
pub fn bar_reactions(ranked: &[String], tone: SkinTone) -> Vec<String> {
    let mut reactions: Vec<String> = ranked.iter().take(BAR_REACTIONS).cloned().collect();
    for common in ["👍", "❤️", "😂"].map(|emoji| with_tone(emoji, tone)) {
        if reactions.len() < BAR_REACTIONS && !reactions.contains(&common) {
            reactions.push(common);
        }
    }
    reactions
}

/// The `matrix.to` link of an event: `https://matrix.to/#/!room/$event?via=a&via=b`.
pub fn event_permalink(room_id: &str, event_id: &str, via: &[String]) -> String {
    let link = RoomLink {
        room: room_id.to_owned(),
        event_id: Some(event_id.to_owned()),
        via: via.to_vec(),
    };
    format!("https://matrix.to/#/{}", link.path())
}

#[cfg(test)]
mod tests {
    use diddy_core::{MatrixLink, parse_matrix_link};

    use super::*;

    #[test]
    fn reply_privately_comes_after_reply_in_thread() {
        let available = Available {
            reply: true,
            thread: true,
            reply_privately: true,
            copy: true,
            ..Available::default()
        };
        let expected = [
            MenuItem::Reply,
            MenuItem::ReplyInThread,
            MenuItem::ReplyPrivately,
            MenuItem::CopyText,
        ];
        assert_eq!(menu_groups(available, false)[0], expected);
        assert_eq!(phone_groups(available, false)[0], expected);
    }

    #[test]
    fn a_phone_groups_the_same_rows_and_offers_six_reactions() {
        let available = Available {
            react: true,
            vote: true,
            reply: true,
            thread: true,
            copy: true,
            link: true,
            delete: true,
            report: true,
            ..Default::default()
        };
        let groups = phone_groups(available, true);
        assert_eq!(
            groups,
            [
                vec![MenuItem::Reply, MenuItem::ReplyInThread, MenuItem::CopyText],
                vec![MenuItem::CopyLink, MenuItem::ViewReactions],
                vec![MenuItem::Report, MenuItem::Delete]
            ]
        );
        // Nothing is lost but adding a reaction, which has its own button.
        let rows = menu_groups(available, true).concat().len();
        assert_eq!(groups.concat().len() + 1, rows);

        let own = ["😂".to_owned(), "🦀".to_owned()];
        assert_eq!(
            phone_reactions(&own, SkinTone::Default),
            ["😂", "🦀", "👍", "❤️", "😮", "😢"]
        );
        assert_eq!(phone_reactions(&[], SkinTone::Default).len(), 6);
    }

    fn everything() -> Available {
        Available {
            react: true,
            vote: true,
            reply: true,
            thread: true,
            reply_privately: false,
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
            copy_picture: false,
            download: false,
            show_in_folder: false,
        }
    }

    #[test]
    fn a_file_can_be_saved_and_once_saved_shown_in_its_folder() {
        use std::path::PathBuf;

        use MenuItem::*;

        use crate::media_model::SaveState;

        let picture = Available {
            copy_picture: true,
            download: true,
            link: true,
            ..Available::default()
        };
        let rows = |available| menu_groups(available, false).concat();
        assert_eq!(rows(picture), [CopyPicture, Download, CopyLink]);

        let after = |state: &SaveState, opens_other_apps| {
            let mut available = picture;
            available.saving(Some(state), opens_other_apps);
            rows(available)
        };
        assert_eq!(
            after(&SaveState::Saving(Some(40)), true),
            [CopyPicture, CopyLink]
        );
        let saved = SaveState::Saved(PathBuf::from("cat.png"));
        assert_eq!(
            after(&saved, true),
            [CopyPicture, Download, ShowInFolder, CopyLink]
        );
        assert_eq!(after(&saved, false), [CopyPicture, Download, CopyLink]);
        let failed = SaveState::Failed("no room".into());
        assert_eq!(after(&failed, true), [CopyPicture, Download, CopyLink]);

        // A phone has them with what one does with the message.
        let text_too = Available {
            reply: true,
            ..picture
        };
        assert_eq!(
            phone_groups(text_too, false),
            [vec![Reply, CopyPicture, Download], vec![CopyLink]]
        );
        // A message without a file has none of it, whatever was saved before.
        let mut text = Available {
            copy: true,
            ..Available::default()
        };
        text.saving(Some(&saved), true);
        assert_eq!(rows(text), [CopyText]);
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
    fn the_bar_always_offers_three_reactions() {
        let bar = |ranked: &[String]| bar_reactions(ranked, SkinTone::Default);
        assert_eq!(bar(&[]), ["👍", "❤️", "😂"]);
        assert_eq!(bar(&["🎉".into()]), ["🎉", "👍", "❤️"]);
        assert_eq!(bar(&["❤️".into()]), ["❤️", "👍", "😂"]);
        let many = ["1", "2", "3", "4"].map(str::to_owned);
        assert_eq!(bar(&many), ["1", "2", "3"]);
        // The common ones have the chosen tone, and none stands there twice.
        assert_eq!(
            bar_reactions(&["👍🏽".into()], SkinTone::Medium),
            ["👍🏽", "❤️", "😂"]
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

    #[test]
    fn a_copied_permalink_leads_back_to_the_message() {
        // The event IDs of room version 3 are plain Base64.
        for event_id in ["$e", "$acR1l0raoZnm60CBwAVgqbZqoO/mYU81xysh1u7XcJk"] {
            let via = ["a.org".to_owned(), "b.org:8448".to_owned()];
            assert_eq!(
                parse_matrix_link(&event_permalink("!r:a.org", event_id, &via)),
                Some(MatrixLink::Room(RoomLink {
                    room: "!r:a.org".into(),
                    event_id: Some(event_id.into()),
                    via: via.to_vec(),
                }))
            );
        }
    }
}
