//! What the plugin says, in English, German and Simplified Chinese. Diddy draws the call view and
//! the page cannot word itself, so every text comes from here, in the interface language.

use crate::engine::Change;
use crate::sponsorblock::SponsorCategory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    German,
    Chinese,
}

impl Language {
    /// The language of `tag`, such as `de-AT`, `zh-Hans` or `zh_CN`; English for any the plugin
    /// has no texts in, which includes Chinese in the traditional script.
    pub fn of(tag: &str) -> Self {
        let mut parts = tag.split(['-', '_']);
        let primary = parts.next().unwrap_or_default();
        if primary.eq_ignore_ascii_case("de") {
            return Self::German;
        }
        if !primary.eq_ignore_ascii_case("zh") {
            return Self::English;
        }
        let mut traditional = false;
        for part in parts {
            if part.eq_ignore_ascii_case("hans") {
                return Self::Chinese;
            }
            traditional |= ["hant", "tw", "hk", "mo"]
                .iter()
                .any(|tag| part.eq_ignore_ascii_case(tag));
        }
        if traditional {
            Self::English
        } else {
            Self::Chinese
        }
    }
}

/// The fixed texts, and the language the others are worded in.
#[derive(Debug, PartialEq, Eq)]
pub struct Texts {
    pub language: Language,
    /// The page's `lang`.
    pub tag: &'static str,
    /// The button's tooltip, and the title of the panel, the dialog and the page.
    pub watch_together: &'static str,
    pub show_video: &'static str,
    pub watch_another: &'static str,
    pub link_explanation: &'static str,
    pub start_for_everyone: &'static str,
    pub video_volume: &'static str,
    pub mute_video: &'static str,
    pub unmute_video: &'static str,
    pub quality: &'static str,
    pub video_quality: &'static str,
    /// On the card that stands in for the page where it opens in the browser.
    pub browser_text: &'static str,
    pub browser_button: &'static str,
    pub close_for_me: &'static str,
    pub stop_for_everyone: &'static str,
    pub open_on_youtube: &'static str,
    /// Over the page in a browser tab, until a click lets the video play with sound.
    pub gate: &'static str,
    /// The line under the player, and the sentences that follow it where they apply.
    pub hint: &'static str,
    pub hint_ignored_quality: &'static str,
    pub hint_sponsorblock: &'static str,
    pub not_a_link: &'static str,
    pub no_call: &'static str,
}

const ENGLISH: Texts = Texts {
    language: Language::English,
    tag: "en",
    watch_together: "Watch together",
    show_video: "Show the video",
    watch_another: "Watch another video together",
    link_explanation: "Paste a YouTube link. Everybody in the call gets the video; play, pause and seeking are shared, volume and quality stay yours.",
    start_for_everyone: "Start for everyone",
    video_volume: "Your video volume",
    mute_video: "Mute video",
    unmute_video: "Unmute video",
    quality: "Quality",
    video_quality: "Your video quality",
    browser_text: "The video plays in your browser",
    browser_button: "Open player",
    close_for_me: "Close for me",
    stop_for_everyone: "Stop for everyone",
    open_on_youtube: "Open on YouTube",
    gate: "Click to start watching together",
    hint: "Volume and quality are yours only. Use headphones: the video plays on your device and speakers would leak into your microphone.",
    hint_ignored_quality: " YouTube decides the quality itself and ignored your choice; the gear in the player changes it for you only.",
    hint_sponsorblock: " Sponsor segments are skipped with SponsorBlock.",
    not_a_link: "That is not a link to a YouTube video.",
    no_call: "Watching together needs a call.",
};

const GERMAN: Texts = Texts {
    language: Language::German,
    tag: "de",
    watch_together: "Zusammen schauen",
    show_video: "Video anzeigen",
    watch_another: "Ein anderes Video zusammen schauen",
    link_explanation: "Füge einen YouTube-Link ein. Alle im Anruf bekommen das Video; Abspielen, Pausieren und Springen gelten für alle, Lautstärke und Qualität bleiben deine.",
    start_for_everyone: "Für alle starten",
    video_volume: "Lautstärke deines Videos",
    mute_video: "Video stummschalten",
    unmute_video: "Ton des Videos einschalten",
    quality: "Qualität",
    video_quality: "Deine Videoqualität",
    browser_text: "Das Video läuft in deinem Browser",
    browser_button: "Player öffnen",
    close_for_me: "Für mich schließen",
    stop_for_everyone: "Für alle beenden",
    open_on_youtube: "Auf YouTube öffnen",
    gate: "Klicke, um zusammen zu schauen",
    hint: "Lautstärke und Qualität gelten nur für dich. Nutze Kopfhörer: Das Video läuft auf deinem Gerät, und über Lautsprecher käme sein Ton in dein Mikrofon.",
    hint_ignored_quality: " YouTube bestimmt die Qualität selbst und hat deine Wahl ignoriert; mit dem Zahnrad im Player änderst du sie nur für dich.",
    hint_sponsorblock: " Gesponserte Abschnitte werden mit SponsorBlock übersprungen.",
    not_a_link: "Das ist kein Link zu einem YouTube-Video.",
    no_call: "Zum gemeinsamen Schauen braucht es einen Anruf.",
};

const CHINESE: Texts = Texts {
    language: Language::Chinese,
    tag: "zh-Hans",
    watch_together: "一起观看",
    show_video: "显示视频",
    watch_another: "一起观看另一个视频",
    link_explanation: "粘贴一个 YouTube 链接。通话中的每个人都会看到这个视频；播放、暂停和跳转对所有人生效，音量和画质只影响你自己。",
    start_for_everyone: "为所有人播放",
    video_volume: "你的视频音量",
    mute_video: "将视频静音",
    unmute_video: "取消视频静音",
    quality: "画质",
    video_quality: "你的视频画质",
    browser_text: "视频在你的浏览器中播放",
    browser_button: "打开播放器",
    close_for_me: "仅为我关闭",
    stop_for_everyone: "为所有人停止",
    open_on_youtube: "在 YouTube 上打开",
    gate: "点击开始一起观看",
    hint: "音量和画质只影响你自己。请使用耳机：视频在你的设备上播放，扬声器的声音会传进麦克风。",
    hint_ignored_quality: "画质由 YouTube 自行决定，它忽略了你的选择；播放器里的齿轮可以只为你更改画质。",
    hint_sponsorblock: "赞助片段会用 SponsorBlock 跳过。",
    not_a_link: "这不是 YouTube 视频链接。",
    no_call: "需要先进行通话才能一起观看。",
};

/// The texts for the language `tag`.
pub fn texts(tag: &str) -> &'static Texts {
    match Language::of(tag) {
        Language::English => &ENGLISH,
        Language::German => &GERMAN,
        Language::Chinese => &CHINESE,
    }
}

/// `3:20`, and `1:02:03` from an hour on.
fn clock(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// A speed without needless digits: `1.5`, `2`, `1.25`.
fn factor(rate: f64) -> String {
    let text = format!("{rate:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl Texts {
    /// What `name` did to the video.
    pub fn did(&self, name: &str, change: Change) -> String {
        match self.language {
            Language::English => match change {
                Change::Started => format!("{name} started a video"),
                Change::Stopped => format!("{name} stopped the video"),
                Change::Paused => format!("{name} paused"),
                Change::Resumed => format!("{name} resumed the video"),
                Change::Jumped(to) => format!("{name} jumped to {}", clock(to)),
                Change::Speed(rate) => format!("{name} set the speed to {}×", factor(rate)),
            },
            Language::German => match change {
                Change::Started => format!("{name} hat ein Video gestartet"),
                Change::Stopped => format!("{name} hat das Video beendet"),
                Change::Paused => format!("{name} hat pausiert"),
                Change::Resumed => format!("{name} spielt das Video weiter"),
                Change::Jumped(to) => format!("{name} ist zu {} gesprungen", clock(to)),
                Change::Speed(rate) => format!(
                    "{name} hat die Geschwindigkeit auf {}× gestellt",
                    factor(rate).replace('.', ",")
                ),
            },
            Language::Chinese => match change {
                Change::Started => format!("{name} 开始播放视频"),
                Change::Stopped => format!("{name} 停止了视频"),
                Change::Paused => format!("{name} 暂停了视频"),
                Change::Resumed => format!("{name} 继续播放视频"),
                Change::Jumped(to) => format!("{name} 跳到了 {}", clock(to)),
                Change::Speed(rate) => format!("{name} 将播放速度设为 {}×", factor(rate)),
            },
        }
    }

    /// SponsorBlock skipped a segment of this kind.
    pub fn skipped(&self, category: SponsorCategory) -> String {
        use SponsorCategory as Kind;
        match self.language {
            Language::English => format!(
                "Skipped {} segment (SponsorBlock)",
                category.label().to_lowercase()
            ),
            Language::German => {
                let kind = match category {
                    Kind::Sponsor => "Sponsor",
                    Kind::Selfpromo => "Eigenwerbung",
                    Kind::Interaction => "Erinnerung ans Abonnieren und Liken",
                    Kind::Intro => "Intro",
                    Kind::Outro => "Abspann und Endkarten",
                    Kind::Preview => "Vorschau und Rückblick",
                    Kind::MusicOfftopic => "Teil ohne Musik",
                    Kind::Filler => "Abschweifung",
                };
                format!("Mit SponsorBlock übersprungen: {kind}")
            }
            Language::Chinese => {
                let kind = match category {
                    Kind::Sponsor => "赞助内容",
                    Kind::Selfpromo => "自我推广",
                    Kind::Interaction => "订阅和点赞提醒",
                    Kind::Intro => "片头动画",
                    Kind::Outro => "片尾和鸣谢",
                    Kind::Preview => "预告和回顾",
                    Kind::MusicOfftopic => "音乐视频中的非音乐部分",
                    Kind::Filler => "跑题内容",
                };
                format!("已用 SponsorBlock 跳过：{kind}")
            }
        }
    }

    /// The label of a quality name YouTube reports; the name itself for one without a label.
    pub fn quality_label<'a>(&self, name: &'a str) -> &'a str {
        match (name, self.language) {
            ("auto", Language::Chinese) => "自动",
            ("auto", _) => "Auto",
            ("highres", Language::English) => "Highest",
            ("highres", Language::German) => "Höchste",
            ("highres", Language::Chinese) => "最高",
            ("tiny", _) => "144p",
            ("small", _) => "240p",
            ("medium", _) => "360p",
            ("large", _) => "480p",
            ("hd720", _) => "720p",
            ("hd1080", _) => "1080p",
            ("hd1440", _) => "1440p",
            ("hd2160", _) => "2160p",
            _ => name,
        }
    }

    /// "now 720p", when YouTube reported a quality it plays.
    pub fn now_playing(&self, reported: Option<&str>) -> Option<String> {
        let label = self.quality_label(reported.filter(|name| *name != "unknown")?);
        Some(match self.language {
            Language::English => format!("now {label}"),
            Language::German => format!("jetzt {label}"),
            Language::Chinese => format!("当前 {label}"),
        })
    }

    /// Human text for the player's error codes.
    pub fn player_error(&self, code: i32) -> String {
        let text = match (code, self.language) {
            (2, Language::English) => "This link does not point to a valid video.",
            (2, Language::German) => "Dieser Link führt zu keinem gültigen Video.",
            (2, Language::Chinese) => "此链接没有指向有效的视频。",
            (5, Language::English) => "The player cannot play this video here.",
            (5, Language::German) => "Der Player kann dieses Video hier nicht abspielen.",
            (5, Language::Chinese) => "播放器无法在此播放这个视频。",
            (100, Language::English) => "The video was removed or is private.",
            (100, Language::German) => "Das Video wurde entfernt oder ist privat.",
            (100, Language::Chinese) => "视频已被删除或设为私享。",
            (101 | 150, Language::English) => {
                "The owner of this video does not allow playing it outside YouTube."
            }
            (101 | 150, Language::German) => {
                "Wer das Video hochgeladen hat, erlaubt das Abspielen außerhalb von YouTube nicht."
            }
            (101 | 150, Language::Chinese) => "视频所有者不允许在 YouTube 之外播放。",
            (152 | 153, Language::English) => {
                "YouTube refused to play the video inside the app (embed configuration)."
            }
            (152 | 153, Language::German) => {
                "YouTube hat das Abspielen in der App abgelehnt (Einstellung zum Einbetten)."
            }
            (152 | 153, Language::Chinese) => "YouTube 拒绝在应用内播放此视频（嵌入设置）。",
            (_, Language::English) => {
                return format!("YouTube could not play the video (error {code}).");
            }
            (_, Language::German) => {
                return format!("YouTube konnte das Video nicht abspielen (Fehler {code}).");
            }
            (_, Language::Chinese) => return format!("YouTube 无法播放此视频（错误 {code}）。"),
        };
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAGS: [&str; 3] = ["en", "de", "zh-Hans"];
    const CHANGES: [Change; 6] = [
        Change::Started,
        Change::Stopped,
        Change::Paused,
        Change::Resumed,
        Change::Jumped(86_400),
        Change::Speed(1.25),
    ];

    #[test]
    fn the_language_is_read_from_the_tag() {
        for tag in ["de", "de-AT", "de_CH", "DE"] {
            assert_eq!(Language::of(tag), Language::German, "{tag}");
        }
        for tag in ["zh", "zh-CN", "zh_CN", "zh-Hans", "zh-Hans-HK", "zh-SG"] {
            assert_eq!(Language::of(tag), Language::Chinese, "{tag}");
        }
        for tag in [
            "en",
            "en-GB",
            "fr",
            "",
            "deu",
            "nl-DE",
            "zh-TW",
            "zh-HK",
            "zh-Hant",
            "zh-Hant-CN",
        ] {
            assert_eq!(Language::of(tag), Language::English, "{tag}");
        }
        for tag in TAGS {
            assert_eq!(texts(tag).tag, tag);
        }
    }

    #[test]
    fn times_and_speeds_read_as_people_write_them() {
        assert_eq!(clock(7), "0:07");
        assert_eq!(clock(200), "3:20");
        assert_eq!(clock(3723), "1:02:03");
        assert_eq!(factor(1.5), "1.5");
        assert_eq!(factor(2.0), "2");
        assert_eq!(factor(0.25), "0.25");
    }

    #[test]
    fn notices_name_who_and_what() {
        let english = texts("en");
        assert_eq!(english.did("Anna", Change::Started), "Anna started a video");
        assert_eq!(
            english.did("Anna", Change::Jumped(200)),
            "Anna jumped to 3:20"
        );
        let german = texts("de");
        assert_eq!(german.did("Anna", Change::Paused), "Anna hat pausiert");
        assert_eq!(
            german.did("Anna", Change::Speed(1.5)),
            "Anna hat die Geschwindigkeit auf 1,5× gestellt"
        );
        assert_eq!(
            english.skipped(SponsorCategory::Sponsor),
            "Skipped sponsor segment (SponsorBlock)"
        );
    }

    #[test]
    fn the_reported_quality_reads_as_a_label() {
        assert_eq!(
            texts("en").now_playing(Some("hd720")).as_deref(),
            Some("now 720p")
        );
        assert_eq!(
            texts("de").now_playing(Some("highres")).as_deref(),
            Some("jetzt Höchste")
        );
        assert_eq!(texts("en").now_playing(Some("unknown")), None);
        assert_eq!(texts("en").now_playing(None), None);
        assert_eq!(
            texts("en").now_playing(Some("weird")).as_deref(),
            Some("now weird")
        );
    }

    #[test]
    fn every_error_has_a_text() {
        let english = texts("en");
        assert!(english.player_error(100).contains("removed"));
        assert!(english.player_error(150).contains("outside YouTube"));
        assert_eq!(english.player_error(101), english.player_error(150));
        assert!(english.player_error(153).contains("embed"));
        assert!(english.player_error(7).contains("error 7"));
        for tag in TAGS {
            assert!(texts(tag).player_error(7).contains('7'), "{tag}");
        }
    }

    /// What the host takes, or it refuses the whole view: labels of 64 bytes, texts of 512, no
    /// control characters.
    #[test]
    fn within_the_hosts_limits() {
        // The longest name a notice takes, in the widest characters.
        let name = "𝕏".repeat(40);
        let plain = |text: &str, max: usize| {
            assert!(
                text.len() <= max && !text.chars().any(char::is_control),
                "{} bytes: {text}",
                text.len()
            );
        };
        for tag in TAGS {
            let t = texts(tag);
            for label in [
                t.watch_together,
                t.show_video,
                t.watch_another,
                t.start_for_everyone,
                t.video_volume,
                t.mute_video,
                t.unmute_video,
                t.quality,
                t.video_quality,
                t.browser_text,
                t.browser_button,
                t.close_for_me,
                t.stop_for_everyone,
                t.open_on_youtube,
            ] {
                plain(label, 64);
            }
            plain(t.link_explanation, 512);
            let hint = [t.hint, t.hint_ignored_quality, t.hint_sponsorblock].concat();
            plain(&hint, 512);
            for code in [2, 5, 100, 150, 153, i32::MIN] {
                plain(&t.player_error(code), 512);
            }
            for change in CHANGES {
                plain(&t.did(&name, change), 512);
            }
            for category in SponsorCategory::ALL {
                plain(&t.skipped(category), 512);
            }
        }
    }
}
