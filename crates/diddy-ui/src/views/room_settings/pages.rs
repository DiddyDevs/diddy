//! The pages of the room settings and which of them the navigation shows.
//!
//! To add a page: give it a module beside `general.rs`, a variant here (or
//! flip its arm in [`Page::is_built`]) and an arm in
//! `RoomSettingsDialog::page_body`.

use crate::icons::Icon;

/// The pages of the previous client, in the order of its navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Members,
    MediaFiles,
    Permissions,
}

impl Page {
    pub const ALL: [Self; 4] = [
        Self::General,
        Self::Members,
        Self::MediaFiles,
        Self::Permissions,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Members => "Members",
            Self::MediaFiles => "Media & Files",
            Self::Permissions => "Permissions",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Setting,
            Self::Members => Icon::User,
            Self::MediaFiles => Icon::Photo,
            Self::Permissions => Icon::Lock,
        }
    }

    /// Whether the page has content yet. The navigation hides the others.
    fn is_built(self) -> bool {
        match self {
            Self::General | Self::MediaFiles | Self::Permissions => true,
            // #253
            Self::Members => false,
        }
    }

    /// Whether the page makes sense there: a space holds rooms, not files.
    fn applies_to(self, is_space: bool) -> bool {
        !(is_space && self == Self::MediaFiles)
    }
}

/// The pages the navigation shows, in order.
pub fn visible_pages(is_space: bool) -> Vec<Page> {
    Page::ALL
        .into_iter()
        .filter(|page| page.is_built() && page.applies_to(is_space))
        .collect()
}

/// What the sheet is called, in the breadcrumb of its pages.
pub fn sheet_label(is_space: bool) -> &'static str {
    if is_space {
        "Space settings"
    } else {
        "Room settings"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_with_content_are_shown() {
        assert_eq!(
            visible_pages(false),
            [Page::General, Page::MediaFiles, Page::Permissions]
        );
        assert_eq!(visible_pages(true), [Page::General, Page::Permissions]);
    }

    #[test]
    fn pages_have_the_old_names_in_the_old_order() {
        let names: Vec<&str> = Page::ALL.into_iter().map(Page::name).collect();
        assert_eq!(
            names,
            ["General", "Members", "Media & Files", "Permissions"]
        );
    }

    #[test]
    fn a_space_has_no_media_page() {
        for page in Page::ALL {
            assert!(page.applies_to(false), "{page:?}");
            assert_eq!(page.applies_to(true), page != Page::MediaFiles, "{page:?}");
        }
    }

    #[test]
    fn the_sheet_says_whether_it_is_a_room_or_a_space() {
        assert_eq!(sheet_label(false), "Room settings");
        assert_eq!(sheet_label(true), "Space settings");
    }
}
