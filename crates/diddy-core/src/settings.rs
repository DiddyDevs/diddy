//! User preferences, stored as `settings.json` in the data directory.
//!
//! The UI applies the theme, text size, sounds and the timeline options; the
//! core enforces the privacy and notification switches.
//!
//! Loading is forward compatible: unknown keys are ignored, missing keys take
//! their defaults, and unknown enum values fall back to the default variant, so
//! a file written by a newer version still loads in an older one.

#[cfg(target_family = "wasm")]
use crate::browser_storage as fs;
use crate::dates;
use diddy_i18n::{t, tc};
use std::collections::{BTreeMap, HashSet};
#[cfg(not(target_family = "wasm"))]
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
pub use diddy_call::NoiseSuppressionLevel;
use diddy_call::VoiceSettings;
use serde::{Deserialize, Deserializer, Serialize};

use crate::call_volumes::CallVolumes;
use crate::membership::MemberSort;
use crate::update::UpdateChannel;

pub const FONT_SCALE_MIN: u16 = 75;
pub const FONT_SCALE_MAX: u16 = 150;
pub const FONT_SCALE_DEFAULT: u16 = 100;
/// Step of the font size buttons, in percent.
pub const FONT_SCALE_STEP: u16 = 5;

/// Clamps a font size in percent to [`FONT_SCALE_MIN`]..=[`FONT_SCALE_MAX`].
pub fn clamp_font_scale(percent: i32) -> u16 {
    percent.clamp(FONT_SCALE_MIN.into(), FONT_SCALE_MAX.into()) as u16
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Light,
    Dark,
    /// Follows the operating system's light or dark appearance. Last, because
    /// `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    System,
}

/// The theme colour, a named preset or the colour in `Settings::own_accent`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    Pink,
    Blue,
    Green,
    Violet,
    Orange,
    Own,
    #[default]
    #[serde(other)]
    Default,
}

impl Accent {
    pub const ALL: [Accent; 7] = [
        Accent::Default,
        Accent::Pink,
        Accent::Blue,
        Accent::Green,
        Accent::Violet,
        Accent::Orange,
        Accent::Own,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageLayout {
    Compact,
    Bubble,
    /// Every message in a bubble: our own on the right, those of the others on
    /// the left.
    Messenger,
    /// Last, because `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    Modern,
}

impl MessageLayout {
    pub const ALL: [MessageLayout; 4] =
        [Self::Modern, Self::Compact, Self::Bubble, Self::Messenger];

    pub fn label(self) -> &'static str {
        match self {
            Self::Modern => tc!("message layout", "Modern"),
            Self::Compact => tc!("message layout", "Compact"),
            Self::Bubble => tc!("message layout", "Bubble"),
            Self::Messenger => tc!("message layout", "Messenger"),
        }
    }
}

/// The skin tone of emoji that come in several.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmojiTone {
    Light,
    MediumLight,
    Medium,
    MediumDark,
    Dark,
    /// Yellow. Last, because `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    Default,
}

/// Which way a finger drags a message to reply to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplySwipe {
    Left,
    Right,
    /// As it suits the message layout. Last, because `serde(other)` must be;
    /// unknown values map here.
    #[default]
    #[serde(other)]
    Automatic,
}

impl ReplySwipe {
    pub const ALL: [ReplySwipe; 3] = [Self::Automatic, Self::Left, Self::Right];

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => tc!("reply swipe", "Automatic"),
            Self::Left => tc!("reply swipe", "To the Left"),
            Self::Right => tc!("reply swipe", "To the Right"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageSpacing {
    None,
    UltraSmall,
    ExtraSmall,
    Normal,
    Large,
    /// Last, because `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    Small,
}

impl MessageSpacing {
    pub const ALL: [MessageSpacing; 6] = [
        Self::None,
        Self::UltraSmall,
        Self::ExtraSmall,
        Self::Small,
        Self::Normal,
        Self::Large,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => tc!("message spacing", "None"),
            Self::UltraSmall => tc!("message spacing", "Ultra Small"),
            Self::ExtraSmall => tc!("message spacing", "Extra Small"),
            Self::Small => tc!("message spacing", "Small"),
            Self::Normal => tc!("message spacing", "Normal"),
            Self::Large => tc!("message spacing", "Large"),
        }
    }

    pub fn pixels(self) -> f32 {
        match self {
            Self::None => 0.,
            Self::UltraSmall => 1.,
            Self::ExtraSmall => 2.,
            Self::Small => 4.,
            Self::Normal => 6.,
            Self::Large => 8.,
        }
    }
}

/// How much of a message a notification shows. Per device: the lock screen
/// and the notification centre belong to the device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationContent {
    /// Sender and room, not the message.
    SenderAndRoom,
    /// Only "New message": no sender, room or account name either.
    Minimal,
    /// Sender, room and the start of the message. Last, because
    /// `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    Full,
}

impl NotificationContent {
    pub const ALL: [NotificationContent; 3] = [Self::Full, Self::SenderAndRoom, Self::Minimal];

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => t!("Full preview"),
            Self::SenderAndRoom => t!("Sender and room"),
            Self::Minimal => t!("\"New message\" only"),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Full => t!("Sender, room and the start of the message."),
            Self::SenderAndRoom => t!("Who wrote and where, but not the message."),
            Self::Minimal => t!("Nothing but \"New message\": no sender, room or account name."),
        }
    }
}

/// What the call does while the user talks to an agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMute {
    Mute,
    FullMute,
    /// Last, because `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    Off,
}

/// Which microphone mode calls start in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    PushToTalk,
    /// Last, because `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    VoiceActivity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallDeviceKind {
    Microphone,
    Speakers,
    Camera,
}

/// Local device IDs. An unset audio device follows the OS default, and an
/// unset camera uses the platform camera backend's default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallDevicePreferences {
    pub microphone: Option<String>,
    pub speakers: Option<String>,
    pub camera: Option<String>,
}

impl CallDevicePreferences {
    pub fn device(&self, kind: CallDeviceKind) -> Option<&str> {
        match kind {
            CallDeviceKind::Microphone => self.microphone.as_deref(),
            CallDeviceKind::Speakers => self.speakers.as_deref(),
            CallDeviceKind::Camera => self.camera.as_deref(),
        }
    }

    pub fn set_device(&mut self, kind: CallDeviceKind, id: Option<String>) {
        match kind {
            CallDeviceKind::Microphone => self.microphone = id,
            CallDeviceKind::Speakers => self.speakers = id,
            CallDeviceKind::Camera => self.camera = id,
        }
    }
}

/// Id of the "Custom" theme: its colours come from `custom_accent`,
/// `custom_background` and `custom_text`.
pub const THEME_CUSTOM: &str = "custom";
pub const OWN_ACCENT_DEFAULT: &str = "#0D9488";
pub const CUSTOM_ACCENT_DEFAULT: &str = "#FF4FA3";
pub const CUSTOM_BACKGROUND_DEFAULT: &str = "#0E0E12";
pub const CUSTOM_TEXT_DEFAULT: &str = "#F2F2F5";
/// Its default gradient: from `#1B0B2E` to `#0B1F3A` at 135°.
pub const GRADIENT_FROM_DEFAULT: &str = "#1B0B2E";
pub const GRADIENT_TO_DEFAULT: &str = "#0B1F3A";
pub const GRADIENT_ANGLE_DEFAULT: u16 = 135;
pub const GRADIENT_ANGLE_MAX: u16 = 360;
/// The angle slider moves in steps of this many degrees.
pub const GRADIENT_ANGLE_STEP: u16 = 5;
/// How opaque the panels are over a background, in percent.
pub const PANEL_OPACITY_MIN: u8 = 30;
pub const PANEL_OPACITY_MAX: u8 = 100;
pub const PANEL_OPACITY_DEFAULT: u8 = 80;
/// Volume of a background video in percent.
pub const BACKGROUND_VOLUME_DEFAULT: u8 = 50;

/// `#RRGGBB` (or `#RGB`, with or without the `#`) as `0xRRGGBB`.
pub fn parse_hex_color(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        6 => u32::from_str_radix(digits, 16).ok(),
        3 => {
            let short = u32::from_str_radix(digits, 16).ok()?;
            let channel = |shift: u32| {
                let nibble = (short >> shift) & 0xf;
                (nibble << 4) | nibble
            };
            Some((channel(8) << 16) | (channel(4) << 8) | channel(0))
        }
        _ => None,
    }
}

/// `0xRRGGBB` as `#RRGGBB`, the form stored in the settings.
pub fn format_hex_color(color: u32) -> String {
    format!("#{:06X}", color & 0xff_ff_ff)
}

/// The stored colour `text`, `fallback` if a hand-edited file holds
/// something that is not a colour.
pub fn stored_color(text: &str, fallback: &str) -> u32 {
    parse_hex_color(text)
        .or_else(|| parse_hex_color(fallback))
        .unwrap_or(0)
}

/// Clamps a gradient angle to 0..=[`GRADIENT_ANGLE_MAX`] degrees.
pub fn clamp_gradient_angle(degrees: i32) -> u16 {
    degrees.clamp(0, GRADIENT_ANGLE_MAX.into()) as u16
}

/// Clamps the width of the room list to
/// [`ROOM_LIST_WIDTH_MIN`]..=[`ROOM_LIST_WIDTH_MAX`].
pub fn clamp_room_list_width(width: i64) -> u16 {
    width.clamp(ROOM_LIST_WIDTH_MIN.into(), ROOM_LIST_WIDTH_MAX.into()) as u16
}

/// Clamps the panel opacity to [`PANEL_OPACITY_MIN`]..=[`PANEL_OPACITY_MAX`].
pub fn clamp_panel_opacity(percent: i32) -> u8 {
    percent.clamp(PANEL_OPACITY_MIN.into(), PANEL_OPACITY_MAX.into()) as u8
}

/// The width of the room list in pixels: narrow enough for a small window,
/// wide enough for long names.
pub const ROOM_LIST_WIDTH_MIN: u16 = 220;
pub const ROOM_LIST_WIDTH_MAX: u16 = 440;
pub const ROOM_LIST_WIDTH_DEFAULT: u16 = 272;

pub const THEME_DARK: &str = "dark";
pub const THEME_LIGHT: &str = "light";
pub const DATE_FORMAT_DEFAULT: &str = "D MMM YYYY";
/// Places where animated profile pictures can play, as stored.
pub const ANIMATED_AVATAR_PLACES: [&str; 5] =
    ["profile-card", "chat", "member-list", "account", "calls"];
/// The app icon of a fresh install: the pink Diddy mark.
pub const APP_ICON_DEFAULT: &str = "pink";
/// The language that follows the operating system.
pub const LANGUAGE_SYSTEM: &str = "system";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `System`: "Match System Appearance" is on and `light_theme` / `dark_theme`
    /// apply. Otherwise `theme` is used, whatever its brightness.
    pub theme_mode: ThemeMode,
    /// The theme used when the system appearance is not followed.
    pub theme: String,
    pub light_theme: String,
    pub dark_theme: String,
    pub accent: Accent,
    /// Last colour chosen in the accent picker, independent of the Custom theme.
    pub own_accent: String,
    /// Text size in percent of the default size ("Text Size").
    #[serde(deserialize_with = "deserialize_font_scale")]
    pub font_scale: u16,
    /// Interface language: `system` or a language code.
    pub language: String,
    /// This device has shown the introductory Matrix tour.
    pub matrix_intro_seen: bool,
    pub monochrome_mode: bool,
    /// Menus, dialogs and switches change without moving, and moving pictures
    /// stand still.
    pub reduce_motion: bool,
    /// Colours of the "Custom" theme as `#RRGGBB`.
    pub custom_accent: String,
    pub custom_background: String,
    pub custom_text: String,
    pub gradient_background: bool,
    /// The two ends of the gradient as `#RRGGBB`, and its angle in degrees.
    pub gradient_from: String,
    pub gradient_to: String,
    #[serde(deserialize_with = "deserialize_gradient_angle")]
    pub gradient_angle: u16,
    /// Image, GIF or video shown behind the app, as a path on this device.
    pub background_file: Option<String>,
    /// A background video plays with sound, at `background_volume` percent.
    pub background_video_sound: bool,
    #[serde(deserialize_with = "deserialize_volume")]
    pub background_volume: u8,
    /// The desktop shows through the window, blurred, where the system can do that.
    pub blur_behind_window: bool,
    /// How opaque the panels are over a gradient, a file or the desktop, in percent.
    #[serde(deserialize_with = "deserialize_panel_opacity")]
    pub panel_opacity: u8,
    /// The window title names the open room and space.
    pub dynamic_page_title: bool,
    /// A collapsible "Direct Messages" section in every space's room list.
    pub direct_messages_in_spaces: bool,
    /// The width of the room list, changed by dragging its edge.
    #[serde(deserialize_with = "deserialize_room_list_width")]
    pub room_list_width: u16,
    /// The members are listed beside every room.
    pub show_members: bool,
    /// "Started in 412 ms · 187 MB RAM" in the window's bottom-right corner,
    /// only while `developer_tools` is on.
    pub show_startup_stats: bool,
    pub folded_categories: BTreeMap<String, Vec<String>>,
    /// Where animated profile pictures play: `profile-card`, `chat`,
    /// `member-list`, `account` and `calls`; elsewhere they stand still.
    pub animated_avatars: Vec<String>,
    /// In calls, pictures move only while the person speaks.
    pub avatars_only_while_speaking: bool,
    pub show_nameplates: bool,
    pub show_profile_effects: bool,
    pub show_profile_frames: bool,
    /// The icon in the Dock, taskbar and tray, by id (see `diddy-ui`'s
    /// `app_icon`). Per device, so not shared between devices.
    pub app_icon: String,

    // Chat
    pub message_layout: MessageLayout,
    pub message_spacing: MessageSpacing,
    pub reply_swipe: ReplySwipe,
    pub legacy_username_color: bool,
    pub hide_membership_events: bool,
    pub hide_profile_events: bool,
    /// Order of the member list within each power level.
    pub member_sort: MemberSort,
    pub show_hidden_events: bool,
    pub media_auto_load: bool,
    pub embeds: crate::link_preview::Embeds,
    pub url_preview: bool,
    pub url_preview_encrypted: bool,
    /// Enter inserts a newline, Ctrl+Enter sends.
    pub enter_for_newline: bool,
    pub markdown_formatting: bool,
    /// Chosen in the emoji picker; also for the `:` menu and typed shortcodes.
    pub emoji_skin_tone: EmojiTone,
    /// Misspelled words in the composer get a red wavy underline.
    pub spell_check: bool,
    /// Off: only "stopped typing" is sent.
    pub send_typing_notifications: bool,
    /// Off: rooms are marked read with a private receipt.
    pub send_read_receipts: bool,
    /// Times on a 24-hour clock instead of `9:05 AM`.
    pub hour24_clock: bool,
    pub date_format: String,

    // Notifications and sounds
    /// Desktop notifications.
    pub show_notifications: bool,
    /// The browser client's hint to turn its notifications on has been answered. Per device.
    pub browser_alerts_asked: bool,
    /// A phone keeps running in the background, so that messages and calls arrive. Per device.
    pub stay_connected: bool,
    /// How much of a message notifications show, in the app too. Per device.
    pub notification_content: NotificationContent,
    /// Play a sound when messages arrive.
    pub notification_sounds: bool,
    /// Ids of the app sounds that are off (`AppSound::id` in diddy-audio).
    pub disabled_sounds: Vec<String>,
    /// How loud app sounds and the soundboard are to us, in percent.
    #[serde(deserialize_with = "deserialize_volume")]
    pub sound_volume: u8,

    // Calls
    /// How loud calls play on this device, in percent.
    #[serde(deserialize_with = "deserialize_volume")]
    pub call_volume: u8,
    pub noise_suppression: bool,
    /// Echo cancellation on its own, also while voice processing is off.
    pub echo_cancellation: bool,
    /// How hard noise suppression works: libwebrtc's, or RNNoise.
    pub noise_suppression_level: NoiseSuppressionLevel,
    pub voice_processing: bool,
    pub automatic_mic_volume: bool,
    /// A screen share sends what the computer plays too, without Diddy's own
    /// sound. Off on a new installation; the last choice made with the switch in
    /// the call's Share menu stays on this device and is not synced.
    pub share_system_sound: bool,
    /// A screen share sends 30 frames a second instead of 15: smooth videos and
    /// games for more work. Like the sound it stays on this device.
    pub share_smooth: bool,
    /// Exchange call media keys only with devices their owner verified, and
    /// only while this one is verified (MSC4153). Off by default: keys go to
    /// and are taken from every device of the people in the call, as in
    /// Element Web and Element Call, so calls with an unverified device work.
    pub call_verified_devices_only: bool,
    /// MSC4153 for messages: room keys go only to devices their owner
    /// verified, and only messages from those are read. The client takes it
    /// when it is built, so a change needs a restart.
    pub message_verified_devices_only: bool,
    pub input_mode: InputMode,
    /// Push-to-talk key as `ctrl+shift+space`; empty while none is set.
    pub push_to_talk_key: String,
    /// How long the microphone stays open after the key is released.
    pub push_to_talk_release_ms: u16,
    /// Separate opt-in so saved dictation preferences never enable the feature.
    pub agent_voice_enabled: bool,
    /// "Talking to an agent": holding the dictation tool's hotkey shows the
    /// user as talking to an agent.
    pub agent_voice_detect: bool,
    pub agent_voice_hotkey: String,
    /// Press to start and stop instead of holding.
    pub agent_voice_toggle: bool,
    /// Reserve the hotkey system-wide.
    pub agent_voice_background: bool,
    pub agent_voice_mute: AgentMute,
    pub agent_voice_show_others: bool,
    /// The soundboard's keys also work while Diddy is in the background.
    pub soundboard_hotkeys_background: bool,
    /// Download the MyInstants sounds that other devices added to the synced
    /// soundboard without being asked. Off by default: it makes this device
    /// contact MyInstants, an outside service, by itself. While off, the list
    /// still syncs and a missing sound is downloaded when the user asks.
    pub soundboard_auto_download: bool,
    /// Watch together's choices from before they became the plugin's settings (#758): read
    /// from an old file only, moved into the plugin's settings once at start (`diddy-ui`),
    /// never written again. The plugin checks the values.
    #[serde(deserialize_with = "lenient", skip_serializing)]
    pub watch_together_sponsorblock: Option<bool>,
    #[serde(deserialize_with = "lenient", skip_serializing)]
    pub watch_together_volume: Option<i64>,
    #[serde(deserialize_with = "lenient", skip_serializing)]
    pub watch_together_muted: Option<bool>,
    #[serde(deserialize_with = "lenient", skip_serializing)]
    pub watch_together_quality: Option<String>,
    pub call_devices: CallDevicePreferences,
    /// How loud people play in calls, on this device.
    #[serde(deserialize_with = "deserialize_call_volumes")]
    pub call_volumes: CallVolumes,
    /// The phone asked last to be camera and microphone of a call (#90);
    /// `None`: all devices are asked.
    pub call_companion_device: Option<String>,

    // Spaces
    /// Spaces with "Auto-Join Rooms" on, each with the rooms auto-join has
    /// seen in it so far (see `space_join::unseen`).
    pub auto_join_spaces: std::collections::BTreeMap<String, Vec<String>>,
    /// Servers the user added to Explore's "Servers" list, as typed.
    pub explore_servers: Vec<String>,

    // Developer and updates
    pub developer_tools: bool,
    pub check_updates_at_start: bool,
    /// Which releases the update check offers. A new install follows its own build: a nightly
    /// build starts on Nightly, a stable one on Stable. Replaces the "include nightly builds"
    /// switch, whose value `parse` carries over.
    pub update_channel: UpdateChannel,
    /// Older files saved Stable even if nobody chose it.
    pub update_channel_explicit: bool,
    /// GitHub `owner/name` that publishes the releases; empty means Diddy's own.
    pub update_repository: String,
    /// The address of the proxy that requests go through, with its password if it has one; empty
    /// for none (see `diddy_proxy`). It belongs to this device's network, so it is not synced.
    pub proxy: String,
    /// The release the user chose not to be offered again.
    pub skipped_update_version: String,
    /// Share theme, layout and similar settings between devices through
    /// account data.
    pub sync_settings: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::default(),
            theme: THEME_DARK.into(),
            light_theme: THEME_LIGHT.into(),
            dark_theme: THEME_DARK.into(),
            accent: Accent::default(),
            own_accent: OWN_ACCENT_DEFAULT.into(),
            font_scale: FONT_SCALE_DEFAULT,
            language: LANGUAGE_SYSTEM.into(),
            matrix_intro_seen: false,
            monochrome_mode: false,
            reduce_motion: false,
            custom_accent: CUSTOM_ACCENT_DEFAULT.into(),
            custom_background: CUSTOM_BACKGROUND_DEFAULT.into(),
            custom_text: CUSTOM_TEXT_DEFAULT.into(),
            gradient_background: false,
            gradient_from: GRADIENT_FROM_DEFAULT.into(),
            gradient_to: GRADIENT_TO_DEFAULT.into(),
            gradient_angle: GRADIENT_ANGLE_DEFAULT,
            background_file: None,
            background_video_sound: false,
            background_volume: BACKGROUND_VOLUME_DEFAULT,
            blur_behind_window: false,
            panel_opacity: PANEL_OPACITY_DEFAULT,
            dynamic_page_title: false,
            direct_messages_in_spaces: false,
            room_list_width: ROOM_LIST_WIDTH_DEFAULT,
            show_members: false,
            show_startup_stats: false,
            folded_categories: BTreeMap::new(),
            animated_avatars: ANIMATED_AVATAR_PLACES
                .iter()
                .map(|p| (*p).to_owned())
                .collect(),
            avatars_only_while_speaking: true,
            show_nameplates: true,
            show_profile_effects: true,
            show_profile_frames: true,
            app_icon: APP_ICON_DEFAULT.into(),
            message_layout: MessageLayout::default(),
            message_spacing: MessageSpacing::default(),
            reply_swipe: ReplySwipe::default(),
            legacy_username_color: false,
            hide_membership_events: false,
            hide_profile_events: true,
            member_sort: MemberSort::default(),
            show_hidden_events: false,
            media_auto_load: true,
            embeds: Default::default(),
            url_preview: true,
            url_preview_encrypted: true,
            enter_for_newline: false,
            markdown_formatting: true,
            emoji_skin_tone: EmojiTone::default(),
            spell_check: true,
            send_typing_notifications: true,
            send_read_receipts: true,
            hour24_clock: false,
            date_format: DATE_FORMAT_DEFAULT.into(),
            show_notifications: true,
            browser_alerts_asked: false,
            stay_connected: true,
            notification_content: NotificationContent::Full,
            notification_sounds: true,
            disabled_sounds: vec!["invitation".into()],
            sound_volume: 100,
            call_volume: 100,
            noise_suppression: true,
            echo_cancellation: true,
            noise_suppression_level: NoiseSuppressionLevel::default(),
            voice_processing: false,
            automatic_mic_volume: true,
            share_system_sound: false,
            share_smooth: false,
            call_verified_devices_only: false,
            message_verified_devices_only: false,
            input_mode: InputMode::default(),
            push_to_talk_key: String::new(),
            push_to_talk_release_ms: 250,
            agent_voice_enabled: false,
            agent_voice_detect: false,
            agent_voice_hotkey: String::new(),
            agent_voice_toggle: false,
            agent_voice_background: false,
            agent_voice_mute: AgentMute::default(),
            agent_voice_show_others: true,
            soundboard_hotkeys_background: false,
            soundboard_auto_download: false,
            watch_together_sponsorblock: None,
            watch_together_volume: None,
            watch_together_muted: None,
            watch_together_quality: None,
            call_devices: CallDevicePreferences::default(),
            call_volumes: CallVolumes::default(),
            call_companion_device: None,
            auto_join_spaces: Default::default(),
            explore_servers: Vec::new(),
            developer_tools: false,
            check_updates_at_start: true,
            update_channel: UpdateChannel::of_build(env!("CARGO_PKG_VERSION")),
            update_channel_explicit: false,
            update_repository: String::new(),
            proxy: String::new(),
            skipped_update_version: String::new(),
            sync_settings: false,
        }
    }
}

impl Settings {
    pub fn choose_update_channel(&mut self, channel: UpdateChannel) {
        self.update_channel = channel;
        self.update_channel_explicit = true;
    }

    /// The microphone processing of Settings → Calls.
    pub fn voice(&self) -> VoiceSettings {
        VoiceSettings {
            voice_processing: self.voice_processing,
            echo_cancellation: self.echo_cancellation,
            noise_suppression: self.noise_suppression,
            noise_suppression_level: self.noise_suppression_level,
            automatic_gain: self.automatic_mic_volume,
        }
    }

    /// Whether "Auto-Join Rooms" is on for `space_id`.
    pub fn auto_joins(&self, space_id: &str) -> bool {
        self.auto_join_spaces.contains_key(space_id)
    }

    /// Turns "Auto-Join Rooms" on or off for `space_id`. Turning it on again
    /// keeps what it has seen; off forgets it.
    pub fn set_auto_join(&mut self, space_id: &str, on: bool) {
        if on {
            self.auto_join_spaces
                .entry(space_id.to_owned())
                .or_default();
        } else {
            self.auto_join_spaces.remove(space_id);
        }
    }

    /// Whether a press of Enter in the composer sends the message. With
    /// "Enter Starts a New Line" Enter makes a new line and only Cmd+Enter (macOS)
    /// or Ctrl+Enter sends; otherwise both send.
    pub fn enter_sends(&self, secondary: bool) -> bool {
        secondary || !self.enter_for_newline
    }

    pub fn sound_enabled(&self, id: &str) -> bool {
        !self.disabled_sounds.iter().any(|sound| sound == id)
    }

    pub fn set_sound_enabled(&mut self, id: &str, enabled: bool) {
        self.disabled_sounds.retain(|sound| sound != id);
        if !enabled {
            self.disabled_sounds.push(id.to_owned());
        }
    }

    /// The room list categories `user_id` folded.
    pub fn folded_categories(&self, user_id: &str) -> HashSet<String> {
        self.folded_categories
            .get(user_id)
            .map(|categories| categories.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Folds or unfolds `category` for `user_id`. An account without folds
    /// leaves no entry behind.
    pub fn set_category_folded(&mut self, user_id: &str, category: &str, folded: bool) {
        let categories = self
            .folded_categories
            .entry(user_id.to_owned())
            .or_default();
        categories.retain(|stored| stored != category);
        if folded {
            categories.push(category.to_owned());
        }
        if categories.is_empty() {
            self.folded_categories.remove(user_id);
        }
    }
}

// Out-of-range sizes from a hand-edited file are clamped instead of rejected.
fn deserialize_font_scale<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    let percent = i32::deserialize(deserializer)?;
    Ok(clamp_font_scale(percent))
}

fn deserialize_gradient_angle<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    Ok(clamp_gradient_angle(
        i64::deserialize(deserializer)?.clamp(0, 1000) as i32,
    ))
}

fn deserialize_room_list_width<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    Ok(clamp_room_list_width(i64::deserialize(deserializer)?))
}

fn deserialize_panel_opacity<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    Ok(clamp_panel_opacity(
        i64::deserialize(deserializer)?.clamp(0, 1000) as i32,
    ))
}

/// A value of the right type, or nothing.
fn lenient<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// Unreadable volumes must not take the other settings with them.
fn deserialize_call_volumes<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<CallVolumes, D::Error> {
    Ok(lenient(deserializer)?.unwrap_or_default())
}

fn deserialize_volume<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    Ok(i64::deserialize(deserializer)?.clamp(0, 100) as u8)
}

/// Missing file means defaults. Corrupt JSON is an error, so the caller can
/// tell the user instead of silently discarding their choices.
pub fn load(path: &Path) -> Result<Settings> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(err) => return Err(err).with_context(|| format!("failed to read {}", path.display())),
    };
    parse(&data).with_context(|| format!("{} is not valid settings", path.display()))
}

/// Reads the JSON text, carrying over what older versions stored: a forced
/// light or dark mode without a theme becomes that theme, the "compact
/// messages" switch becomes the compact message layout and the "include
/// nightly builds" switch becomes the update channel.
pub(crate) fn parse(data: &[u8]) -> Result<Settings> {
    parse_for_build(data, UpdateChannel::of_build(env!("CARGO_PKG_VERSION")))
}

fn parse_for_build(data: &[u8], build: UpdateChannel) -> Result<Settings> {
    let mut value: serde_json::Value = serde_json::from_slice(data)?;
    if let Some(object) = value.as_object_mut() {
        if !object.contains_key("theme") {
            let legacy = match object.get("theme_mode").and_then(|mode| mode.as_str()) {
                Some("light") => Some(THEME_LIGHT),
                Some("dark") => Some(THEME_DARK),
                _ => None,
            };
            if let Some(theme) = legacy {
                object.insert("theme".into(), theme.into());
            }
        }
        if !object.contains_key("update_channel")
            && let Some(include) = object.get("nightly_updates").and_then(|on| on.as_bool())
        {
            let channel = UpdateChannel::from_include_nightly(include);
            object.insert("update_channel".into(), serde_json::to_value(channel)?);
        }
        // The old switch also saved its default (false). After converting it,
        // treat both forms alike. Keep unknown future channels on the safe fallback.
        let explicit = object
            .get("update_channel_explicit")
            .and_then(|v| v.as_bool());
        let stored = object.get("update_channel");
        if stored.is_none() || (explicit != Some(true) && stored.is_some_and(|v| v == "stable")) {
            object.insert("update_channel".into(), serde_json::to_value(build)?);
        }
        let compact = object.get("compact_layout").and_then(|on| on.as_bool());
        if compact == Some(true) && !object.contains_key("message_layout") {
            object.insert("message_layout".into(), "compact".into());
        }
    }
    Ok(serde_json::from_value(value)?)
}

/// Writes atomically, like the session file, so a crash never leaves a
/// half-written settings file behind.
pub fn save(path: &Path, settings: &Settings) -> Result<()> {
    crate::private_file::write(path, serde_json::to_vec_pretty(settings)?)?;
    Ok(())
}

/// `pattern` with the tokens of the previous client filled in; the names of
/// months and weekdays are those of the interface language. The default, which
/// nobody chose for its punctuation, is written as the language writes it.
pub fn format_date(pattern: &str, year: i32, month: u32, day: u32, weekday: u32) -> String {
    if pattern == DATE_FORMAT_DEFAULT {
        return dates::short_date(year, month, day);
    }
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '['
            && let Some(end) = chars[i + 1..].iter().position(|c| *c == ']')
        {
            out.extend(&chars[i + 1..i + 1 + end]);
            i += end + 2;
            continue;
        }
        if matches!(c, 'Y' | 'M' | 'D' | 'd') {
            let run = chars[i..].iter().take_while(|x| **x == c).count();
            let text = match (c, run) {
                ('Y', 2) => Some(format!("{:02}", year.rem_euclid(100))),
                ('Y', 4) => Some(format!("{year:04}")),
                ('M', 1) => Some(month.to_string()),
                ('M', 2) => Some(format!("{month:02}")),
                ('M', 3) => Some(dates::short_month_name(month).to_owned()),
                ('M', 4) => Some(dates::month_name(month).to_owned()),
                ('D', 1) => Some(day.to_string()),
                ('D', 2) => Some(format!("{day:02}")),
                ('d', 1) => Some((weekday % 7).to_string()),
                ('d', 2) => Some(dates::two_letter_weekday_name(weekday).to_owned()),
                ('d', 3) => Some(dates::short_weekday_name(weekday).to_owned()),
                ('d', 4) => Some(dates::weekday_name(weekday).to_owned()),
                _ => None,
            };
            match text {
                Some(text) => {
                    out.push_str(&text);
                    i += run;
                }
                // A run that is no token (`YYY`): keep the letters.
                None => {
                    out.extend(&chars[i..i + run]);
                    i += run;
                }
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::random_string;

    #[test]
    fn agent_voice_requires_explicit_opt_in() {
        let saved: Settings = serde_json::from_str(r#"{"agent_voice_detect":true}"#).unwrap();
        assert!(!saved.agent_voice_enabled);
        assert!(!Settings::default().agent_voice_enabled);
    }

    #[test]
    fn calls_exchange_keys_with_unverified_devices_unless_turned_off() {
        assert!(!Settings::default().call_verified_devices_only);
        // Settings saved before the switch existed take the default.
        let saved: Settings = serde_json::from_str(r#"{"share_system_sound":false}"#).unwrap();
        assert!(!saved.call_verified_devices_only);
        let on: Settings = serde_json::from_str(r#"{"call_verified_devices_only":true}"#).unwrap();
        assert!(on.call_verified_devices_only);
        assert!(!saved.message_verified_devices_only);
        let on: Settings =
            serde_json::from_str(r#"{"message_verified_devices_only":true}"#).unwrap();
        assert!(on.message_verified_devices_only);
    }

    #[test]
    fn the_system_sound_is_not_shared_until_the_switch_is_turned_on() {
        // A new installation does not send the computer's sound.
        assert!(!Settings::default().share_system_sound);
        // The last choice is kept: the file stores every field.
        let on: Settings = serde_json::from_str(r#"{"share_system_sound":true}"#).unwrap();
        assert!(on.share_system_sound);
        let json = serde_json::to_value(&on).unwrap();
        assert_eq!(json["share_system_sound"], serde_json::json!(true));
        let off = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(off["share_system_sound"], serde_json::json!(false));
    }

    #[test]
    fn synced_sounds_are_not_downloaded_by_themselves_unless_turned_on() {
        assert!(!Settings::default().soundboard_auto_download);
        // Settings saved before the switch existed stay off.
        let saved: Settings =
            serde_json::from_str(r#"{"soundboard_hotkeys_background":true}"#).unwrap();
        assert!(!saved.soundboard_auto_download);
        let on: Settings = serde_json::from_str(r#"{"soundboard_auto_download":true}"#).unwrap();
        assert!(on.soundboard_auto_download);
    }

    #[test]
    fn encrypted_room_previews_default_on_and_an_explicit_off_is_kept() {
        assert!(Settings::default().url_preview_encrypted);
        // Settings saved before the switch existed get the default.
        let old: Settings = serde_json::from_str(r#"{"url_preview":true}"#).unwrap();
        assert!(old.url_preview_encrypted);
        let off: Settings = serde_json::from_str(r#"{"url_preview_encrypted":false}"#).unwrap();
        assert!(!off.url_preview_encrypted);
        let round: Settings = serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
        assert!(!round.url_preview_encrypted);
    }

    #[test]
    fn the_call_switches_make_the_voice_settings() {
        let mut settings = Settings::default();
        assert_eq!(settings.voice(), VoiceSettings::default());
        settings.voice_processing = true;
        settings.noise_suppression = false;
        settings.echo_cancellation = false;
        settings.noise_suppression_level = NoiseSuppressionLevel::Strong;
        settings.automatic_mic_volume = false;
        assert_eq!(
            settings.voice(),
            VoiceSettings {
                voice_processing: true,
                echo_cancellation: false,
                noise_suppression: false,
                noise_suppression_level: NoiseSuppressionLevel::Strong,
                automatic_gain: false,
            }
        );
    }

    #[test]
    fn echo_cancellation_defaults_on_for_settings_saved_before_it_existed() {
        assert!(Settings::default().echo_cancellation);
        let old: Settings = serde_json::from_str(r#"{"noise_suppression":false}"#).unwrap();
        assert!(old.echo_cancellation);
        assert!(old.voice().processing().echo_cancellation);
        let off: Settings = serde_json::from_str(r#"{"echo_cancellation":false}"#).unwrap();
        assert!(!off.echo_cancellation);
    }

    #[test]
    fn the_noise_suppression_level_defaults_to_standard_and_survives_unknown_values() {
        let old: Settings = serde_json::from_str(r#"{"noise_suppression":true}"#).unwrap();
        assert_eq!(old.noise_suppression_level, NoiseSuppressionLevel::Standard);
        let strong: Settings =
            serde_json::from_str(r#"{"noise_suppression_level":"strong"}"#).unwrap();
        assert_eq!(
            strong.noise_suppression_level,
            NoiseSuppressionLevel::Strong
        );
        let newer: Settings =
            serde_json::from_str(r#"{"noise_suppression_level":"extreme"}"#).unwrap();
        assert_eq!(
            newer.noise_suppression_level,
            NoiseSuppressionLevel::Standard
        );
        let round: Settings =
            serde_json::from_str(&serde_json::to_string(&strong).unwrap()).unwrap();
        assert_eq!(round.noise_suppression_level, NoiseSuppressionLevel::Strong);
    }

    #[test]
    fn enter_for_newline_leaves_sending_to_the_modifier() {
        let mut settings = Settings::default();
        assert!(settings.enter_sends(false));
        assert!(settings.enter_sends(true));
        settings.enter_for_newline = true;
        assert!(!settings.enter_sends(false));
        assert!(settings.enter_sends(true));
    }

    #[test]
    fn dates_follow_the_previous_clients_tokens() {
        // Thursday 10 December 2026.
        let f = |pattern: &str| format_date(pattern, 2026, 12, 10, 4);
        assert_eq!(f("D MMM YYYY"), "10 Dec 2026");
        assert_eq!(f("DD/MM/YYYY"), "10/12/2026");
        assert_eq!(f("MM/DD/YYYY"), "12/10/2026");
        assert_eq!(f("YYYY-MM-DD"), "2026-12-10");
        assert_eq!(f("dddd, D MMMM YY"), "Thursday, 10 December 26");
        assert_eq!(f("ddd dd d"), "Thu Th 4");
        assert_eq!(f("[Day] D"), "Day 10");
        assert_eq!(format_date("D.M.", 2026, 3, 5, 4), "5.3.");
    }

    #[test]
    fn sounds_are_switched_by_id() {
        let mut settings = Settings::default();
        assert!(settings.sound_enabled("message"));
        settings.set_sound_enabled("message", false);
        settings.set_sound_enabled("message", false);
        assert_eq!(settings.disabled_sounds, ["invitation", "message"]);
        settings.set_sound_enabled("invitation", true);
        assert_eq!(settings.disabled_sounds, ["message"]);
    }

    #[test]
    fn folds_are_kept_per_account() {
        let mut settings = Settings::default();
        settings.set_category_folded("@a:x", "home|room", true);
        settings.set_category_folded("@a:x", "!s|!sub", true);
        settings.set_category_folded("@b:x", "home|favourite", true);
        // Folding twice stores it once.
        settings.set_category_folded("@a:x", "home|room", true);
        assert_eq!(
            settings.folded_categories("@a:x"),
            HashSet::from(["home|room".to_owned(), "!s|!sub".to_owned()])
        );
        assert_eq!(
            settings.folded_categories("@b:x"),
            HashSet::from(["home|favourite".to_owned()])
        );
        assert!(settings.folded_categories("@c:x").is_empty());
        settings.set_category_folded("@b:x", "home|favourite", false);
        assert!(!settings.folded_categories.contains_key("@b:x"));
        settings.set_category_folded("@a:x", "home|room", false);
        assert_eq!(
            settings.folded_categories("@a:x"),
            HashSet::from(["!s|!sub".to_owned()])
        );
    }

    fn temp_path() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("diddy-settings-{}", random_string(8)));
        dir.join("settings.json")
    }

    #[test]
    fn defaults_match_the_documented_values() {
        let settings = Settings::default();
        assert_eq!(settings.theme_mode, ThemeMode::System);
        assert_eq!(settings.accent, Accent::Default);
        assert_eq!(settings.font_scale, 100);
        assert_eq!(settings.message_layout, MessageLayout::Modern);
        assert_eq!(settings.message_spacing, MessageSpacing::Small);
        assert_eq!(settings.date_format, "D MMM YYYY");
        assert!(!settings.sound_enabled("invitation"));
        assert!(settings.send_typing_notifications);
        assert!(settings.send_read_receipts);
        assert!(settings.show_notifications);
        assert_eq!(settings.notification_content, NotificationContent::Full);
        assert!(!settings.show_startup_stats);
        assert_eq!(settings.app_icon, APP_ICON_DEFAULT);
    }

    #[test]
    fn notification_content_defaults_to_full_and_ignores_unknown_values() {
        let read = |json: &str| parse(json.as_bytes()).unwrap().notification_content;
        assert_eq!(read("{}"), NotificationContent::Full);
        assert_eq!(
            read(r#"{"notification_content":"minimal"}"#),
            NotificationContent::Minimal
        );
        assert_eq!(
            read(r#"{"notification_content":"sender_and_room"}"#),
            NotificationContent::SenderAndRoom
        );
        assert_eq!(
            read(r#"{"notification_content":"future"}"#),
            NotificationContent::Full
        );
    }

    #[test]
    fn an_unknown_skin_tone_is_the_default_one() {
        let read = |json: &str| parse(json.as_bytes()).unwrap().emoji_skin_tone;
        assert_eq!(read("{}"), EmojiTone::Default);
        assert_eq!(
            read(r#"{"emoji_skin_tone":"medium_dark"}"#),
            EmojiTone::MediumDark
        );
        assert_eq!(read(r#"{"emoji_skin_tone":"future"}"#), EmojiTone::Default);
    }

    #[test]
    fn an_older_settings_file_gets_the_default_app_icon() {
        let settings: Settings = serde_json::from_str(r#"{"theme": "light"}"#).unwrap();
        assert_eq!(settings.app_icon, "pink");
        let chosen: Settings = serde_json::from_str(r#"{"app_icon": "blue"}"#).unwrap();
        assert_eq!(chosen.app_icon, "blue");
    }

    #[test]
    fn missing_file_loads_defaults() {
        let path = temp_path();
        assert_eq!(load(&path).unwrap(), Settings::default());
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = temp_path();
        let settings = Settings {
            matrix_intro_seen: true,
            theme_mode: ThemeMode::Dark,
            accent: Accent::Violet,
            font_scale: 120,
            message_layout: MessageLayout::Bubble,
            message_spacing: MessageSpacing::Large,
            reply_swipe: ReplySwipe::Right,
            theme: "butter".into(),
            date_format: "YYYY-MM-DD".into(),
            send_typing_notifications: false,
            send_read_receipts: false,
            hour24_clock: true,
            show_notifications: false,
            notification_content: NotificationContent::SenderAndRoom,
            call_devices: CallDevicePreferences {
                microphone: Some("USB Microphone".into()),
                speakers: Some("Headphones".into()),
                camera: Some("v4l2|63616d657261".into()),
            },
            animated_avatars: vec!["chat".into()],
            disabled_sounds: vec!["message".into()],
            sound_volume: 35,
            call_volume: 60,
            input_mode: InputMode::PushToTalk,
            push_to_talk_key: "ctrl+shift+space".into(),
            agent_voice_mute: AgentMute::FullMute,
            background_file: Some("/pictures/wall.png".into()),
            custom_accent: "#12AB34".into(),
            gradient_angle: 45,
            blur_behind_window: true,
            panel_opacity: 55,
            background_video_sound: true,
            check_updates_at_start: false,
            update_repository: "owner/fork".into(),
            skipped_update_version: "1.5.1".into(),
            folded_categories: BTreeMap::from([(
                "@a:x".to_owned(),
                vec!["home|room".to_owned(), "!s|!sub".to_owned()],
            )]),
            ..Settings::default()
        };
        save(&path, &settings).unwrap();
        assert_eq!(load(&path).unwrap(), settings);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn colours_are_read_in_short_and_long_form() {
        assert_eq!(parse_hex_color("#FF4FA3"), Some(0xff4fa3));
        assert_eq!(parse_hex_color("ff4fa3"), Some(0xff4fa3));
        assert_eq!(parse_hex_color("  #0e0e12 "), Some(0x0e0e12));
        assert_eq!(parse_hex_color("#f0a"), Some(0xff00aa));
        for bad in [
            "", "#", "#12345", "#1234567", "#gggggg", "#+12345", "#+12", "red", "#ÄÄÄ",
        ] {
            assert_eq!(parse_hex_color(bad), None, "{bad:?}");
        }
        assert_eq!(format_hex_color(0x0e0e12), "#0E0E12");
        assert_eq!(format_hex_color(0xff4fa3), "#FF4FA3");
        assert_eq!(stored_color("nonsense", CUSTOM_TEXT_DEFAULT), 0xf2f2f5);
        assert_eq!(stored_color("#112233", CUSTOM_TEXT_DEFAULT), 0x112233);
    }

    #[test]
    fn the_defaults_are_valid_colours() {
        let settings = Settings::default();
        for text in [
            &settings.custom_accent,
            &settings.custom_background,
            &settings.custom_text,
            &settings.gradient_from,
            &settings.gradient_to,
        ] {
            assert!(parse_hex_color(text).is_some(), "{text}");
        }
    }

    #[test]
    fn the_room_list_width_is_clamped_and_stays_on_this_device() {
        assert_eq!(clamp_room_list_width(-5), ROOM_LIST_WIDTH_MIN);
        assert_eq!(clamp_room_list_width(300), 300);
        let width = |json: &str| parse(json.as_bytes()).unwrap().room_list_width;
        assert_eq!(width(r#"{"room_list_width":9000}"#), ROOM_LIST_WIDTH_MAX);
        assert_eq!(width("{}"), ROOM_LIST_WIDTH_DEFAULT);
        assert!(!crate::settings_sync::is_synced("room_list_width"));
    }

    #[test]
    fn background_values_out_of_range_are_clamped() {
        assert_eq!(clamp_gradient_angle(-5), 0);
        assert_eq!(clamp_gradient_angle(400), GRADIENT_ANGLE_MAX);
        assert_eq!(clamp_panel_opacity(0), PANEL_OPACITY_MIN);
        assert_eq!(clamp_panel_opacity(1000), PANEL_OPACITY_MAX);
        let settings: Settings = serde_json::from_str(
            r#"{"gradient_angle":9000,"panel_opacity":3,"background_volume":250}"#,
        )
        .unwrap();
        assert_eq!(settings.gradient_angle, GRADIENT_ANGLE_MAX);
        assert_eq!(settings.panel_opacity, PANEL_OPACITY_MIN);
        assert_eq!(settings.background_volume, 100);
    }

    #[test]
    fn a_volume_out_of_range_is_clamped() {
        for (stored, volume) in [(-3, 0), (40, 40), (250, 100)] {
            let json = format!(r#"{{"sound_volume":{stored},"call_volume":{stored}}}"#);
            let settings: Settings = serde_json::from_str(&json).unwrap();
            assert_eq!(
                (settings.sound_volume, settings.call_volume),
                (volume, volume)
            );
        }
    }

    #[test]
    fn old_watch_together_choices_are_read_but_never_written() {
        let old: Settings = serde_json::from_str(
            r#"{"watch_together_sponsorblock":true,"watch_together_volume":400,"watch_together_muted":"x","watch_together_quality":"hd720"}"#,
        )
        .unwrap();
        assert_eq!(old.watch_together_sponsorblock, Some(true));
        assert_eq!(old.watch_together_volume, Some(400));
        assert_eq!(old.watch_together_muted, None, "not a bool");
        assert_eq!(old.watch_together_quality.as_deref(), Some("hd720"));
        let written = serde_json::to_string(&old).unwrap();
        assert!(!written.contains("watch_together"), "{written}");
        assert_eq!(Settings::default().watch_together_volume, None);
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let settings: Settings =
            serde_json::from_str(r#"{"theme_mode":"light","from_the_future":{"a":1}}"#).unwrap();
        assert_eq!(settings.theme_mode, ThemeMode::Light);
        assert_eq!(settings.accent, Accent::Default);
    }

    #[test]
    fn call_device_preferences_accept_missing_and_future_fields() {
        let settings: Settings = serde_json::from_str(
            r#"{"call_devices":{"camera":"camera-id","future_device":"future-id"}}"#,
        )
        .unwrap();
        assert_eq!(settings.call_devices.microphone, None);
        assert_eq!(settings.call_devices.speakers, None);
        assert_eq!(settings.call_devices.camera.as_deref(), Some("camera-id"));
    }

    #[test]
    fn missing_keys_take_defaults() {
        let settings: Settings = serde_json::from_str(r#"{"font_scale":110}"#).unwrap();
        assert_eq!(settings.font_scale, 110);
        assert_eq!(
            settings,
            Settings {
                font_scale: 110,
                ..Settings::default()
            }
        );
        assert_eq!(
            serde_json::from_str::<Settings>("{}").unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn unknown_enum_values_fall_back_to_default() {
        let settings: Settings =
            serde_json::from_str(r#"{"theme_mode":"sepia","accent":"teal"}"#).unwrap();
        assert_eq!(settings.theme_mode, ThemeMode::System);
        assert_eq!(settings.accent, Accent::Default);
    }

    #[test]
    fn font_scale_is_clamped() {
        for (input, expected) in [
            (500, 150),
            (151, 150),
            (10, 75),
            (-5, 75),
            (90, 90),
            (100, 100),
        ] {
            let settings: Settings =
                serde_json::from_str(&format!(r#"{{"font_scale":{input}}}"#)).unwrap();
            assert_eq!(settings.font_scale, expected, "input {input}");
        }
        assert_eq!(clamp_font_scale(i32::MAX), FONT_SCALE_MAX);
        assert_eq!(clamp_font_scale(i32::MIN), FONT_SCALE_MIN);
    }

    #[test]
    fn a_forced_mode_of_an_older_version_keeps_its_look() {
        let settings = parse(br#"{"theme_mode":"light"}"#).unwrap();
        assert_eq!(settings.theme, "light");
        let settings = parse(br#"{"theme_mode":"dark","theme":"butter"}"#).unwrap();
        assert_eq!(settings.theme, "butter");
        assert_eq!(parse(b"{}").unwrap().theme, "dark");
    }

    /// `settings.json` exactly as the previous version wrote it.
    const WRITTEN_BEFORE_THE_REDESIGN: &str = r#"{
        "theme_mode": "light",
        "accent": "violet",
        "font_scale": 115,
        "compact_layout": true,
        "send_typing_notifications": false,
        "send_read_receipts": true,
        "hour24_clock": true,
        "show_notifications": false,
        "call_devices": { "microphone": "mic", "speakers": null, "camera": "cam" }
    }"#;

    #[test]
    fn an_existing_settings_file_keeps_every_choice() {
        let settings = parse(WRITTEN_BEFORE_THE_REDESIGN.as_bytes()).unwrap();
        assert_eq!(
            settings,
            Settings {
                theme_mode: ThemeMode::Light,
                theme: THEME_LIGHT.into(),
                accent: Accent::Violet,
                font_scale: 115,
                message_layout: MessageLayout::Compact,
                send_typing_notifications: false,
                send_read_receipts: true,
                hour24_clock: true,
                show_notifications: false,
                call_devices: CallDevicePreferences {
                    microphone: Some("mic".into()),
                    speakers: None,
                    camera: Some("cam".into()),
                },
                ..Settings::default()
            }
        );
    }

    /// An older version has to read what this one writes: the keys it knows
    /// keep their names and shapes.
    #[test]
    fn older_versions_find_their_keys_unchanged() {
        let before: serde_json::Value = serde_json::from_str(WRITTEN_BEFORE_THE_REDESIGN).unwrap();
        let settings = parse(WRITTEN_BEFORE_THE_REDESIGN.as_bytes()).unwrap();
        let after = serde_json::to_value(&settings).unwrap();
        for (key, value) in before.as_object().unwrap() {
            // Replaced by `message_layout`.
            if key != "compact_layout" {
                assert_eq!(&after[key], value, "{key}");
            }
        }
    }

    #[test]
    fn nightly_replaces_saved_stable_defaults_but_keeps_a_deliberate_choice() {
        use UpdateChannel::{Nightly, Stable};

        let build = UpdateChannel::of_build("0.1.0-nightly42");
        for old in [
            r#"{}"#,
            r#"{"nightly_updates":false}"#,
            r#"{"update_channel":"stable"}"#,
        ] {
            let stable = parse_for_build(old.as_bytes(), Stable).unwrap();
            assert_eq!(stable.update_channel, Stable);
            let saved = serde_json::to_vec(&stable).unwrap();
            for data in [old.as_bytes(), &saved] {
                let mut settings = parse_for_build(data, build).unwrap();
                assert_eq!(settings.update_channel, Nightly);
                settings.choose_update_channel(Stable);
                let saved = serde_json::to_vec(&settings).unwrap();
                assert_eq!(
                    parse_for_build(&saved, build).unwrap().update_channel,
                    Stable
                );
            }
        }
    }

    #[test]
    fn the_nightly_switch_becomes_the_update_channel() {
        let channel = |json: &str| {
            parse_for_build(json.as_bytes(), UpdateChannel::Stable)
                .unwrap()
                .update_channel
        };
        assert_eq!(
            channel(r#"{"nightly_updates":true}"#),
            UpdateChannel::Nightly
        );
        assert_eq!(
            channel(r#"{"nightly_updates":false}"#),
            UpdateChannel::Stable
        );
        // A chosen channel wins over the leftover of the old switch.
        assert_eq!(
            channel(r#"{"nightly_updates":true,"update_channel":"stable"}"#),
            UpdateChannel::Stable
        );
        assert_eq!(
            channel(r#"{"nightly_updates":false,"update_channel":"nightly"}"#),
            UpdateChannel::Nightly
        );
        // Nothing stored: the channel of the installed build.
        assert_eq!(
            parse(b"{}").unwrap().update_channel,
            UpdateChannel::of_build(env!("CARGO_PKG_VERSION"))
        );
        // A value of a newer version falls back to the careful channel.
        assert_eq!(
            channel(r#"{"update_channel":"weekly"}"#),
            UpdateChannel::Stable
        );
        let saved = serde_json::to_value(Settings::default()).unwrap();
        assert!(saved.get("nightly_updates").is_none());
    }

    #[test]
    fn every_message_layout_is_kept_and_reaches_the_other_devices() {
        for layout in MessageLayout::ALL {
            let chosen = Settings {
                message_layout: layout,
                ..Settings::default()
            };
            let stored = serde_json::to_vec(&chosen).unwrap();
            assert_eq!(parse(&stored).unwrap().message_layout, layout);
            let shared = crate::settings_sync::synced_values(&chosen);
            let there = crate::settings_sync::apply_values(&Settings::default(), &shared);
            assert_eq!(there.message_layout, layout);
        }
    }

    #[test]
    fn the_old_compact_switch_does_not_override_a_chosen_layout() {
        let settings = parse(br#"{"compact_layout":true,"message_layout":"bubble"}"#).unwrap();
        assert_eq!(settings.message_layout, MessageLayout::Bubble);
        let settings = parse(br#"{"compact_layout":false}"#).unwrap();
        assert_eq!(settings.message_layout, MessageLayout::Modern);
    }

    #[test]
    fn auto_join_keeps_what_it_saw_until_turned_off() {
        let mut settings = Settings::default();
        assert!(!settings.auto_joins("!space"));
        settings.set_auto_join("!space", true);
        assert!(settings.auto_joins("!space"));
        settings
            .auto_join_spaces
            .insert("!space".into(), vec!["!room".into()]);
        settings.set_auto_join("!space", true);
        assert_eq!(settings.auto_join_spaces["!space"], ["!room"]);
        settings.set_auto_join("!space", false);
        assert!(!settings.auto_joins("!space"));
    }

    #[test]
    fn corrupt_file_is_an_error() {
        let path = temp_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ not json").unwrap();
        assert!(load(&path).is_err());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
