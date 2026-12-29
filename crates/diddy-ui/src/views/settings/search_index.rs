use super::Page;

use diddy_i18n::t_mark;

pub struct Entry {
    pub page: Page,
    /// Extra words that find the page, besides those of its titles. A translation need not match
    /// word for word: it lists what people type in that language, also the second half of a
    /// compound, since only the start of a word is found.
    pub keywords: &'static str,
    /// Titles of the settings on the page, shown under it while searching.
    pub titles: &'static [&'static str],
}

/// Settings of planned features that 0.1.0 hides ([`crate::planned_ui`]),
/// which the search must not name.
const PLANNED_TITLES: [&str; 0] = [];

/// Whether the search may name the setting `title`: not one of a planned
/// feature that is hidden (`show_planned` is
/// [`crate::planned_ui::SHOW_PLANNED_FEATURES`]).
pub fn title_shown(title: &str, show_planned: bool) -> bool {
    show_planned || !PLANNED_TITLES.contains(&title)
}

pub const INDEX: [Entry; 12] = [
    Entry {
        page: Page::Chat,
        keywords: t_mark!(
            "language editor messages media links privacy time date layout timeline preview encryption keys verified unverified verification cross-signing msc4153 trust"
        ),
        titles: &[
            t_mark!("Chat"),
            t_mark!("Messages"),
            t_mark!("Message Layout"),
            t_mark!("Message Spacing"),
            t_mark!("Color Names by User ID"),
            t_mark!("Encryption"),
            t_mark!("Only verified devices"),
            t_mark!("Timeline"),
            t_mark!("Hide Joins and Leaves"),
            t_mark!("Hide Name and Picture Changes"),
            t_mark!("Show Hidden Events"),
            t_mark!("Media & Previews"),
            t_mark!("Don’t Load Media Automatically"),
            t_mark!("Url Preview"),
            t_mark!("Link Previews in Encrypted Rooms"),
            t_mark!("Editor"),
            t_mark!("Enter Starts a New Line"),
            t_mark!("Markdown Formatting"),
            t_mark!("Hide My Activity"),
            t_mark!("Date & Time"),
            t_mark!("24-Hour Time Format"),
            t_mark!("Date Format"),
        ],
    },
    Entry {
        page: Page::Calls,
        keywords: t_mark!(
            "call voice audio sound microphone encryption keys verified unverified verification cross-signing msc4153 trust quiet loud gain agc agent dictation video camera webcam ptt push to talk voice activity hold key soundboard clip myinstants download automatically not downloaded"
        ),
        titles: &[
            t_mark!("Calls & Audio"),
            t_mark!("Calls"),
            t_mark!("Microphone, speakers & camera"),
            t_mark!("Microphone"),
            t_mark!("Speakers"),
            t_mark!("Encryption"),
            t_mark!("Noise suppression"),
            t_mark!("Echo cancellation"),
            t_mark!("Noise suppression strength"),
            t_mark!("Voice processing"),
            t_mark!("Automatic mic volume"),
            t_mark!("Only verified devices"),
            t_mark!("Camera"),
            t_mark!("Keys also in the background"),
            t_mark!("Download synced sounds automatically"),
            t_mark!("Volumes of people"),
            t_mark!("Push to talk"),
            t_mark!("Input mode"),
            t_mark!("Push-to-talk key"),
            t_mark!("Release delay"),
            t_mark!("Soundboard"),
            t_mark!("Sounds"),
            t_mark!("Sound volume"),
            t_mark!("New message"),
            t_mark!("Mention"),
            t_mark!("Invitation"),
            t_mark!("Incoming call"),
            t_mark!("Outgoing call"),
            t_mark!("You join"),
            t_mark!("Someone joins"),
            t_mark!("Someone leaves"),
            t_mark!("You leave"),
            t_mark!("Call declined"),
            t_mark!("Microphone off"),
            t_mark!("Microphone on"),
            t_mark!("Headphones off"),
            t_mark!("Headphones on"),
            t_mark!("Camera on"),
            t_mark!("Camera off"),
            t_mark!("Stream starts"),
            t_mark!("Stream ends"),
            t_mark!("Microphone changed"),
            t_mark!("Push to talk opens"),
            t_mark!("Push to talk closes"),
            t_mark!("Connection lost"),
            t_mark!("Talking to an agent"),
            t_mark!("Enable Talking to an agent"),
            t_mark!("Mute in the call meanwhile"),
            t_mark!("Share my status with others in the call"),
            t_mark!("Hotkey"),
            t_mark!("Hotkey works like"),
            t_mark!("Also in the background"),
            t_mark!("Detect dictation hotkey"),
        ],
    },
    Entry {
        page: Page::Appearance,
        keywords: t_mark!(
            "theme dark light colour color font emoji app icon dock taskbar tray wallpaper animation animated gif language sprache langue idioma translate translation startup ram memory performance"
        ),
        titles: &[
            t_mark!("Language"),
            t_mark!("Translate Diddy"),
            t_mark!("Theme"),
            t_mark!("Match System Appearance"),
            t_mark!("Light Appearance"),
            t_mark!("Dark Appearance"),
            t_mark!("Accent color"),
            t_mark!("Own color"),
            t_mark!("Custom Theme"),
            t_mark!("Accent"),
            t_mark!("Text"),
            t_mark!("Reset Colors"),
            t_mark!("Background"),
            t_mark!("Gradient Background"),
            t_mark!("Gradient Start"),
            t_mark!("Gradient End"),
            t_mark!("Angle"),
            t_mark!("Image, GIF or Video"),
            t_mark!("Video Sound"),
            t_mark!("Volume"),
            t_mark!("Panel Opacity"),
            t_mark!("Display"),
            t_mark!("Text Size"),
            t_mark!("Reduce Motion"),
            t_mark!("Monochrome Mode"),
            t_mark!("Dynamic Page Title"),
            t_mark!("Direct Messages in Spaces"),
            t_mark!("Emoji"),
            t_mark!("App Icon"),
            t_mark!("Animated profile pictures"),
            t_mark!("Pictures move in"),
            t_mark!("Only while speaking"),
            t_mark!("Nameplates"),
            t_mark!("Profile effects"),
            t_mark!("Profile frames"),
        ],
    },
    Entry {
        page: Page::Privacy,
        keywords: t_mark!(
            "data share storage typing read receipts link previews notification content update checks diagnostics local data cache logs"
        ),
        titles: &[
            t_mark!("Privacy"),
            t_mark!("What Diddy shares and stores"),
            t_mark!("What others see"),
            t_mark!("What contacts other services"),
            t_mark!("What stays on this device"),
            t_mark!("Call encryption keys"),
            t_mark!("Soundboard downloads"),
            t_mark!("Link previews"),
            t_mark!("Typing & read receipts"),
            t_mark!("Notification content"),
            t_mark!("Update checks"),
            t_mark!("Diagnostics"),
            t_mark!("Local data"),
            t_mark!("Profile visibility"),
        ],
    },
    Entry {
        page: Page::Notifications,
        keywords: t_mark!("sound mention keyword push alert"),
        titles: &[
            t_mark!("Notifications"),
            t_mark!("System"),
            t_mark!("Desktop Notifications"),
            t_mark!("Notification Content"),
            t_mark!("Notification Sound"),
            t_mark!("Email Notification"),
            t_mark!("All Messages"),
            t_mark!("1-to-1 Chats"),
            t_mark!("1-to-1 Chats (Encrypted)"),
            t_mark!("Rooms"),
            t_mark!("Rooms (Encrypted)"),
            t_mark!("Per-room overrides"),
            t_mark!("Mentions"),
            t_mark!("Mention User ID"),
            t_mark!("Contains Display Name"),
            t_mark!("Contains Username"),
            t_mark!("Mention @room"),
            t_mark!("Contains @room"),
            t_mark!("Keywords"),
            t_mark!("Add Keyword"),
            t_mark!("Block Messages"),
            t_mark!("Blocked Users"),
        ],
    },
    Entry {
        page: Page::Profile,
        keywords: t_mark!(
            "avatar picture name colour color banner badge card bio links pronouns facts location age education work job hobbies"
        ),
        titles: &[
            t_mark!("Preview"),
            t_mark!("Display name"),
            t_mark!("Card"),
            t_mark!("Avatar"),
            t_mark!("About"),
            t_mark!("About you"),
            t_mark!("Interests"),
            t_mark!("Activity"),
            t_mark!("Badge library"),
            t_mark!("Create badge"),
            t_mark!("Share your profile with others"),
        ],
    },
    Entry {
        page: Page::Account,
        keywords: t_mark!("matrix id email password contact ignored users"),
        titles: &[
            t_mark!("Account"),
            t_mark!("Accounts"),
            t_mark!("Add an account or server"),
            t_mark!("Profile"),
            t_mark!("Display Name"),
            t_mark!("Profile Picture"),
            t_mark!("Matrix ID"),
            t_mark!("Contact Information"),
            t_mark!("Email Address"),
            t_mark!("Blocked Users"),
            t_mark!("Block User"),
        ],
    },
    Entry {
        page: Page::Devices,
        keywords: t_mark!(
            "sessions verification encryption backup keys security recovery secret storage"
        ),
        titles: &[
            t_mark!("Devices"),
            t_mark!("Security"),
            t_mark!("Encryption & Recovery"),
            t_mark!("Device verification"),
            t_mark!("Verify this session"),
            t_mark!("Cross-signing"),
            t_mark!("Key backup"),
            t_mark!("Recovery"),
            t_mark!("Save your new recovery key"),
            t_mark!("This Device"),
            t_mark!("Device Dashboard"),
            t_mark!("Other Devices"),
            t_mark!("Local Backup"),
            t_mark!("Export Message Keys"),
            t_mark!("Import Message Keys"),
        ],
    },
    Entry {
        page: Page::Emojis,
        keywords: t_mark!("emoji sticker pack image"),
        titles: &[
            t_mark!("Emojis & Stickers"),
            t_mark!("Default Pack"),
            t_mark!("Favorite Packs"),
            t_mark!("Select Pack"),
        ],
    },
    Entry {
        page: Page::Plugins,
        // Watch together and Games ship with Diddy as plugins; they are found here.
        keywords: t_mark!(
            "plugin extension add-on addon webassembly wasm slash command watch together youtube video sponsorblock sponsor games play poker last card blackjack roulette"
        ),
        titles: &[
            t_mark!("Plugins"),
            t_mark!("Installed Plugins"),
            t_mark!("Add Plugin"),
            t_mark!("From a folder"),
            t_mark!("From a zip file"),
        ],
    },
    Entry {
        page: Page::Developer,
        keywords: t_mark!("debug account data developer token json event editor ram performance"),
        titles: &[
            t_mark!("Developer Tools"),
            t_mark!("Enable Developer Tools"),
            t_mark!("Startup Time & Memory"),
            t_mark!("Access Token"),
            t_mark!("Account Data"),
            t_mark!("Event type"),
            t_mark!("Event types"),
            t_mark!("Account Data Types"),
            t_mark!("Options"),
        ],
    },
    Entry {
        page: Page::About,
        keywords: t_mark!(
            "version cache reload credits source sync devices licenses third-party notices log diagnostic report privacy redact update channel stable nightly"
        ),
        titles: &[
            t_mark!("About"),
            t_mark!("Diddy"),
            t_mark!("Welcome guide"),
            t_mark!("Sync settings between devices"),
            t_mark!("Updates"),
            t_mark!("Check for updates"),
            t_mark!("Latest version"),
            t_mark!("Update channel"),
            t_mark!("Update repository"),
            t_mark!("Options"),
            t_mark!("Clear Cache & Reload"),
            t_mark!("Clear playback cache"),
            t_mark!("Diagnostics"),
            t_mark!("Log file"),
            t_mark!("Diagnostic report"),
            t_mark!("Open-source licenses"),
            t_mark!("Credits"),
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planned_features_leave_the_settings_until_shown() {
        assert!(title_shown("Translate Diddy", false));
        assert!(title_shown("Language", false));
        // Every hidden title is one the index lists, so none is a typo.
        for title in PLANNED_TITLES {
            assert!(INDEX.iter().any(|entry| entry.titles.contains(&title)));
        }
    }
}
