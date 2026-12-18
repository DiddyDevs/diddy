//! What the settings search finds, after the previous client's
//! `settingsSearch.ts`: every page lists the titles of its settings so that
//! "noise suppression" or "time format" lead to the right page.

use super::Page;

pub struct Entry {
    pub page: Page,
    /// Extra words that find the page.
    pub keywords: &'static str,
    /// Titles of the settings on the page, shown under it while searching.
    pub titles: &'static [&'static str],
}

/// Settings of planned features that 0.1.0 hides ([`crate::planned_ui`]),
/// which the search must not name.
const PLANNED_TITLES: [&str; 1] = ["Translate Diddy"];

/// Whether `page` is in the settings: not one of a planned feature that is
/// hidden (`show_planned` is [`crate::planned_ui::SHOW_PLANNED_FEATURES`]).
pub fn page_shown(page: Page, show_planned: bool) -> bool {
    show_planned || page != Page::Plugins
}

/// Whether the search may name the setting `title`, as [`page_shown`].
pub fn title_shown(title: &str, show_planned: bool) -> bool {
    show_planned || !PLANNED_TITLES.contains(&title)
}

pub const INDEX: [Entry; 12] = [
    Entry {
        page: Page::Chat,
        keywords: "language editor messages media links privacy time date layout timeline preview",
        titles: &[
            "Chat",
            "Messages",
            "Message Layout",
            "Message Spacing",
            "Legacy Username Color",
            "Timeline",
            "Hide Membership Change",
            "Hide Profile Change",
            "Show Hidden Events",
            "Media & Previews",
            "Disable Media Auto Load",
            "Url Preview",
            "Url Preview in Encrypted Room",
            "Editor",
            "ENTER for Newline",
            "Markdown Formatting",
            "Hide Typing & Read Receipts",
            "Date & Time",
            "24-Hour Time Format",
            "Date Format",
        ],
    },
    Entry {
        page: Page::Calls,
        keywords: "call voice audio sound microphone encryption keys verified unverified verification cross-signing msc4153 trust quiet loud gain agc agent dictation watch together video camera webcam ptt push to talk voice activity hold key soundboard clip myinstants download automatically not downloaded",
        titles: &[
            "Calls & Audio",
            "Calls",
            "Noise suppression",
            "Echo cancellation",
            "Noise suppression strength",
            "Voice processing",
            "Automatic mic volume",
            "Only verified devices",
            "Camera",
            "Volumes of people",
            "Push to talk",
            "Input mode",
            "Push-to-talk key",
            "Release delay",
            "Soundboard",
            "Sounds",
            "Sound volume",
            "New message",
            "Mention",
            "Invitation",
            "Incoming call",
            "Outgoing call",
            "Microphone changed",
            "Push to talk opens",
            "Push to talk closes",
            "Connection lost",
            "Talking to an agent",
            "Mute in the call meanwhile",
            "Share my status with others in the call",
            "Hotkey",
            "Hotkey works like",
            "Also in the background",
            "Detect dictation hotkey",
            "Watch together",
            "Skip segments with SponsorBlock",
        ],
    },
    Entry {
        page: Page::Appearance,
        keywords: "theme dark light colour color font emoji app icon dock taskbar tray wallpaper animation animated gif language sprache langue idioma translate translation startup ram memory performance",
        titles: &[
            "Language",
            "Translate Diddy",
            "Theme",
            "Match System Appearance",
            "Light Appearance",
            "Dark Appearance",
            "Custom Theme",
            "Accent",
            "Text",
            "Reset Colors",
            "Background",
            "Gradient Background",
            "Gradient Start",
            "Gradient End",
            "Angle",
            "Image, GIF or Video",
            "Video Sound",
            "Volume",
            "Panel Opacity",
            "Display",
            "Page Zoom",
            "Monochrome Mode",
            "Dynamic Page Title",
            "Direct Messages in Spaces",
            "Startup Time & Memory",
            "Emoji",
            "App Icon",
            "Animated profile pictures",
            "Pictures move in",
            "Only while speaking",
            "Nameplates",
            "Profile effects",
            "Profile frames",
        ],
    },
    Entry {
        page: Page::Privacy,
        keywords: "data share storage typing read receipts link previews notification content update checks diagnostics local data cache logs",
        titles: &[
            "Privacy",
            "What Diddy shares and stores",
            "Link previews",
            "Typing & read receipts",
            "Notification content",
            "Update checks",
            "Diagnostics",
            "Local data",
            "Profile visibility",
        ],
    },
    Entry {
        page: Page::Notifications,
        keywords: "sound mention keyword push alert",
        titles: &[
            "Notifications",
            "System",
            "Desktop Notifications",
            "Notification Content",
            "Notification Sound",
            "Email Notification",
            "All Messages",
            "1-to-1 Chats",
            "1-to-1 Chats (Encrypted)",
            "Rooms",
            "Rooms (Encrypted)",
            "Per-room overrides",
            "Mentions",
            "Mention User ID",
            "Contains Display Name",
            "Contains Username",
            "Mention @room",
            "Contains @room",
            "Keywords",
            "Add Keyword",
            "Block Messages",
        ],
    },
    Entry {
        page: Page::Profile,
        keywords: "avatar picture name colour color banner badge card bio links pronouns",
        titles: &[
            "Preview",
            "Display name",
            "Card",
            "Avatar",
            "About",
            "Badge library",
            "Create badge",
            "Share your profile with others",
        ],
    },
    Entry {
        page: Page::Account,
        keywords: "matrix id email password contact ignored users",
        titles: &[
            "Account",
            "Accounts",
            "Add an account or server",
            "Profile",
            "Display Name",
            "Profile Picture",
            "Matrix ID",
            "Contact Information",
            "Email Address",
            "Blocked Users",
            "Block User",
        ],
    },
    Entry {
        page: Page::Devices,
        keywords: "sessions verification encryption backup keys security recovery secret storage",
        titles: &[
            "Devices",
            "Security",
            "Encryption & Recovery",
            "Device verification",
            "Verify this session",
            "Cross-signing",
            "Key backup",
            "Recovery",
            "Save your new recovery key",
            "This Device",
            "Other Devices",
            "Local Backup",
            "Export Messages Data",
            "Import Messages Data",
        ],
    },
    Entry {
        page: Page::Emojis,
        keywords: "emoji sticker pack image",
        titles: &[
            "Emojis & Stickers",
            "Default Pack",
            "Favorite Packs",
            "Select Pack",
        ],
    },
    Entry {
        page: Page::Plugins,
        keywords: "plugin widget extension add-on addon weather web page",
        titles: &[
            "Plugins",
            "Add Plugin",
            "Built-in Plugins",
            "Without Hosting",
        ],
    },
    Entry {
        page: Page::Developer,
        keywords: "debug account data developer token json event editor",
        titles: &[
            "Developer Tools",
            "Enable Developer Tools",
            "Access Token",
            "Account Data",
            "Account Data Types",
            "Options",
        ],
    },
    Entry {
        page: Page::About,
        keywords: "version cache reload credits source sync devices licenses third-party notices log diagnostic report privacy redact update channel stable nightly",
        titles: &[
            "About",
            "Diddy",
            "Welcome guide",
            "Sync settings between devices",
            "Updates",
            "Check for updates",
            "Update channel",
            "Update repository",
            "Options",
            "Clear Cache & Reload",
            "Clear playback cache",
            "Diagnostics",
            "Log file",
            "Diagnostic report",
            "Open-source licenses",
            "Credits",
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planned_features_leave_the_settings_until_shown() {
        assert!(!page_shown(Page::Plugins, false));
        assert!(page_shown(Page::Plugins, true));
        assert!(page_shown(Page::Calls, false));
        // Watch together is in (#89): its settings are found.
        assert!(title_shown("Skip segments with SponsorBlock", false));
        assert!(title_shown("Watch together", false));
        assert!(!title_shown("Translate Diddy", false));
        assert!(title_shown("Translate Diddy", true));
        assert!(title_shown("Language", false));
        // Every hidden title is one the index lists, so none is a typo.
        for title in PLANNED_TITLES {
            assert!(INDEX.iter().any(|entry| entry.titles.contains(&title)));
        }
    }
}
