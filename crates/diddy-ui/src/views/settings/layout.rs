//! Where every setting is on a phone: the pages, the groups on them and their order, and what a
//! phone leaves out. A computer has one long page for each [`Page`]; a phone has short ones that
//! lead to each other. Both draw the same rows (`rows.rs`), so a setting is described once.

use crate::profile_editor_model::EditorTab;
use diddy_audio::AppSound;
use diddy_core::NotifyTarget;
use diddy_core::profile_decor::Slot as DecorSlot;
use diddy_core::settings::{CallDeviceKind, Settings, ThemeMode};
use diddy_i18n::t_mark;

use super::Page;
use super::search::text_matches;
use crate::icons::Icon;
use crate::theme_choice_model::{Slot, uses_custom};

/// A setting that is one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    MatchSystem,
    ReduceMotion,
    Monochrome,
    DmsInSpaces,
    DynamicTitle,
    OnlySpeaking,
    Nameplates,
    ProfileEffects,
    ProfileFrames,
    EmojiFont,
    MessageLayout,
    MessageSpacing,
    ReplySwipe,
    LegacyColor,
    MessageTrust,
    EnterNewline,
    Markdown,
    SpellCheck,
    HideActivity,
    NoAutoLoad,
    EmbedWeb,
    EmbedX,
    EmbedBluesky,
    EmbedMastodon,
    EmbedYouTube,
    EmbedTikTok,
    EmbedInstagram,
    UrlPreview,
    UrlPreviewEncrypted,
    HideMembership,
    HideProfile,
    ShowHidden,
    Hour24,
    DateFormat,
    ShowNotifications,
    NotificationSound,
    NotificationContent,
    Notify(NotifyTarget),
    NoiseSuppression,
    VoiceProcessing,
    NoiseStrength,
    EchoCancellation,
    AutoMicVolume,
    Device(CallDeviceKind),
    CallTrust,
    CallVolumes,
    SoundVolume,
    SyncSettings,
    WelcomeGuide,
    ClearCache,
    ClearPlayback,
    Licenses,
    Report,
    DeveloperTools,
    StartupStats,
    AccessToken,
    TerminalCommand,
    Proxy,
}

impl Setting {
    pub fn title(self) -> &'static str {
        diddy_i18n::text(self.title_key())
    }

    fn title_key(self) -> &'static str {
        match self {
            Self::MatchSystem => t_mark!("Match System Appearance"),
            Self::ReduceMotion => t_mark!("Reduce Motion"),
            Self::Monochrome => t_mark!("Monochrome Mode"),
            Self::DmsInSpaces => t_mark!("Direct Messages in Spaces"),
            Self::DynamicTitle => t_mark!("Dynamic Page Title"),
            Self::OnlySpeaking => t_mark!("Only while speaking"),
            Self::Nameplates => t_mark!("Nameplates"),
            Self::ProfileEffects => t_mark!("Profile effects"),
            Self::ProfileFrames => t_mark!("Profile frames"),
            Self::EmojiFont => t_mark!("Emoji"),
            Self::MessageLayout => t_mark!("Message Layout"),
            Self::MessageSpacing => t_mark!("Message Spacing"),
            Self::ReplySwipe => t_mark!("Swipe to Reply"),
            Self::LegacyColor => t_mark!("Color Names by User ID"),
            Self::MessageTrust | Self::CallTrust => t_mark!("Only verified devices"),
            Self::EnterNewline => t_mark!("Enter Starts a New Line"),
            Self::Markdown => t_mark!("Markdown Formatting"),
            Self::SpellCheck => t_mark!("Spell Checking"),
            Self::HideActivity => t_mark!("Hide My Activity"),
            Self::NoAutoLoad => t_mark!("Don’t Load Media Automatically"),
            Self::EmbedWeb => t_mark!("Other websites (Open Graph)"),
            Self::EmbedX => t_mark!("X via FxTwitter"),
            Self::EmbedBluesky => t_mark!("Bluesky"),
            Self::EmbedMastodon => t_mark!("Mastodon"),
            Self::EmbedYouTube => t_mark!("YouTube"),
            Self::EmbedTikTok => t_mark!("TikTok"),
            Self::EmbedInstagram => t_mark!("Instagram"),
            Self::UrlPreview => t_mark!("Link Previews in Unencrypted Rooms"),
            Self::UrlPreviewEncrypted => t_mark!("Link Previews in Encrypted Rooms"),
            Self::HideMembership => t_mark!("Hide Joins and Leaves"),
            Self::HideProfile => t_mark!("Hide Name and Picture Changes"),
            Self::ShowHidden => t_mark!("Show Hidden Events"),
            Self::Hour24 => t_mark!("24-Hour Time Format"),
            Self::DateFormat => t_mark!("Date Format"),
            Self::ShowNotifications => t_mark!("Desktop Notifications"),
            Self::NotificationSound => t_mark!("Notification Sound"),
            Self::NotificationContent => t_mark!("Notification Content"),
            Self::Notify(target) => match target {
                NotifyTarget::DirectChats => t_mark!("1-to-1 Chats"),
                NotifyTarget::DirectChatsEncrypted => t_mark!("1-to-1 Chats (Encrypted)"),
                NotifyTarget::Rooms => t_mark!("Rooms"),
                NotifyTarget::RoomsEncrypted => t_mark!("Rooms (Encrypted)"),
                NotifyTarget::MentionUserId => t_mark!("Mention User ID"),
                NotifyTarget::ContainsDisplayName => t_mark!("Contains Display Name"),
                NotifyTarget::ContainsUsername => t_mark!("Contains Username"),
                NotifyTarget::MentionRoom => t_mark!("Mention @room"),
                NotifyTarget::ContainsRoom => t_mark!("Contains @room"),
            },
            Self::NoiseSuppression => t_mark!("Noise suppression"),
            Self::VoiceProcessing => t_mark!("Voice processing"),
            Self::NoiseStrength => t_mark!("Noise suppression strength"),
            Self::EchoCancellation => t_mark!("Echo cancellation"),
            Self::AutoMicVolume => t_mark!("Automatic mic volume"),
            Self::Device(kind) => match kind {
                CallDeviceKind::Microphone => t_mark!("Microphone"),
                CallDeviceKind::Speakers => t_mark!("Speakers"),
                CallDeviceKind::Camera => t_mark!("Camera"),
            },
            Self::CallVolumes => t_mark!("Volumes of people"),
            Self::SoundVolume => t_mark!("Sound volume"),
            Self::SyncSettings => t_mark!("Sync settings between devices"),
            Self::WelcomeGuide => t_mark!("Welcome guide"),
            Self::ClearCache => t_mark!("Clear Cache & Reload"),
            Self::ClearPlayback => t_mark!("Clear playback cache"),
            Self::Licenses => t_mark!("Open-source licenses"),
            Self::Report => t_mark!("Diagnostic report"),
            Self::DeveloperTools => t_mark!("Enable Developer Tools"),
            Self::StartupStats => t_mark!("Startup Time & Memory"),
            Self::AccessToken => t_mark!("Access Token"),
            Self::TerminalCommand => t_mark!("Diddy in a terminal"),
            Self::Proxy => t_mark!("Proxy"),
        }
    }

    /// Whether a phone shows it with the other settings as they are.
    pub fn on_a_phone(self, settings: &Settings) -> bool {
        // How to set them is said under the group; the row itself only resets them.
        let nothing_to_reset = self == Self::CallVolumes && settings.call_volumes.is_empty();
        self.applies(settings) && !self.only_on_computers() && !nothing_to_reset
    }

    /// Whether it does anything with the other settings as they are. What does not is not shown.
    pub fn applies(self, settings: &Settings) -> bool {
        match self {
            // The strength only matters while some noise suppression runs.
            Self::NoiseStrength => settings.voice().suppresses_noise(),
            // Voice processing includes both.
            Self::EchoCancellation | Self::AutoMicVolume => !settings.voice_processing,
            Self::StartupStats | Self::AccessToken => settings.developer_tools,
            // A browser decides itself how it connects.
            Self::Proxy => !cfg!(target_family = "wasm"),
            _ => true,
        }
    }

    /// Whether it makes sense only on a computer: a phone has no window title, checks the
    /// spelling with its keyboard and has one clock format for all apps.
    fn only_on_computers(self) -> bool {
        matches!(
            self,
            Self::DynamicTitle | Self::SpellCheck | Self::Hour24 | Self::TerminalCommand
        )
    }
}

/// A page of the settings on a phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Root,
    Profile,
    ProfileEdit(EditorTab),
    ProfileDecor(DecorSlot),
    ProfilePreview,
    Accounts,
    Devices,
    /// A device by its ID.
    Device(String),
    Privacy,
    /// Who gets the keys to messages and calls.
    Trust,
    /// Who can see the Diddy profile.
    ProfileAudience,
    /// Verification, backup and recovery.
    Encryption,
    KeyFiles,
    Blocked,
    /// What Diddy shares and stores.
    Overview,
    /// One of the facts there, by its ID.
    Fact(&'static str),
    Notifications,
    NotifyMessages,
    NotifyMentions,
    Keywords,
    Keyword(String),
    Sounds,
    Sound(AppSound),
    Calls,
    Soundboard,
    Clip(diddy_audio::ClipId),
    Appearance,
    /// The themes, for one appearance of the system while it is followed.
    Themes(Option<Slot>),
    CustomTheme,
    TextSize,
    AppIcon,
    Pictures,
    Chats,
    Previews,
    Emojis,
    OwnPack,
    /// The picture of the own pack that is being edited.
    PackImage,
    FindPacks,
    /// The packs of a room by its ID.
    RoomPacks(String),
    Language,
    Storage,
    Plugins,
    /// A plugin by its ID.
    Plugin(String),
    About,
    Diagnostics,
    Developer,
    /// The options of a setting.
    Choice(Setting),
}

impl Screen {
    pub fn is_profile(&self) -> bool {
        matches!(
            self,
            Self::Profile | Self::ProfileEdit(_) | Self::ProfileDecor(_) | Self::ProfilePreview
        )
    }

    pub fn title(&self) -> &'static str {
        diddy_i18n::text(self.title_key())
    }

    fn title_key(&self) -> &'static str {
        match self {
            Self::Root => t_mark!("Settings"),
            Self::Profile => t_mark!("Profile"),
            Self::ProfileEdit(tab) => tab.phone_title_key(),
            Self::ProfileDecor(slot) => crate::decor_picker_model::picker_title_key(*slot),
            Self::ProfilePreview => t_mark!("Preview"),
            Self::Accounts => t_mark!("Accounts"),
            Self::Devices => t_mark!("Devices"),
            Self::Device(_) => t_mark!("Device"),
            Self::Privacy => t_mark!("Privacy & Security"),
            Self::Trust => t_mark!("Only verified devices"),
            Self::ProfileAudience => t_mark!("Who can see your Diddy profile"),
            Self::Encryption => t_mark!("Encryption & Recovery"),
            Self::KeyFiles => t_mark!("Local Backup"),
            Self::Blocked => t_mark!("Blocked Users"),
            Self::Overview | Self::Fact(_) => t_mark!("What Diddy shares and stores"),
            Self::Notifications => t_mark!("Notifications"),
            Self::NotifyMessages => t_mark!("All Messages"),
            Self::NotifyMentions => t_mark!("Mentions"),
            Self::Keywords => t_mark!("Keywords"),
            Self::Keyword(_) => t_mark!("Keyword"),
            Self::Sounds => t_mark!("Sounds"),
            Self::Sound(sound) => sound_title(*sound),
            Self::Calls => t_mark!("Calls"),
            Self::Soundboard => t_mark!("Soundboard"),
            Self::Clip(_) => t_mark!("Sound"),
            Self::Appearance => t_mark!("Appearance"),
            Self::Themes(None) => t_mark!("Theme"),
            Self::Themes(Some(Slot::Light)) => t_mark!("Light Appearance"),
            Self::Themes(Some(Slot::Dark)) => t_mark!("Dark Appearance"),
            Self::CustomTheme => t_mark!("Custom Theme"),
            Self::TextSize => t_mark!("Text Size"),
            Self::AppIcon => t_mark!("App Icon"),
            Self::Pictures => t_mark!("Animated profile pictures"),
            Self::Chats => t_mark!("Chats"),
            Self::Previews => t_mark!("Link previews"),
            Self::Emojis => t_mark!("Emojis & Stickers"),
            Self::OwnPack => t_mark!("Default Pack"),
            Self::PackImage => t_mark!("Image"),
            Self::FindPacks | Self::RoomPacks(_) => t_mark!("Select Pack"),
            Self::Language => t_mark!("Language"),
            Self::Storage => t_mark!("Storage"),
            Self::Plugins => t_mark!("Plugins"),
            Self::Plugin(_) => t_mark!("Plugin"),
            Self::About => t_mark!("About"),
            Self::Diagnostics => t_mark!("Diagnostics"),
            Self::Developer => t_mark!("Developer Tools"),
            Self::Choice(setting) => setting.title_key(),
        }
    }

    /// The sign of a page of the first list and its colour, as the system's settings have them.
    pub fn sign(&self) -> Option<(Icon, u32)> {
        Some(match self {
            Self::Accounts => (Icon::User, 0x8e8e93),
            Self::Devices => (Icon::Monitor, 0x5856d6),
            Self::Privacy => (Icon::ShieldLock, 0x007aff),
            Self::Notifications => (Icon::Bell, 0xff3b30),
            Self::Sounds => (Icon::VolumeHigh, 0xff2d55),
            Self::Calls => (Icon::VideoCamera, 0x34c759),
            Self::Appearance => (Icon::Sun, 0x32ade6),
            Self::Chats => (Icon::Message, 0x007aff),
            Self::Emojis => (Icon::Smile, 0xff9500),
            Self::Language => (Icon::Globe, 0x5856d6),
            Self::Storage => (Icon::Inbox, 0x8e8e93),
            Self::Plugins => (Icon::Category, 0xaf52de),
            Self::About => (Icon::Info, 0x8e8e93),
            Self::Developer => (Icon::Terminal, 0x636366),
            _ => return None,
        })
    }

    /// Whether the page is about anything with the settings as they are.
    pub fn applies(&self, settings: &Settings) -> bool {
        let follows = settings.theme_mode == ThemeMode::System;
        match self {
            Self::Themes(slot) => slot.is_some() == follows,
            Self::CustomTheme => uses_custom(settings),
            _ => true,
        }
    }

    /// What is on the page, from the top.
    pub fn parts(&self) -> &'static [Part] {
        use Item::{Go, Set};
        use Setting as S;
        const fn group(items: &'static [Item]) -> Group {
            Group {
                title: None,
                items,
                notes: &[],
                hint: None,
            }
        }
        const fn titled(title: &'static str, items: &'static [Item]) -> Group {
            Group {
                title: Some(title),
                items,
                notes: &[],
                hint: None,
            }
        }
        const fn noted(items: &'static [Item], notes: &'static [Setting]) -> Group {
            Group {
                title: None,
                items,
                notes,
                hint: None,
            }
        }
        match self {
            Self::Root => {
                const PARTS: &[Part] = &[
                    Part::Own(Own::Header),
                    Part::Group(group(&[
                        Go(Screen::Accounts),
                        Go(Screen::Devices),
                        Go(Screen::Privacy),
                    ])),
                    Part::Group(group(&[
                        Go(Screen::Notifications),
                        Go(Screen::Sounds),
                        Go(Screen::Calls),
                    ])),
                    Part::Group(group(&[
                        Go(Screen::Appearance),
                        Go(Screen::Chats),
                        Go(Screen::Emojis),
                        Go(Screen::Language),
                    ])),
                    Part::Group(group(&[Go(Screen::Storage), Go(Screen::Plugins)])),
                    Part::Group(group(&[Go(Screen::About), Go(Screen::Developer)])),
                    Part::Own(Own::LogOut),
                ];
                PARTS
            }
            Self::Profile | Self::ProfileEdit(_) | Self::ProfileDecor(_) | Self::ProfilePreview => {
                &[Part::Own(Own::Profile)]
            }
            Self::Accounts => &[Part::Own(Own::Accounts), Part::Own(Own::Address)],
            Self::Devices => {
                const PARTS: &[Part] = &[
                    Part::Own(Own::Devices),
                    Part::Group(noted(&[Set(S::SyncSettings)], &[S::SyncSettings])),
                ];
                PARTS
            }
            Self::Device(_) => &[Part::Own(Own::Device)],
            Self::Privacy => {
                const PARTS: &[Part] = &[
                    Part::Group(titled(
                        t_mark!("Encryption"),
                        &[
                            Go(Screen::Encryption),
                            Go(Screen::Trust),
                            Go(Screen::KeyFiles),
                        ],
                    )),
                    Part::Group(group(&[Go(Screen::ProfileAudience)])),
                    Part::Group(noted(&[Set(S::HideActivity)], &[S::HideActivity])),
                    Part::Group(noted(&[Set(S::Proxy)], &[S::Proxy])),
                    Part::Group(group(&[Go(Screen::Blocked), Go(Screen::Overview)])),
                ];
                PARTS
            }
            Self::Trust => {
                const PARTS: &[Part] = &[
                    Part::Group(Group {
                        title: Some(t_mark!("Messages")),
                        items: &[Set(S::MessageTrust)],
                        notes: &[S::MessageTrust],
                        hint: None,
                    }),
                    Part::Group(Group {
                        title: Some(t_mark!("Calls")),
                        items: &[Set(S::CallTrust)],
                        notes: &[S::CallTrust],
                        hint: None,
                    }),
                ];
                PARTS
            }
            Self::Encryption => &[Part::Own(Own::Security)],
            Self::KeyFiles => &[Part::Own(Own::KeyFiles)],
            Self::Blocked => &[Part::Own(Own::Blocked)],
            Self::Overview => &[Part::Own(Own::Overview)],
            Self::Fact(_) | Self::ProfileAudience => &[Part::Own(Own::Fact)],
            Self::Notifications => {
                const PARTS: &[Part] = &[
                    Part::Own(Own::NotificationsTop),
                    Part::Group(noted(
                        &[
                            Set(S::ShowNotifications),
                            Set(S::NotificationSound),
                            Set(S::NotificationContent),
                        ],
                        &[S::NotificationContent],
                    )),
                    Part::Group(titled(
                        t_mark!("What notifies you"),
                        &[
                            Go(Screen::NotifyMessages),
                            Go(Screen::NotifyMentions),
                            Go(Screen::Keywords),
                        ],
                    )),
                    Part::Own(Own::Email),
                ];
                PARTS
            }
            Self::NotifyMessages => {
                const PARTS: &[Part] = &[
                    Part::Group(titled(
                        t_mark!("Direct Messages"),
                        &[
                            Set(S::Notify(NotifyTarget::DirectChats)),
                            Set(S::Notify(NotifyTarget::DirectChatsEncrypted)),
                        ],
                    )),
                    Part::Group(titled(
                        t_mark!("Rooms"),
                        &[
                            Set(S::Notify(NotifyTarget::Rooms)),
                            Set(S::Notify(NotifyTarget::RoomsEncrypted)),
                        ],
                    )),
                    Part::Own(Own::RoomOverrides),
                ];
                PARTS
            }
            Self::NotifyMentions => {
                const PARTS: &[Part] = &[
                    Part::Group(titled(
                        t_mark!("You"),
                        &[
                            Set(S::Notify(NotifyTarget::MentionUserId)),
                            Set(S::Notify(NotifyTarget::ContainsDisplayName)),
                            Set(S::Notify(NotifyTarget::ContainsUsername)),
                        ],
                    )),
                    Part::Group(titled(
                        t_mark!("Everyone in the room"),
                        &[
                            Set(S::Notify(NotifyTarget::MentionRoom)),
                            Set(S::Notify(NotifyTarget::ContainsRoom)),
                        ],
                    )),
                    Part::Own(Own::NotifyError),
                ];
                PARTS
            }
            Self::Keywords => &[Part::Own(Own::Keywords)],
            Self::Keyword(_) => &[Part::Own(Own::Keyword)],
            Self::Sounds => {
                const PARTS: &[Part] = &[
                    Part::Group(Group {
                        title: Some(t_mark!("Sound volume")),
                        items: &[Set(S::SoundVolume)],
                        notes: &[S::SoundVolume],
                        hint: None,
                    }),
                    Part::Group(titled(
                        t_mark!("Messages"),
                        &[
                            Go(Screen::Sound(AppSound::Message)),
                            Go(Screen::Sound(AppSound::Mention)),
                            Go(Screen::Sound(AppSound::Invitation)),
                        ],
                    )),
                    Part::Group(titled(
                        t_mark!("Calls"),
                        &[
                            Go(Screen::Sound(AppSound::CallRinging)),
                            Go(Screen::Sound(AppSound::CallRingback)),
                            Go(Screen::Sound(AppSound::CallJoin)),
                            Go(Screen::Sound(AppSound::ParticipantJoin)),
                            Go(Screen::Sound(AppSound::ParticipantLeave)),
                            Go(Screen::Sound(AppSound::CallLeave)),
                            Go(Screen::Sound(AppSound::CallDeclined)),
                            Go(Screen::Sound(AppSound::ConnectionLost)),
                        ],
                    )),
                    Part::Group(titled(
                        t_mark!("Your controls"),
                        &[
                            Go(Screen::Sound(AppSound::Mute)),
                            Go(Screen::Sound(AppSound::Unmute)),
                            Go(Screen::Sound(AppSound::Deafen)),
                            Go(Screen::Sound(AppSound::Undeafen)),
                            Go(Screen::Sound(AppSound::CameraOn)),
                            Go(Screen::Sound(AppSound::CameraOff)),
                            Go(Screen::Sound(AppSound::ScreenShareOn)),
                            Go(Screen::Sound(AppSound::ScreenShareOff)),
                            Go(Screen::Sound(AppSound::MicrophoneChanged)),
                        ],
                    )),
                ];
                PARTS
            }
            Self::Sound(_) => &[Part::Own(Own::Sound)],
            Self::Calls => {
                const PARTS: &[Part] = &[
                    Part::Group(Group {
                        title: Some(t_mark!("Microphone, speakers & camera")),
                        items: &[
                            Set(S::Device(CallDeviceKind::Microphone)),
                            Set(S::Device(CallDeviceKind::Speakers)),
                            Set(S::Device(CallDeviceKind::Camera)),
                            Set(S::CallVolumes),
                        ],
                        notes: &[],
                        hint: Some(t_mark!(
                            "Hold a finger on a person in a call to set how loud they are for you, in later calls too."
                        )),
                    }),
                    Part::Group(Group {
                        title: Some(t_mark!("Your voice")),
                        items: &[
                            Set(S::NoiseSuppression),
                            Set(S::NoiseStrength),
                            Set(S::EchoCancellation),
                            Set(S::AutoMicVolume),
                            Set(S::VoiceProcessing),
                        ],
                        notes: &[S::VoiceProcessing],
                        hint: None,
                    }),
                    Part::Group(group(&[Go(Screen::Soundboard)])),
                ];
                PARTS
            }
            Self::Soundboard => &[Part::Own(Own::Soundboard)],
            Self::Clip(_) => &[Part::Own(Own::Clip)],
            Self::Appearance => {
                const PARTS: &[Part] = &[
                    Part::Group(noted(
                        &[
                            Go(Screen::Themes(None)),
                            Go(Screen::Themes(Some(Slot::Light))),
                            Go(Screen::Themes(Some(Slot::Dark))),
                            Go(Screen::CustomTheme),
                            Set(S::MatchSystem),
                        ],
                        &[S::MatchSystem],
                    )),
                    Part::Own(Own::Accent),
                    Part::Group(group(&[Go(Screen::AppIcon), Go(Screen::TextSize)])),
                    Part::Group(noted(
                        &[Go(Screen::Pictures), Set(S::ReduceMotion)],
                        &[S::ReduceMotion],
                    )),
                    Part::Group(noted(&[Set(S::Monochrome)], &[S::Monochrome])),
                ];
                PARTS
            }
            Self::Themes(_) => &[Part::Own(Own::Themes)],
            Self::CustomTheme => &[Part::Own(Own::CustomTheme)],
            Self::TextSize => &[Part::Own(Own::TextSize)],
            Self::AppIcon => &[Part::Own(Own::AppIcons)],
            Self::Pictures => {
                const PARTS: &[Part] = &[
                    Part::Own(Own::PicturePlaces),
                    Part::Group(noted(&[Set(S::OnlySpeaking)], &[S::OnlySpeaking])),
                    Part::Group(titled(
                        t_mark!("From other people"),
                        &[
                            Set(S::Nameplates),
                            Set(S::ProfileEffects),
                            Set(S::ProfileFrames),
                        ],
                    )),
                ];
                PARTS
            }
            Self::Chats => {
                const PARTS: &[Part] = &[
                    Part::Group(titled(
                        t_mark!("Messages"),
                        &[
                            Set(S::MessageLayout),
                            Set(S::MessageSpacing),
                            Set(S::ReplySwipe),
                            Set(S::DateFormat),
                            Set(S::LegacyColor),
                        ],
                    )),
                    Part::Group(Group {
                        title: Some(t_mark!("Writing")),
                        items: &[Set(S::Markdown), Set(S::EnterNewline)],
                        notes: &[S::EnterNewline],
                        hint: None,
                    }),
                    Part::Group(titled(
                        t_mark!("Media & Previews"),
                        &[Set(S::NoAutoLoad), Go(Screen::Previews)],
                    )),
                    Part::Group(titled(
                        t_mark!("Timeline"),
                        &[
                            Set(S::HideMembership),
                            Set(S::HideProfile),
                            Set(S::ShowHidden),
                        ],
                    )),
                    Part::Group(noted(&[Set(S::DmsInSpaces)], &[S::DmsInSpaces])),
                ];
                PARTS
            }
            Self::Previews => {
                const PARTS: &[Part] = &[
                    Part::Group(Group {
                        title: None,
                        items: &[Set(S::UrlPreview), Set(S::UrlPreviewEncrypted)],
                        notes: &[S::UrlPreview, S::UrlPreviewEncrypted],
                        hint: None,
                    }),
                    Part::Group(noted(&[Set(S::EmbedWeb)], &[S::EmbedWeb])),
                    Part::Group(noted(&[Set(S::EmbedX)], &[S::EmbedX])),
                    Part::Group(noted(&[Set(S::EmbedBluesky)], &[S::EmbedBluesky])),
                    Part::Group(noted(&[Set(S::EmbedMastodon)], &[S::EmbedMastodon])),
                    Part::Group(noted(&[Set(S::EmbedYouTube)], &[S::EmbedYouTube])),
                    Part::Group(noted(&[Set(S::EmbedTikTok)], &[S::EmbedTikTok])),
                    Part::Group(noted(&[Set(S::EmbedInstagram)], &[S::EmbedInstagram])),
                ];
                PARTS
            }
            Self::Emojis => {
                const PARTS: &[Part] = &[
                    Part::Own(Own::Packs),
                    Part::Group(noted(&[Set(S::EmojiFont)], &[S::EmojiFont])),
                ];
                PARTS
            }
            Self::OwnPack => &[Part::Own(Own::MyPack)],
            Self::PackImage => &[Part::Own(Own::PackImage)],
            Self::FindPacks => &[Part::Own(Own::FindPacks)],
            Self::RoomPacks(_) => &[Part::Own(Own::RoomPacks)],
            Self::Language => &[Part::Own(Own::Languages), Part::Own(Own::Translate)],
            Self::Storage => {
                const PARTS: &[Part] = &[
                    Part::Group(noted(&[Set(S::ClearPlayback)], &[S::ClearPlayback])),
                    Part::Group(noted(&[Set(S::ClearCache)], &[S::ClearCache])),
                ];
                PARTS
            }
            Self::Plugins => &[Part::Own(Own::Plugins)],
            Self::Plugin(_) => &[Part::Own(Own::Plugin)],
            Self::About => {
                const PARTS: &[Part] = &[
                    Part::Own(Own::About),
                    Part::Group(group(&[
                        Set(S::WelcomeGuide),
                        Go(Screen::Diagnostics),
                        Set(S::Licenses),
                    ])),
                    Part::Own(Own::Credits),
                ];
                PARTS
            }
            Self::Diagnostics => {
                const PARTS: &[Part] = &[Part::Group(noted(&[Set(S::Report)], &[S::Report]))];
                PARTS
            }
            Self::Developer => {
                const PARTS: &[Part] = &[
                    Part::Group(noted(
                        &[
                            Set(S::DeveloperTools),
                            Set(S::StartupStats),
                            Set(S::AccessToken),
                        ],
                        &[S::DeveloperTools],
                    )),
                    Part::Own(Own::AccountData),
                ];
                PARTS
            }
            Self::Choice(_) => &[Part::Own(Own::Choices)],
        }
    }

    /// Other words that find the page, translated as those of [`super::search_index::Entry`].
    fn keywords(&self) -> &'static str {
        match self {
            Self::Profile => {
                t_mark!("avatar picture name colour color banner badge card bio links pronouns")
            }
            Self::Accounts => t_mark!("matrix id email user server switch contact"),
            Self::Devices => t_mark!("sessions this device sign out"),
            Self::Privacy => {
                t_mark!("security keys data share typing read receipts previews block")
            }
            Self::Encryption => t_mark!("verification backup keys security secret storage"),
            Self::Notifications => t_mark!("sound mention keyword push alert lock screen"),
            Self::Sounds => t_mark!("tone ring volume quiet loud"),
            Self::Calls => t_mark!("voice audio sound microphone speaker camera video gain agc"),
            Self::Soundboard => t_mark!("clip myinstants download"),
            Self::Appearance => t_mark!("theme dark light colour color look animation gif"),
            Self::Themes(_) => t_mark!("dark light colour color"),
            Self::TextSize => t_mark!("font zoom larger smaller"),
            Self::AppIcon => t_mark!("home screen"),
            Self::Chats => {
                t_mark!("messages media links time date layout timeline preview markdown")
            }
            Self::Emojis => t_mark!("emoji sticker pack image"),
            Self::Language => t_mark!("sprache langue idioma translation"),
            Self::Storage => t_mark!("cache memory space clear"),
            // Watch together and Games ship with Diddy as plugins.
            Self::Plugins => {
                t_mark!("extension add-on addon slash command watch together youtube games")
            }
            Self::About => t_mark!("version credits source licenses help"),
            Self::Diagnostics => t_mark!("log report bug"),
            Self::Developer => t_mark!("debug account data token json event ram performance"),
            _ => "",
        }
    }

    /// The pages it leads to by itself; not those of a device, a plugin or a keyword.
    fn leads_to(&self) -> impl Iterator<Item = &'static Screen> {
        self.parts()
            .iter()
            .flat_map(|part| match part {
                Part::Group(group) => group.items,
                Part::Own(Own::Header) => &[Item::Go(Screen::Profile)],
                Part::Own(_) => &[],
            })
            .filter_map(|item| match item {
                Item::Go(screen) => Some(screen),
                Item::Set(_) => None,
            })
    }
}

/// The page of a phone for one of a computer, for what opens the settings at some place.
pub fn screen_of(page: Page) -> Screen {
    match page {
        Page::Appearance => Screen::Appearance,
        Page::Chat => Screen::Chats,
        Page::Notifications => Screen::Notifications,
        Page::Calls => Screen::Calls,
        Page::Privacy => Screen::Privacy,
        Page::Profile => Screen::Profile,
        Page::Account => Screen::Accounts,
        Page::Devices => Screen::Devices,
        Page::Emojis => Screen::Emojis,
        Page::Plugins => Screen::Plugins,
        // A phone layout has no keyboard to list the keys of.
        Page::Shortcuts => Screen::About,
        Page::Developer => Screen::Developer,
        Page::About => Screen::About,
    }
}

pub enum Part {
    Group(Group),
    /// Something with a look or a content of its own.
    Own(Own),
}

/// Rows on one card, with grey text over and under it.
pub struct Group {
    pub title: Option<&'static str>,
    pub items: &'static [Item],
    /// The settings that are explained under the card. The others explain themselves.
    pub notes: &'static [Setting],
    /// What else is said under the card.
    pub hint: Option<&'static str>,
}

pub enum Item {
    Set(Setting),
    Go(Screen),
}

/// What is not a group of settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Own {
    Header,
    LogOut,
    Profile,
    Accounts,
    Address,
    Devices,
    Device,
    Security,
    KeyFiles,
    Blocked,
    Overview,
    Fact,
    /// The start of the notifications, for what decides whether any arrive.
    NotificationsTop,
    Email,
    RoomOverrides,
    NotifyError,
    Keywords,
    Keyword,
    Sound,
    Soundboard,
    Clip,
    Themes,
    Accent,
    CustomTheme,
    TextSize,
    AppIcons,
    PicturePlaces,
    Packs,
    MyPack,
    PackImage,
    FindPacks,
    RoomPacks,
    Languages,
    Translate,
    Plugins,
    Plugin,
    About,
    Credits,
    AccountData,
    Choices,
}

impl Own {
    /// What can be looked for in it.
    fn titles(self) -> &'static [&'static str] {
        match self {
            Self::Profile => &[
                t_mark!("Display Name"),
                t_mark!("Display name"),
                t_mark!("Profile Picture"),
                t_mark!("Avatar"),
                t_mark!("Preview"),
                t_mark!("Card"),
                t_mark!("About you"),
                t_mark!("Interests"),
                t_mark!("Activity"),
                t_mark!("Badge library"),
                t_mark!("Create badge"),
                t_mark!("Share your profile with others"),
            ],
            Self::Accounts => &[t_mark!("Add an account or server")],
            Self::Address => &[
                t_mark!("Matrix ID"),
                t_mark!("Contact Information"),
                t_mark!("Email Address"),
            ],
            Self::Devices => &[
                t_mark!("This Device"),
                t_mark!("Other Devices"),
                t_mark!("Device Dashboard"),
            ],
            Self::Security => &[
                t_mark!("Device verification"),
                t_mark!("Verify this session"),
                t_mark!("Cross-signing"),
                t_mark!("Key backup"),
                t_mark!("Recovery"),
                t_mark!("Save your new recovery key"),
            ],
            Self::KeyFiles => &[
                t_mark!("Export Message Keys"),
                t_mark!("Import Message Keys"),
            ],
            Self::Blocked => &[t_mark!("Block User"), t_mark!("Block Messages")],
            Self::Overview => &[
                t_mark!("What others see"),
                t_mark!("What contacts other services"),
                t_mark!("What stays on this device"),
                t_mark!("Call encryption keys"),
                t_mark!("Soundboard downloads"),
                t_mark!("Link previews"),
                t_mark!("Typing & read receipts"),
                t_mark!("Notification content"),
                t_mark!("Local data"),
            ],
            Self::Email => &[t_mark!("Email Notification")],
            Self::RoomOverrides => &[t_mark!("Per-room overrides")],
            Self::Keywords => &[t_mark!("Add Keyword")],
            Self::Soundboard => &[t_mark!("Download synced sounds automatically")],
            Self::Accent => &[t_mark!("Accent color"), t_mark!("Own color")],
            Self::CustomTheme => &[t_mark!("Accent"), t_mark!("Text"), t_mark!("Reset Colors")],
            Self::PicturePlaces => &[t_mark!("Pictures move in")],
            Self::Packs => &[
                t_mark!("Default Pack"),
                t_mark!("Favorite Packs"),
                t_mark!("Select Pack"),
            ],
            Self::Translate => &[t_mark!("Translate Diddy")],
            Self::Plugins => &[
                t_mark!("Installed Plugins"),
                t_mark!("Add Plugin"),
                t_mark!("From a folder"),
                t_mark!("From a zip file"),
            ],
            Self::Credits => &[t_mark!("Credits")],
            Self::AccountData => &[
                t_mark!("Account Data"),
                t_mark!("Event type"),
                t_mark!("Event types"),
                t_mark!("Account Data Types"),
            ],
            _ => &[],
        }
    }
}

pub fn sound_title(sound: AppSound) -> &'static str {
    match sound {
        AppSound::Message | AppSound::Notification => t_mark!("New message"),
        AppSound::Mention => t_mark!("Mention"),
        AppSound::Invitation => t_mark!("Invitation"),
        AppSound::CallRinging => t_mark!("Incoming call"),
        AppSound::CallRingback => t_mark!("Outgoing call"),
        AppSound::CallJoin => t_mark!("You join"),
        AppSound::ParticipantJoin => t_mark!("Someone joins"),
        AppSound::ParticipantLeave => t_mark!("Someone leaves"),
        AppSound::CallLeave => t_mark!("You leave"),
        AppSound::CallDeclined => t_mark!("Call declined"),
        AppSound::ConnectionLost => t_mark!("Connection lost"),
        AppSound::Mute => t_mark!("Microphone off"),
        AppSound::Unmute => t_mark!("Microphone on"),
        AppSound::Deafen => t_mark!("Headphones off"),
        AppSound::Undeafen => t_mark!("Headphones on"),
        AppSound::CameraOn => t_mark!("Camera on"),
        AppSound::CameraOff => t_mark!("Camera off"),
        AppSound::ScreenShareOn => t_mark!("Stream starts"),
        AppSound::ScreenShareOff => t_mark!("Stream ends"),
        AppSound::PushToTalkOn => t_mark!("Push to talk opens"),
        AppSound::PushToTalkOff => t_mark!("Push to talk closes"),
        AppSound::MicrophoneChanged => t_mark!("Microphone changed"),
    }
}

/// Something the search found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub title: &'static str,
    /// The way there after "Settings", the page to open last.
    pub path: Vec<Screen>,
}

impl Found {
    /// The names of the pages on the way, without the one that is found itself.
    pub fn place(&self) -> String {
        let names: Vec<_> = self.path.iter().map(Screen::title).collect();
        let shown = match names.split_last() {
            Some((last, before)) if *last == self.title => before,
            _ => &names[..],
        };
        shown.join(" › ")
    }
}

/// The most results that are shown.
const MOST_FOUND: usize = 30;

/// What `query` finds: pages by their names, settings by theirs, then pages by what else is said
/// about them, each in the order of the pages.
pub fn find(query: &str, settings: &Settings) -> Vec<Found> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let mut found = Results::default();
    look(&Screen::Root, &[], query, settings, &mut found);
    let Results {
        mut pages,
        settings,
        mut related,
    } = found;
    pages.extend(settings);
    related.retain(|found| !pages.iter().any(|other| other.path == found.path));
    pages.extend(related);
    pages.truncate(MOST_FOUND);
    pages
}

#[derive(Default)]
struct Results {
    /// By their own name.
    pages: Vec<Found>,
    settings: Vec<Found>,
    /// Pages by what else is said about them.
    related: Vec<Found>,
}

fn matches(title: &str, query: &str) -> bool {
    text_matches(title, query) || text_matches(diddy_i18n::text(title), query)
}

fn look(screen: &Screen, path: &[Screen], query: &str, settings: &Settings, results: &mut Results) {
    if !path.is_empty() {
        let found = |title| Found {
            title,
            path: path.to_vec(),
        };
        if matches(screen.title_key(), query) {
            results.pages.push(found(screen.title()));
        } else if matches(screen.keywords(), query) {
            results.related.push(found(screen.title()));
        }
    }
    let mut add = |key: &'static str| {
        let title = diddy_i18n::text(key);
        let known = |found: &Found| found.path == path && found.title == title;
        if matches(key, query) && !results.pages.iter().any(known) {
            results.settings.push(Found {
                title,
                path: path.to_vec(),
            });
        }
    };
    for part in screen.parts() {
        match part {
            Part::Group(group) => {
                for item in group.items {
                    if let Item::Set(setting) = item
                        && setting.on_a_phone(settings)
                    {
                        add(setting.title_key());
                    }
                }
            }
            // The first page is where one searches.
            Part::Own(own) if !path.is_empty() => {
                for title in own.titles() {
                    add(title);
                }
            }
            Part::Own(_) => {}
        }
    }
    for next in screen.leads_to().filter(|next| next.applies(settings)) {
        let mut path = path.to_vec();
        path.push(next.clone());
        look(next, &path, query, settings, results);
    }
}

#[cfg(test)]
mod tests {
    use super::super::search_index::INDEX;
    use diddy_core::call_volumes::{MemberVolume, Sound};

    use super::*;

    /// Titles of the search index ([`super::search_index`]) that a phone leaves out: keys, the
    /// window behind the chat, and updates, which an app on a phone gets from its store.
    const COMPUTER_TITLES: [&str; 37] = [
        // Nobody types commands on a phone.
        "Command Line",
        "Diddy in a terminal",
        "Spell Checking",
        "Update checks",
        "Dynamic Page Title",
        "Background",
        "Blur Behind Window",
        "Gradient Background",
        "Gradient Start",
        "Gradient End",
        "Angle",
        "Image, GIF or Video",
        "Video Sound",
        "Volume",
        "Panel Opacity",
        "24-Hour Time Format",
        "Keys also in the background",
        "Push to talk",
        "Input mode",
        "Push-to-talk key",
        "Release delay",
        "Push to talk opens",
        "Push to talk closes",
        "Talking to an agent",
        "Enable Talking to an agent",
        "Mute in the call meanwhile",
        "Share my status with others in the call",
        "Hotkey",
        "Hotkey works like",
        "Also in the background",
        "Detect dictation hotkey",
        "Updates",
        "Check for updates",
        "Latest version",
        "Update channel",
        "Update repository",
        "Log file",
    ];

    /// Whether a phone has the setting with this English title.
    fn on_a_phone(title: &str) -> bool {
        !COMPUTER_TITLES.contains(&title)
    }

    /// Every page the first one leads to, with the way to it.
    fn pages() -> Vec<(Vec<Screen>, Screen)> {
        let mut pages = vec![(Vec::new(), Screen::Root)];
        let mut at = 0;
        while at < pages.len() {
            let (path, screen) = pages[at].clone();
            for next in screen.leads_to() {
                let mut path = path.clone();
                path.push(next.clone());
                pages.push((path, next.clone()));
            }
            at += 1;
        }
        pages
    }

    fn settings_on(screen: &Screen) -> Vec<Setting> {
        screen
            .parts()
            .iter()
            .flat_map(|part| match part {
                Part::Group(group) => group.items,
                Part::Own(_) => &[],
            })
            .filter_map(|item| match item {
                Item::Set(setting) => Some(*setting),
                Item::Go(_) => None,
            })
            .collect()
    }

    /// With everything on that shows further settings.
    fn everything() -> [Settings; 2] {
        let mut follows = Settings {
            developer_tools: true,
            voice_processing: true,
            noise_suppression: true,
            theme_mode: ThemeMode::System,
            ..Settings::default()
        };
        follows.light_theme = "custom".into();
        let quiet = MemberVolume::default().with_level(0.5);
        follows.call_volumes.set("@a:b", Sound::Voice, quiet);
        let fixed = Settings {
            voice_processing: false,
            theme_mode: ThemeMode::Dark,
            theme: "custom".into(),
            ..follows.clone()
        };
        [follows, fixed]
    }

    #[test]
    fn no_setting_of_a_computer_is_lost_on_a_phone() {
        for entry in INDEX.iter().filter(|entry| entry.page != Page::Shortcuts) {
            for title in entry.titles {
                let found = everything().iter().any(|settings| {
                    find(title, settings)
                        .iter()
                        .any(|found| found.title == *title)
                });
                // The names of the pages themselves are others here.
                let is_a_name = [
                    "Chat",
                    "Calls & Audio",
                    "Privacy",
                    "Account",
                    "Display",
                    "Security",
                    "System",
                    "Editor",
                    "Date & Time",
                    "Options",
                    "Diddy",
                    "Encryption",
                    "Timeline",
                    "Media & Previews",
                    "Messages",
                    "Microphone, speakers & camera",
                    "Desktop Notifications",
                ]
                .contains(title);
                if on_a_phone(title) {
                    assert!(found || is_a_name, "{title} is lost");
                } else {
                    assert!(!found, "{title} is for computers");
                }
            }
        }
    }

    #[test]
    fn the_search_index_has_every_setting() {
        let screens = pages();
        let only_computers = [
            Setting::DynamicTitle,
            Setting::SpellCheck,
            Setting::Hour24,
            Setting::TerminalCommand,
        ];
        for setting in screens
            .iter()
            .flat_map(|(_, screen)| settings_on(screen))
            .chain(only_computers)
        {
            let title = setting.title_key();
            assert!(
                INDEX.iter().any(|entry| entry.titles.contains(&title)),
                "the search does not find {title}"
            );
        }
    }

    #[test]
    fn what_only_computers_have_is_on_no_page() {
        for (_, screen) in pages() {
            for setting in settings_on(&screen) {
                assert!(!setting.only_on_computers(), "{setting:?}");
                assert!(on_a_phone(setting.title()), "{setting:?}");
            }
        }
        for setting in [Setting::DynamicTitle, Setting::Hour24] {
            assert!(setting.only_on_computers() && !on_a_phone(setting.title()));
        }
    }

    #[test]
    fn every_setting_and_page_is_in_one_place() {
        let pages = pages();
        for (index, (path, screen)) in pages.iter().enumerate() {
            assert!(
                pages[..index].iter().all(|(_, other)| other != screen),
                "{path:?}"
            );
        }
        let settings: Vec<_> = pages
            .iter()
            .flat_map(|(_, page)| settings_on(page))
            .collect();
        for (index, setting) in settings.iter().enumerate() {
            assert!(!settings[..index].contains(setting), "{setting:?}");
        }
    }

    #[test]
    fn a_page_is_at_most_two_screens_long() {
        for (_, screen) in pages() {
            // A row is 44 points high, a gap with a heading 50; a phone shows 750.
            let height: usize = screen
                .parts()
                .iter()
                .map(|part| match part {
                    Part::Group(group) => 50 + 44 * group.items.len(),
                    Part::Own(_) => 100,
                })
                .sum();
            assert!(height <= 1500, "{screen:?}: {height}");
        }
    }

    #[test]
    fn notes_are_about_what_is_in_their_group() {
        for (_, screen) in pages() {
            for part in screen.parts() {
                let Part::Group(group) = part else { continue };
                for note in group.notes {
                    let there = group
                        .items
                        .iter()
                        .any(|item| matches!(item, Item::Set(setting) if setting == note));
                    assert!(there, "{note:?} on {screen:?}");
                }
            }
        }
    }

    #[test]
    fn the_first_list_has_a_sign_for_every_page() {
        for screen in Screen::Root.leads_to() {
            assert!(
                screen.sign().is_some() || *screen == Screen::Profile,
                "{screen:?}"
            );
        }
    }

    #[test]
    fn the_search_opens_the_page_with_the_setting() {
        let settings = Settings::default();
        let first = |query: &str| find(query, &settings).into_iter().next().unwrap();
        let size = first("text size");
        assert_eq!(size.path, [Screen::Appearance, Screen::TextSize]);
        assert_eq!(size.place(), "Appearance");
        let markdown = first("markdown");
        assert_eq!(markdown.path, [Screen::Chats]);
        assert_eq!(markdown.place(), "Chats");
        // A page before the settings that are also called so, in whatever place.
        assert_eq!(first("sound").path, [Screen::Sounds]);
        // By a word that no setting there has in its name.
        assert_eq!(first("gif").path, [Screen::Appearance]);
        assert!(find("push to talk key", &settings).is_empty());
        assert!(find("  ", &settings).is_empty());
    }

    #[test]
    fn accent_is_under_appearance_even_without_a_custom_theme() {
        for query in ["accent color", "own color"] {
            assert!(
                find(query, &Settings::default())
                    .iter()
                    .any(|hit| hit.path.last() == Some(&Screen::Appearance))
            );
        }
    }

    #[test]
    fn the_themes_follow_the_switch_above_them() {
        let [follows, fixed] = everything();
        assert!(Screen::Themes(Some(Slot::Light)).applies(&follows));
        assert!(!Screen::Themes(None).applies(&follows));
        assert!(Screen::Themes(None).applies(&fixed));
        assert!(!Screen::Themes(Some(Slot::Dark)).applies(&fixed));
        assert!(!Screen::CustomTheme.applies(&Settings::default()));
    }

    #[test]
    fn a_page_of_a_computer_opens_one_of_the_first_list() {
        for entry in &INDEX {
            let screen = screen_of(entry.page);
            assert!(
                Screen::Root.leads_to().any(|page| *page == screen),
                "{screen:?}"
            );
        }
    }
}
