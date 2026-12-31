//! Every text of the pages in both languages. The compiler asks for a translation of each.

use crate::rules::Language;

/// A heading with its text.
pub type Entry = (&'static str, &'static str);

pub const TAGLINE: &str = "Make Matrix yours.";

pub struct Texts {
    pub share_text: &'static str,
    pub share_image_alt: &'static str,
    pub home_title: &'static str,
    pub home_description: &'static str,
    pub download_title: &'static str,
    pub download_description: &'static str,

    pub nav_label: &'static str,
    pub nav_calls: &'static str,
    pub nav_features: &'static str,
    pub nav_faq: &'static str,
    pub home_label: &'static str,
    pub github_label: &'static str,
    pub source_code: &'static str,
    pub licenses: &'static str,

    pub intro: &'static str,
    pub download: &'static str,
    pub theme_legend: &'static str,
    /// In the order of `pages::THEMES`.
    pub themes: [&'static str; 6],
    /// Follows the name of the theme.
    pub window_alt: &'static str,

    pub calls_title: &'static str,
    pub call_alt: &'static str,
    pub poker_alt: &'static str,
    /// In the order of `pages::CALL_ICONS`.
    pub calls: [Entry; 5],

    pub features_title: &'static str,
    /// In the order of `pages::FEATURE_FACES`.
    pub features: [Entry; 3],

    pub faq_title: &'static str,
    /// In the order of `pages::QUESTION_FACES`.
    pub questions: [Entry; 5],

    pub finale: &'static str,
    pub crew_alt: &'static str,

    pub download_headline: &'static str,
    pub nightly: &'static str,
    pub stable: &'static str,
    pub nightly_note: &'static str,
    pub apple_silicon: &'static str,
    pub windows_warning: &'static str,
    pub mac_warning: &'static str,
    pub appimage: &'static str,
    pub deb: &'static str,
    pub rpm: &'static str,
    pub flatpak: &'static str,
    pub arch: &'static str,
    pub no_release: &'static str,
    pub ios_name: &'static str,
    pub ios_version: &'static str,
    pub ios_warning: &'static str,
    pub browser_title: &'static str,
    pub browser_text: &'static str,
    pub browser_link: &'static str,
    pub cli_title: &'static str,
    pub cli_text: &'static str,
    pub cli_link: &'static str,
    pub nix_title: &'static str,
    pub nix_link: &'static str,
    pub checksums: &'static str,
    pub all_releases: &'static str,
}

impl Language {
    pub fn texts(self) -> &'static Texts {
        match self {
            Self::English => &ENGLISH,
            Self::German => &GERMAN,
        }
    }
}

static ENGLISH: Texts = Texts {
    share_text: "Make Matrix yours. Chat with friends, share your screen and watch videos together in Diddy.",
    share_image_alt: "Diddy — Make Matrix yours. A pink balloon wearing headphones above a group chat.",
    home_title: "Diddy — Make Matrix yours.",
    home_description: "A free, open-source Matrix app for chats and video calls. Use your own account, customise your theme and stay in touch on Linux, macOS, Windows, iPhone and iPad.",
    download_title: "Download Diddy for Windows, macOS, Linux and iPhone",
    download_description: "Get the official Diddy installers and SHA-256 checksums for Windows, macOS, Linux, iPhone and iPad.",

    nav_label: "Main",
    nav_calls: "Calls",
    nav_features: "Features",
    nav_faq: "FAQ",
    home_label: "Diddy home",
    github_label: "Diddy on GitHub",
    source_code: "Source code",
    licenses: "Licenses",

    intro: "Bring your Matrix account. Chat with friends, share your screen or watch a video together. Free on Linux, macOS, Windows, iPhone and iPad.",
    download: "Download",
    theme_legend: "Pick a theme to preview Diddy",
    themes: [
        "Diddy",
        "DAAARK",
        "Butter",
        "Easter",
        "New Year",
        "Green & Black",
    ],
    window_alt: "Diddy: friends in a room plan to watch a meteor shower. Theme: ",

    calls_title: "Calls you stay in after the talking is done",
    call_alt: "A call with six people in Diddy",
    poker_alt: "A poker table with five players, as it appears in a call",
    calls: [
        ("Play a round", "Poker, Last Card, blackjack and roulette."),
        ("Watch together", "YouTube videos, in step for everybody."),
        ("Share your screen", "Or the camera, or both."),
        ("Use the soundboard", "Add your own clips."),
        ("Bring your phone", "It can be your camera and microphone."),
    ],

    features_title: "Your chats, your way",
    features: [
        (
            "Messages",
            "Encrypted rooms and direct messages, threads, replies, reactions, polls, voice messages, your own emoji and stickers. Write now and send later.",
        ),
        (
            "Profiles",
            "Use several Matrix accounts side by side. Other Diddy users can see your name style, frame and badges.",
        ),
        (
            "Themes",
            "Pick one of fifteen themes or choose your own colours. Put a photo, gradient or video behind your chats.",
        ),
    ],

    faq_title: "Before you ask",
    questions: [
        (
            "What is Matrix?",
            "An open network for messaging and calls. You choose a server for your account and can talk to people on other connected servers, even if they use a different app.",
        ),
        (
            "Can I use my existing account?",
            "Yes. Sign in with your Matrix account and homeserver. Have another signed-in device or your recovery key handy to restore your encrypted chats.",
        ),
        (
            "Which version should I download?",
            "The installer for your operating system on the download page. Nightly builds let you try new features early and may have bugs.",
        ),
        (
            "Is there an app for my phone?",
            "For iPhone and iPad, yes. It is not in the App Store: you install it with a tool such as AltStore, which signs it with your own Apple ID. There is no Android app.",
        ),
        (
            "Is Diddy free?",
            "Yes. It is free and open source under the Apache License 2.0. You can read the code, report issues and contribute on GitHub.",
        ),
    ],

    finale: "Come on in",
    crew_alt: "The Diddy crew in a row: a bird, a cookie, a rabbit, a bear, a pink ball with headphones, a robot, a turnip, a crab and a starfish",

    download_headline: "Download Diddy",
    nightly: "Nightly",
    stable: "Stable",
    nightly_note: "Nightly builds may have bugs.",
    apple_silicon: "Apple silicon",
    windows_warning: "The installer is not code-signed. If Windows warns you, choose “More info”, then “Run anyway”.",
    mac_warning: "The app is not notarised. If macOS blocks it, allow it in System Settings under Privacy & Security.",
    appimage: "Any distribution",
    deb: "Debian and Ubuntu",
    rpm: "Fedora and openSUSE",
    flatpak: "Flatpak bundle",
    arch: "Arch Linux",
    no_release: "We couldn’t load the installers. You can still download Diddy from GitHub Releases.",
    ios_name: "iPhone and iPad",
    ios_version: "iOS 16 or newer",
    ios_warning: "The app is not signed. AltStore, SideStore or Sideloadly sign it with your Apple ID and install it. With a free Apple ID it has to be signed again every 7 days.",
    browser_title: "In your browser",
    browser_text: "Host the web preview yourself and try it with a test account. It supports calls, voice messages and shared videos. Sign-in options and screen sharing depend on your server and browser.",
    browser_link: "How to host it",
    cli_title: "For agents, scripts and servers",
    cli_text: "Read and send messages from a terminal, give your AI agent tools with diddy mcp, or connect automations over HTTP with diddy serve. The desktop app has it built in; for a server or a container there is a small diddy without the window.",
    cli_link: "How to use the command line",
    nix_title: "Nix and NixOS",
    nix_link: "How to add it to your system flake",
    checksums: "SHA-256 checksums",
    all_releases: "All releases",
};

static GERMAN: Texts = Texts {
    share_text: "Make Matrix yours. Chatte mit Freunden, teile deinen Bildschirm und sieh dir mit anderen Videos in Diddy an.",
    share_image_alt: "Diddy — Make Matrix yours. Ein rosa Ballon mit Kopfhörern über einem Gruppenchat.",
    home_title: "Diddy — Make Matrix yours.",
    home_description: "Deine kostenlose Open-Source-App für Matrix. Chatte und telefoniere mit deinem Konto auf Linux, macOS, Windows, iPhone und iPad. Such dir dein Theme aus.",
    download_title: "Diddy für Windows, macOS, Linux und iPhone herunterladen",
    download_description: "Die offiziellen Installationsdateien von Diddy und ihre SHA-256-Prüfsummen für Windows, macOS, Linux, iPhone und iPad.",

    nav_label: "Hauptmenü",
    nav_calls: "Anrufe",
    nav_features: "Funktionen",
    nav_faq: "Fragen",
    home_label: "Diddy, Startseite",
    github_label: "Diddy auf GitHub",
    source_code: "Quellcode",
    licenses: "Lizenzen",

    intro: "Melde dich mit deinem Matrix-Konto an. Chatte mit Freunden, teile deinen Bildschirm oder schau mit anderen ein Video. Kostenlos für Linux, macOS, Windows, iPhone und iPad.",
    download: "Herunterladen",
    theme_legend: "So sieht Diddy mit deinem Theme aus",
    themes: [
        "Diddy",
        "DAAARK",
        "Butter",
        "Ostern",
        "Neujahr",
        "Grün & Schwarz",
    ],
    window_alt: "Diddy: In einem Raum verabreden sich Freunde zum Sternschnuppengucken. Theme: ",

    calls_title: "Anrufe, in denen du einfach sitzen bleibst",
    call_alt: "Ein Anruf mit sechs Leuten in Diddy",
    poker_alt: "Ein Pokertisch mit fünf Leuten, wie er in einem Anruf erscheint",
    calls: [
        (
            "Spiel eine Runde",
            "Poker, Last Card, Blackjack und Roulette.",
        ),
        (
            "Schaut zusammen",
            "YouTube-Videos, bei allen an derselben Stelle.",
        ),
        ("Teil den Bildschirm", "Oder die Kamera, oder beides."),
        ("Nutz das Soundboard", "Auch mit eigenen Clips."),
        ("Nimm dein Handy dazu", "Als Kamera und Mikrofon."),
    ],

    features_title: "Dein Chat, dein Stil",
    features: [
        (
            "Nachrichten",
            "Verschlüsselte Räume und Direktnachrichten, Threads, Antworten, Reaktionen, Umfragen, Sprachnachrichten, eigene Emojis und Sticker. Jetzt schreiben, später senden.",
        ),
        (
            "Profile",
            "Nutze mehrere Matrix-Konten nebeneinander. Andere Diddy-Nutzer sehen deinen Namensstil, Rahmen und deine Abzeichen.",
        ),
        (
            "Themes",
            "Wähle eines von fünfzehn Themes oder deine eigenen Farben. Lege ein Foto, einen Farbverlauf oder ein Video hinter deine Chats.",
        ),
    ],

    faq_title: "Bevor du fragst",
    questions: [
        (
            "Was ist Matrix?",
            "Ein offenes Netzwerk für Nachrichten und Anrufe. Du wählst einen Server für dein Konto und erreichst auch Leute auf anderen verbundenen Servern, selbst wenn sie eine andere App benutzen.",
        ),
        (
            "Kann ich mein Konto weiter benutzen?",
            "Ja. Melde dich mit deinem Matrix-Konto und deinem Homeserver an. Halte ein anderes angemeldetes Gerät oder deinen Wiederherstellungsschlüssel bereit, damit du deine verschlüsselten Chats wieder lesen kannst.",
        ),
        (
            "Welche Version soll ich nehmen?",
            "Das Installationsprogramm für dein Betriebssystem auf der Download-Seite. Mit Nightly-Versionen probierst du neue Funktionen früher aus, sie können aber Fehler haben.",
        ),
        (
            "Gibt es eine App fürs Handy?",
            "Für iPhone und iPad, ja. Sie ist nicht im App Store: Du installierst sie mit einem Programm wie AltStore, das sie mit deiner eigenen Apple-ID signiert. Eine Android-App gibt es nicht.",
        ),
        (
            "Kostet Diddy etwas?",
            "Nein. Diddy ist kostenlos und Open Source unter der Apache-Lizenz 2.0. Auf GitHub kannst du den Code lesen, Fehler melden und mitmachen.",
        ),
    ],

    finale: "Komm rein",
    crew_alt: "Die Diddy-Crew in einer Reihe: ein Vogel, ein Keks, ein Hase, ein Bär, eine rosa Kugel mit Kopfhörern, ein Roboter, eine Rübe, eine Krabbe und ein Seestern",

    download_headline: "Diddy herunterladen",
    nightly: "Nightly",
    stable: "Stabil",
    nightly_note: "Nightly-Versionen können Fehler haben.",
    apple_silicon: "Apple-Chip",
    windows_warning: "Das Installationsprogramm ist nicht signiert. Wenn Windows warnt, wähle „Weitere Informationen“ und dann „Trotzdem ausführen“.",
    mac_warning: "Die App ist nicht von Apple beglaubigt. Wenn macOS sie blockiert, erlaube sie in den Systemeinstellungen unter „Datenschutz & Sicherheit“.",
    appimage: "Jede Distribution",
    deb: "Debian und Ubuntu",
    rpm: "Fedora und openSUSE",
    flatpak: "Flatpak-Paket",
    arch: "Arch Linux",
    no_release: "Die Installationsprogramme ließen sich nicht laden. Auf GitHub Releases kannst du Diddy trotzdem herunterladen.",
    ios_name: "iPhone und iPad",
    ios_version: "ab iOS 16",
    ios_warning: "Die App ist nicht signiert. AltStore, SideStore oder Sideloadly signieren sie mit deiner Apple-ID und installieren sie. Mit einer kostenlosen Apple-ID muss sie alle 7 Tage neu signiert werden.",
    browser_title: "Im Browser",
    browser_text: "Betreibe die Web-Vorschau selbst und probiere sie mit einem Testkonto aus. Anrufe, Sprachnachrichten und gemeinsame Videos sind dabei. Anmeldeverfahren und Bildschirmfreigabe hängen von Server und Browser ab.",
    browser_link: "So richtest du ihn ein",
    cli_title: "Für Agents, Skripte und Server",
    cli_text: "Lies und schreibe Nachrichten im Terminal, gib deinem KI-Agent mit diddy mcp Werkzeuge oder binde Automationen mit diddy serve über HTTP an. In der Desktop-App ist alles schon drin. Für Server und Container gibt es ein kleines diddy ohne Fenster.",
    cli_link: "So benutzt du die Kommandozeile",
    nix_title: "Nix und NixOS",
    nix_link: "So kommt es in deinen System-Flake",
    checksums: "SHA-256-Prüfsummen",
    all_releases: "Alle Versionen",
};
