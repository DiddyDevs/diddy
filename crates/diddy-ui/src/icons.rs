//! One entry per icon. The optional suffix names a separate filled SVG.

macro_rules! icons {
    ($($(#[$attr:meta])* $icon:ident => $path:literal $(, $suffix:literal)?;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($(#[$attr])* $icon,)*
        }

        impl Icon {
            /// Asset path to hand to `gpui::svg().path(..)`.
            pub const fn path(self) -> &'static str {
                match self { $(Self::$icon => concat!("icons/", $path, ".svg"),)* }
            }

            /// The filled variant, used for active states.
            pub const fn path_filled(self) -> &'static str {
                match self { $(Self::$icon => concat!("icons/", $path, $($suffix,)? ".svg"),)* }
            }
        }

        pub(crate) const ICON_FILES: &[(&str, &[u8])] = &[
            $(
                (Icon::$icon.path(), include_bytes!(concat!("../../../assets/icons/", $path, ".svg"))),
                $((Icon::$icon.path_filled(), include_bytes!(concat!("../../../assets/icons/", $path, $suffix, ".svg"))),)?
            )*
        ];
    };
}

icons! {
    Alphabet => "diddy/alphabet", "-filled";
    AlphabetUnderline => "folds/alphabet-underline", "-filled";
    ArrowBottom => "diddy/arrow-bottom", "-filled";
    ArrowGoLeft => "diddy/arrow-go-left", "-filled";
    ArrowGoRight => "diddy/arrow-go-right", "-filled";
    ArrowGoRightCross => "folds/arrow-go-right-cross", "-filled";
    ArrowGoRightPlus => "folds/arrow-go-right-plus", "-filled";
    ArrowLeft => "diddy/arrow-left", "-filled";
    ArrowRight => "diddy/arrow-right", "-filled";
    ArrowTop => "diddy/arrow-top", "-filled";
    /// The way back in the bars of a phone, as bold as the system's.
    Back => "diddy/back";
    Ball => "diddy/ball", "-filled";
    Bell => "diddy/bell", "-filled";
    BellMute => "diddy/bell-mute", "-filled";
    BellPing => "diddy/bell-ping", "-filled";
    BellRing => "diddy/bell-ring", "-filled";
    BlockCode => "folds/block-code", "-filled";
    BlockQuote => "folds/block-quote", "-filled";
    Bold => "folds/bold", "-filled";
    Bookmark => "diddy/bookmark", "-filled";
    Bulb => "diddy/bulb", "-filled";
    Category => "diddy/category", "-filled";
    Check => "diddy/check", "-filled";
    CheckTwice => "diddy/check-twice", "-filled";
    ChevronBottom => "diddy/chevron-bottom", "-filled";
    ChevronLeft => "diddy/chevron-left", "-filled";
    ChevronRight => "diddy/chevron-right", "-filled";
    ChevronTop => "diddy/chevron-top", "-filled";
    Clock => "diddy/clock", "-filled";
    Code => "diddy/code", "-filled";
    Cross => "diddy/cross", "-filled";
    Cup => "diddy/cup", "-filled";
    Delete => "diddy/delete", "-filled";
    Dice => "diddy/dice", "-filled";
    Download => "diddy/download", "-filled";
    Explore => "diddy/explore", "-filled";
    External => "diddy/external", "-filled";
    Eye => "diddy/eye", "-filled";
    EyeBlind => "diddy/eye-blind", "-filled";
    File => "diddy/file", "-filled";
    Filter => "diddy/filter", "-filled";
    Flag => "diddy/flag", "-filled";
    Fullscreen => "diddy/fullscreen", "-filled";
    FullscreenExit => "diddy/fullscreen-exit", "-filled";
    Globe => "diddy/globe", "-filled";
    Hash => "diddy/hash", "-filled";
    HashGlobe => "diddy/hash-globe", "-filled";
    HashLock => "diddy/hash-lock", "-filled";
    Heading1 => "folds/heading1", "-filled";
    Heading2 => "folds/heading2", "-filled";
    Heading3 => "folds/heading3", "-filled";
    Headphone => "diddy/headphone", "-filled";
    HeadphoneMute => "diddy/headphone-mute", "-filled";
    Heart => "diddy/heart", "-filled";
    Home => "diddy/home", "-filled";
    HorizontalDots => "diddy/horizontal-dots", "-filled";
    Inbox => "diddy/inbox", "-filled";
    Info => "diddy/info", "-filled";
    Italic => "folds/italic", "-filled";
    Leaf => "diddy/leaf", "-filled";
    Link => "diddy/link", "-filled";
    Lock => "diddy/lock", "-filled";
    Mail => "diddy/mail", "-filled";
    Markdown => "folds/markdown", "-filled";
    Mention => "diddy/mention", "-filled";
    Message => "diddy/message", "-filled";
    MessageUnread => "folds/message-unread", "-filled";
    Mic => "diddy/mic", "-filled";
    MicMute => "diddy/mic-mute", "-filled";
    Minus => "diddy/minus", "-filled";
    Monitor => "diddy/monitor", "-filled";
    NoEntry => "folds/no-entry", "-filled";
    OrderList => "folds/order-list", "-filled";
    Pause => "diddy/pause", "-filled";
    Peace => "diddy/peace", "-filled";
    Pencil => "diddy/pencil", "-filled";
    Phone => "diddy/phone", "-filled";
    PhoneDown => "diddy/phone-down", "-filled";
    Photo => "diddy/photo", "-filled";
    Pin => "diddy/pin", "-filled";
    Play => "diddy/play", "-filled";
    Plus => "diddy/plus", "-filled";
    PlusCircle => "diddy/plus-circle", "-filled";
    Power => "diddy/power", "-filled";
    Prohibited => "folds/prohibited", "-filled";
    RecentClock => "diddy/recent-clock", "-filled";
    Reload => "diddy/reload", "-filled";
    ReplyArrow => "diddy/reply-arrow", "-filled";
    ScreenShare => "diddy/screen-share", "-filled";
    Search => "diddy/search", "-filled";
    Send => "diddy/send", "-filled";
    Server => "diddy/server", "-filled";
    Setting => "diddy/setting", "-filled";
    Share => "diddy/share", "-filled";
    ShieldLock => "folds/shield-lock", "-filled";
    ShieldUser => "folds/shield-user", "-filled";
    Smile => "diddy/smile", "-filled";
    SmilePlus => "folds/smile-plus", "-filled";
    Sort => "diddy/sort", "-filled";
    Space => "folds/space", "-filled";
    SpaceGlobe => "folds/space-globe", "-filled";
    SpaceLock => "folds/space-lock", "-filled";
    Star => "diddy/star", "-filled";
    Sticker => "diddy/sticker", "-filled";
    Strike => "folds/strike", "-filled";
    Sun => "folds/sun", "-filled";
    Terminal => "diddy/terminal", "-filled";
    Thread => "folds/thread", "-filled";
    ThreadPlus => "folds/thread-plus", "-filled";
    Underline => "folds/underline", "-filled";
    UnorderList => "folds/unorder-list", "-filled";
    User => "diddy/user", "-filled";
    UserPlus => "diddy/user-plus", "-filled";
    VerticalDots => "diddy/vertical-dots", "-filled";
    VideoCamera => "diddy/video-camera", "-filled";
    VideoCameraMute => "diddy/video-camera-mute", "-filled";
    Vlc => "folds/vlc", "-filled";
    VolumeHigh => "diddy/volume-high", "-filled";
    VolumeHighGlobe => "diddy/volume-high-globe", "-filled";
    VolumeMute => "diddy/volume-mute", "-filled";
    Warning => "diddy/warning", "-filled";
    ZoomIn => "diddy/zoom-in", "-filled";
    ZoomOut => "diddy/zoom-out", "-filled";
}
