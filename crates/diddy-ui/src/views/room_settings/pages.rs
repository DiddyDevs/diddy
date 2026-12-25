//! The pages of the room settings, which of them the navigation shows and
//! what the "General" page holds, for a room, a space or a direct chat.
//!
//! To add a page: give it a module beside `general.rs`, a variant here and an arm in
//! `RoomSettingsDialog::page_body`.

use crate::icons::Icon;

/// What the settings belong to. Each kind gets only what fits it: a direct
/// chat has no room profile, joining rules or roles to set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomKind {
    Room,
    Space,
    /// A direct chat with one other person.
    Direct,
}

impl RoomKind {
    /// A space is never treated as a direct chat, whatever its tags say.
    pub fn of(is_space: bool, is_direct: bool) -> Self {
        if is_space {
            Self::Space
        } else if is_direct {
            Self::Direct
        } else {
            Self::Room
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Members,
    MediaFiles,
    Permissions,
    Packs,
    Developer,
}

impl Page {
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Members,
        Self::MediaFiles,
        Self::Permissions,
        Self::Packs,
        Self::Developer,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::General => diddy_i18n::t!("General"),
            Self::Members => diddy_i18n::t!("Members"),
            Self::MediaFiles => diddy_i18n::t!("Media & Files"),
            Self::Permissions => diddy_i18n::t!("Permissions"),
            Self::Packs => diddy_i18n::t!("Emojis & Stickers"),
            Self::Developer => diddy_i18n::t!("Developer Tools"),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Setting,
            Self::Members => Icon::User,
            Self::MediaFiles => Icon::Photo,
            Self::Permissions => Icon::Lock,
            Self::Packs => Icon::Sticker,
            Self::Developer => Icon::Terminal,
        }
    }

    /// Whether the page makes sense there: a space holds rooms, not files,
    /// and a direct chat has nobody to list or give roles to.
    fn applies_to(self, kind: RoomKind) -> bool {
        match kind {
            RoomKind::Room => true,
            RoomKind::Space => self != Self::MediaFiles,
            RoomKind::Direct => matches!(self, Self::General | Self::MediaFiles),
        }
    }
}

/// The pages the navigation shows, in order.
pub fn visible_pages(kind: RoomKind, developer: bool) -> Vec<Page> {
    Page::ALL
        .into_iter()
        .filter(|page| (developer || *page != Page::Developer) && page.applies_to(kind))
        .collect()
}

/// The page to show: the one asked for while it is offered, else "General".
pub fn shown_page(asked: Page, kind: RoomKind, developer: bool) -> Page {
    if visible_pages(kind, developer).contains(&asked) {
        asked
    } else {
        Page::General
    }
}

/// What the sheet is called, in the breadcrumb of its pages.
pub fn sheet_label(kind: RoomKind) -> &'static str {
    match kind {
        RoomKind::Room => diddy_i18n::t!("Room settings"),
        RoomKind::Space => diddy_i18n::t!("Space settings"),
        RoomKind::Direct => diddy_i18n::t!("Chat settings"),
    }
}

/// The parts of the "General" page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneralPart {
    /// The room's picture, name and topic, to change.
    Profile,
    /// The other person of a direct chat: picture, name and user ID.
    Partner,
    Notifications,
    JoinRule,
    History,
    /// How long messages are kept.
    Retention,
    Encryption,
    Directory,
    Calls,
    Addresses,
    RoomId,
    /// Replacing the room with one of a newer room version.
    Upgrade,
}

impl GeneralPart {
    /// Under which heading the part stands; parts with the same heading
    /// share one card.
    pub fn section(self) -> &'static str {
        match self {
            Self::Profile | Self::Partner => diddy_i18n::t!("Profile"),
            Self::Notifications => diddy_i18n::t!("Notifications"),
            Self::JoinRule
            | Self::History
            | Self::Retention
            | Self::Encryption
            | Self::Directory
            | Self::Calls => diddy_i18n::t!("Options"),
            Self::Addresses => diddy_i18n::t!("Addresses"),
            Self::RoomId | Self::Upgrade => diddy_i18n::t!("Advanced Options"),
        }
    }
}

/// The parts of the "General" page, in order. A space has no messages of
/// its own to be notified about, to encrypt or to expire, and no calls. A
/// direct chat shows the other person instead of a room profile, and keeps
/// only notifications, encryption and message retention:
/// who may join, what new members see, the directory, call rights and
/// addresses are for rooms with more people.
pub fn general_parts(kind: RoomKind) -> Vec<GeneralPart> {
    use GeneralPart::*;
    match kind {
        RoomKind::Room => vec![
            Profile,
            Notifications,
            JoinRule,
            Encryption,
            History,
            Directory,
            Calls,
            Retention,
            Addresses,
            RoomId,
            Upgrade,
        ],
        RoomKind::Space => vec![
            Profile, JoinRule, History, Directory, Addresses, RoomId, Upgrade,
        ],
        RoomKind::Direct => vec![Partner, Notifications, Encryption, Retention, RoomId],
    }
}

/// The name a direct chat's header shows: the other person's name in the
/// room, else their profile name, else what the room is called, else their
/// user ID.
pub fn partner_name(
    room_name: Option<&str>,
    profile_name: Option<&str>,
    display_name: &str,
    user_id: &str,
) -> String {
    [room_name, profile_name, Some(display_name)]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|name| !name.is_empty())
        .unwrap_or(user_id)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn developer_tools_require_opt_in_and_a_room_or_space() {
        for kind in [RoomKind::Room, RoomKind::Space] {
            assert_eq!(shown_page(Page::Developer, kind, false), Page::General);
            assert_eq!(shown_page(Page::Developer, kind, true), Page::Developer);
        }
        assert_eq!(
            shown_page(Page::Developer, RoomKind::Direct, true),
            Page::General
        );
    }

    #[test]
    fn only_pages_with_content_are_shown() {
        assert_eq!(
            visible_pages(RoomKind::Room, false),
            [
                Page::General,
                Page::Members,
                Page::MediaFiles,
                Page::Permissions,
                Page::Packs
            ]
        );
        assert_eq!(
            visible_pages(RoomKind::Space, false),
            [Page::General, Page::Members, Page::Permissions, Page::Packs]
        );
    }

    #[test]
    fn a_direct_chat_offers_general_and_media_only() {
        assert_eq!(
            visible_pages(RoomKind::Direct, false),
            [Page::General, Page::MediaFiles]
        );
        for page in [Page::Members, Page::Permissions] {
            assert!(!page.applies_to(RoomKind::Direct), "{page:?}");
        }
    }

    #[test]
    fn a_page_that_is_not_offered_falls_back_to_general() {
        assert_eq!(
            shown_page(Page::Permissions, RoomKind::Direct, false),
            Page::General
        );
        assert_eq!(
            shown_page(Page::MediaFiles, RoomKind::Space, false),
            Page::General
        );
        assert_eq!(
            shown_page(Page::MediaFiles, RoomKind::Direct, false),
            Page::MediaFiles
        );
        assert_eq!(
            shown_page(Page::Permissions, RoomKind::Room, false),
            Page::Permissions
        );
    }

    #[test]
    fn a_space_is_never_a_direct_chat() {
        assert_eq!(RoomKind::of(false, false), RoomKind::Room);
        assert_eq!(RoomKind::of(true, false), RoomKind::Space);
        assert_eq!(RoomKind::of(false, true), RoomKind::Direct);
        assert_eq!(RoomKind::of(true, true), RoomKind::Space);
    }

    #[test]
    fn pages_have_the_old_names_in_the_old_order() {
        let names: Vec<&str> = Page::ALL.into_iter().map(Page::name).collect();
        assert_eq!(
            names,
            [
                "General",
                "Members",
                "Media & Files",
                "Permissions",
                "Emojis & Stickers",
                "Developer Tools"
            ]
        );
    }

    #[test]
    fn a_space_has_no_media_page() {
        for page in Page::ALL {
            assert!(page.applies_to(RoomKind::Room), "{page:?}");
            assert_eq!(
                page.applies_to(RoomKind::Space),
                page != Page::MediaFiles,
                "{page:?}"
            );
        }
    }

    #[test]
    fn the_sheet_says_what_it_belongs_to() {
        assert_eq!(sheet_label(RoomKind::Room), "Room settings");
        assert_eq!(sheet_label(RoomKind::Space), "Space settings");
        assert_eq!(sheet_label(RoomKind::Direct), "Chat settings");
    }

    #[test]
    fn a_room_keeps_every_part_of_the_general_page() {
        use GeneralPart::*;
        assert_eq!(
            general_parts(RoomKind::Room),
            [
                Profile,
                Notifications,
                JoinRule,
                Encryption,
                History,
                Directory,
                Calls,
                Retention,
                Addresses,
                RoomId,
                Upgrade
            ]
        );
    }

    #[test]
    fn a_space_has_no_messages_or_calls_to_set() {
        use GeneralPart::*;
        assert_eq!(
            general_parts(RoomKind::Space),
            [
                Profile, JoinRule, History, Directory, Addresses, RoomId, Upgrade
            ]
        );
    }

    #[test]
    fn a_direct_chat_shows_the_person_notifications_and_encryption() {
        use GeneralPart::*;
        let parts = general_parts(RoomKind::Direct);
        assert_eq!(
            parts,
            [Partner, Notifications, Encryption, Retention, RoomId]
        );
        for hidden in [Profile, JoinRule, History, Directory, Calls, Addresses] {
            assert!(!parts.contains(&hidden), "{hidden:?}");
        }
    }

    #[test]
    fn parts_with_one_heading_share_it() {
        use GeneralPart::*;
        assert_eq!(Partner.section(), Profile.section());
        for part in [JoinRule, History, Retention, Encryption, Directory, Calls] {
            assert_eq!(part.section(), "Options", "{part:?}");
        }
        assert_eq!(RoomId.section(), "Advanced Options");
        assert_eq!(Upgrade.section(), "Advanced Options");
    }

    #[test]
    fn the_partner_is_named_by_the_first_name_known() {
        let id = "@anton:example.org";
        assert_eq!(
            partner_name(Some("Toni"), Some("Anton"), "Anton", id),
            "Toni"
        );
        assert_eq!(partner_name(None, Some("Anton"), "Room", id), "Anton");
        assert_eq!(partner_name(Some("  "), None, "Anton", id), "Anton");
        assert_eq!(partner_name(None, None, "", id), id);
    }
}
