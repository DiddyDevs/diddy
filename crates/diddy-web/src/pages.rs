//! The pages, rendered on the server. There is no JavaScript: the theme picker is a group of
//! radio buttons, and the CSS recolours the page and swaps the pictures for the checked one.

use std::collections::HashMap;

use maud::{DOCTYPE, Markup, html};

use crate::icons::{self, icon};
use crate::release::{Format, REPOSITORY, Release};
use crate::rules::megabytes;

const GITHUB: &str = "https://github.com/DiddyDevs/diddy";
const MAIL: &str = "mail@diddy.zip";
const SHARE_TEXT: &str =
    "A free Matrix chat app for Linux, macOS and Windows, with calls, card games and themes.";
const SHARE_IMAGE_ALT: &str =
    "The Diddy logo as a glossy pink balloon letter wearing headphones, next to the app.";
const NIX: &str = "nix run github:DiddyDevs/diddy/channel/nightly --accept-flake-config";

/// The hashed URLs of the files under `/assets/`, by their plain name.
#[derive(Default)]
pub struct Assets(HashMap<&'static str, String>);

impl Assets {
    pub fn insert(&mut self, name: &'static str, url: String) {
        self.0.insert(name, url);
    }

    /// The URL of `name`. A name nobody registered gives a link to nothing; a test looks for it.
    pub fn url(&self, name: &str) -> &str {
        self.0.get(name).map_or("/assets/missing", String::as_str)
    }
}

struct Head<'a> {
    title: &'a str,
    description: &'a str,
    url: &'a str,
}

fn document(assets: &Assets, head: &Head, page: Page, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (head.title) }
                meta name="description" content=(head.description);
                meta name="theme-color" content="#ff5c9e";
                link rel="canonical" href=(head.url);
                link rel="preload" href=(assets.url("bagel-fat-one.woff2")) as="font" type="font/woff2" crossorigin;
                link rel="preload" href=(assets.url("figtree.woff2")) as="font" type="font/woff2" crossorigin;
                link rel="stylesheet" href=(assets.url("style.css"));
                link rel="license" href="/licenses.txt" title="Third-party licenses";
                link rel="icon" type="image/svg+xml" href="/favicon.svg";
                meta property="og:type" content="website";
                meta property="og:site_name" content="Diddy";
                meta property="og:title" content=(head.title);
                meta property="og:description" content=(SHARE_TEXT);
                meta property="og:url" content=(head.url);
                meta property="og:image" content="https://diddy.zip/og-balloon.png";
                meta property="og:image:alt" content=(SHARE_IMAGE_ALT);
                meta name="twitter:card" content="summary_large_image";
            }
            body #top {
                (navigation(page))
                (body)
                footer.site-footer {
                    div.wrap {
                        (brand(page))
                        a href={ "mailto:" (MAIL) } { (MAIL) }
                        a href=(GITHUB) { "Source code" }
                        a href="/licenses.txt" { "Licenses" }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Download,
}

fn brand(page: Page) -> Markup {
    html! {
        a.brand href=(if page == Page::Home { "#top" } else { "/" }) aria-label="Diddy home" {
            img src="/favicon.svg" width="40" height="40" alt="";
            "Diddy"
        }
    }
}

fn navigation(page: Page) -> Markup {
    let home = if page == Page::Home { "" } else { "/" };
    html! {
        header.wrap.site-header {
            (brand(page))
            nav aria-label="Main" {
                a href={ (home) "#calls" } { "Calls" }
                a href={ (home) "#features" } { "Features" }
                a href={ (home) "#faq" } { "FAQ" }
                a href=(GITHUB) aria-label="Diddy on GitHub" { (icons::github(24)) }
            }
        }
    }
}

/// A theme of the app that the page can wear.
struct Theme {
    id: &'static str,
    name: &'static str,
}

/// The first one is checked when the page opens.
const THEMES: [Theme; 5] = [
    Theme {
        id: "diddy",
        name: "Diddy",
    },
    Theme {
        id: "butter",
        name: "Butter",
    },
    Theme {
        id: "easter",
        name: "Easter",
    },
    Theme {
        id: "newyear",
        name: "New Year",
    },
    Theme {
        id: "green",
        name: "Green & Black",
    },
];

/// One of the crew that also chats in the screenshots.
fn face(assets: &Assets, name: &str) -> Markup {
    html! {
        img.face src=(assets.url(&format!("face-{name}.webp"))) width="96" height="96" alt="" loading="lazy";
    }
}

struct Question {
    face: &'static str,
    question: &'static str,
    answer: &'static str,
}

const QUESTIONS: [Question; 4] = [
    Question {
        face: "otis",
        question: "What is Matrix?",
        answer: "An open network for messaging and calls. You choose a server for your account and can talk to people on other connected servers, even if they use a different app.",
    },
    Question {
        face: "luna",
        question: "Can I use my existing account?",
        answer: "Yes. Sign in with your Matrix account and homeserver. Have another signed-in device or your recovery key handy to restore your encrypted chats.",
    },
    Question {
        face: "pixel",
        question: "Which version should I download?",
        answer: "The installer for your operating system on the download page. Nightly builds let you try new features early and may have bugs.",
    },
    Question {
        face: "wren",
        question: "Is Diddy free?",
        answer: "Yes. It is free and open source under the AGPL-3.0 license. You can read the code, report issues and contribute on GitHub.",
    },
];

/// What people do in a call besides talking.
const CALLS: [(icons::Icon, &str, &str); 5] = [
    (
        icons::SPADE,
        "Play a round",
        "Poker, Last Card, blackjack and roulette.",
    ),
    (
        icons::TV,
        "Watch together",
        "YouTube videos, in step for everybody.",
    ),
    (
        icons::MONITOR_UP,
        "Share your screen",
        "Or the camera, or both.",
    ),
    (
        icons::AUDIO_LINES,
        "Use the soundboard",
        "Add your own clips.",
    ),
    (
        icons::SMARTPHONE,
        "Bring your phone",
        "It can be your camera and microphone.",
    ),
];

struct Feature {
    face: &'static str,
    name: &'static str,
    text: &'static str,
}

const FEATURES: [Feature; 3] = [
    Feature {
        face: "mochi",
        name: "Messages",
        text: "Encrypted rooms and direct messages, threads, replies, reactions, polls, voice messages, your own emoji and stickers. Write now and send later.",
    },
    Feature {
        face: "kiki",
        name: "Profiles",
        text: "A status, a nameplate, a frame and effects for your profile. Several accounts side by side, without signing out.",
    },
    Feature {
        face: "ferris",
        name: "The app itself",
        text: "Written in Rust and drawn on the graphics card. Fifteen built-in themes, or your own colours, gradient, picture or video behind the chat.",
    },
];

/// The landing page; also the body of the 404 response.
pub fn home(assets: &Assets) -> String {
    let head = Head {
        title: "Diddy, a Matrix chat app for Linux, macOS and Windows",
        description: "A free, open-source Matrix chat app for Linux, macOS and Windows with encrypted rooms, calls, card games and fifteen themes.",
        url: "https://diddy.zip/",
    };
    let body = html! {
        main {
            section.hero aria-labelledby="headline" {
                div.wrap.stage {
                    div.intro {
                        h1 #headline { "Matrix chat with calls, card games and fifteen themes" }
                        p { "Diddy is a free desktop app for Linux, macOS and Windows. Sign in with any Matrix account." }
                        div.actions {
                            a.button href="/download" { (icon(icons::DOWNLOAD, 20)) "Download" }
                            a.button.quiet href=(GITHUB) { (icons::github(20)) "GitHub" }
                        }
                        fieldset.themes {
                            legend { "Try a theme on this page" }
                            @for (index, theme) in THEMES.iter().enumerate() {
                                label.(theme.id) {
                                    input type="radio" name="theme" id={ "theme-" (theme.id) } checked[index == 0];
                                    span { (theme.name) }
                                }
                            }
                        }
                    }
                    div.balloon {
                        @for (index, theme) in THEMES.iter().enumerate() {
                            img.themed.(theme.id) src=(assets.url(&format!("balloon-{}.webp", theme.id)))
                                width="1200" height="1200" alt="" loading=[(index > 0).then_some("lazy")];
                        }
                    }
                }
                div.wrap.window {
                    @for (index, theme) in THEMES.iter().enumerate() {
                        @let large = assets.url(&format!("app-{}-2400.webp", theme.id));
                        @let small = assets.url(&format!("app-{}-1280.webp", theme.id));
                        img.themed.(theme.id) src=(large) srcset={ (small) " 1280w, " (large) " 2400w" }
                            sizes="(max-width: 700px) 900px, (max-width: 1360px) 92vw, 1240px"
                            width="2400" height="1520" loading=[(index > 0).then_some("lazy")]
                            alt={ "Diddy in the theme " (theme.name) ": a room where friends plan to watch a meteor shower" };
                    }
                }
            }
            (calls(assets))
            section.features #features aria-labelledby="features-title" {
                div.wrap {
                    h2 #features-title { "What else is in it" }
                    @for feature in &FEATURES {
                        article {
                            (face(assets, feature.face))
                            h3 { (feature.name) }
                            p { (feature.text) }
                        }
                    }
                }
            }
            section.faq #faq aria-labelledby="questions" {
                div.wrap {
                    h2 #questions { "Before you ask" }
                    div.chat {
                        @for entry in &QUESTIONS {
                            div.ask { (face(assets, entry.face)) h3 { (entry.question) } }
                            div.reply { p { (entry.answer) } (face(assets, "juno")) }
                        }
                    }
                }
            }
            section.finale aria-labelledby="get" {
                div.wrap {
                    h2 #get { "Come on in" }
                    div.actions {
                        @for system in &SYSTEMS {
                            a.button href="/download" { ((system.logo)()) (system.name) }
                        }
                    }
                }
                img.crew src=(assets.url("crew.webp")) width="2400" height="520" loading="lazy"
                    alt="The Diddy crew in a row: a bird, a cookie, a rabbit, a bear, a pink ball with headphones, a robot, a turnip, a crab and a starfish";
            }
        }
    };
    document(assets, &head, Page::Home, body).into_string()
}

fn calls(assets: &Assets) -> Markup {
    let large = assets.url("call-2000.webp");
    let small = assets.url("call-1100.webp");
    html! {
        section.calls #calls aria-labelledby="calls-title" {
            div.wrap {
                h2 #calls-title { "Calls you stay in after the talking is done" }
                div.pictures {
                    img.call src=(large) srcset={ (small) " 1100w, " (large) " 2000w" }
                        sizes="(max-width: 700px) 92vw, 980px" width="2000" height="1267" loading="lazy"
                        alt="A call with six people in Diddy";
                    img.poker src=(assets.url("poker-1400.webp")) width="1400" height="891" loading="lazy"
                        alt="A poker table with five players, as it appears in a call";
                }
                ul {
                    @for (symbol, name, text) in CALLS {
                        li { (icon(symbol, 28)) h3 { (name) } p { (text) } }
                    }
                }
            }
        }
    }
}

struct System {
    name: &'static str,
    arch: &'static str,
    format: Format,
    label: &'static str,
    logo: fn() -> Markup,
    /// How to start an installer that is not code-signed.
    warning: Option<&'static str>,
}

const SYSTEMS: [System; 3] = [
    System {
        name: "Windows",
        arch: "x64",
        format: Format::Windows,
        label: ".exe",
        logo: icons::windows,
        warning: Some(
            "The installer is not code-signed. If Windows warns you, choose “More info”, then “Run anyway”.",
        ),
    },
    System {
        name: "macOS",
        arch: "Apple silicon",
        format: Format::Mac,
        label: ".dmg",
        logo: icons::apple,
        warning: Some(
            "The app is not notarised. If macOS blocks it, allow it in System Settings under Privacy & Security.",
        ),
    },
    System {
        name: "Linux",
        arch: "x86_64",
        format: Format::AppImage,
        label: "AppImage",
        logo: icons::linux,
        warning: None,
    },
];

const LINUX_ALTERNATIVES: [(Format, &str, &str); 3] = [
    (Format::Deb, ".deb", "Debian and Ubuntu"),
    (Format::Rpm, ".rpm", "Fedora and openSUSE"),
    (Format::Flatpak, "Flatpak", "Flatpak bundle"),
];

/// The download page with the installers of `release`, or a link to GitHub when there is none.
pub fn download(assets: &Assets, release: Option<&Release>) -> String {
    let head = Head {
        title: "Download Diddy for Windows, macOS and Linux",
        description: "Get the official Diddy desktop installers and SHA-256 checksums for Windows, macOS and Linux.",
        url: "https://diddy.zip/download",
    };
    let releases = format!("https://github.com/{REPOSITORY}/releases");
    let body = html! {
        main.download {
            div.wrap.stage {
                div.intro {
                    h1 { "Download Diddy" }
                    @if let Some(release) = release {
                        p {
                            strong { (if release.nightly { "Nightly" } else { "Stable" }) }
                            " " a href=(release.page_url()) { (release.tag) }
                            @if release.nightly { br; "Nightly builds may have bugs." }
                        }
                    }
                }
                div.balloon {
                    img src=(assets.url("balloon-diddy.webp")) width="1200" height="1200" alt="";
                }
            }
            div.wrap.sheet {
                @if let Some(release) = release {
                    ul {
                        @for system in &SYSTEMS {
                            @let file = release.package(system.format);
                            li {
                                ((system.logo)())
                                h2 { (system.name) }
                                p { (system.arch) ", " (megabytes(file.bytes)) }
                                a.button href=(file.url) aria-label={ "Download " (system.name) " " (system.label) } {
                                    (icon(icons::DOWNLOAD, 20)) (system.label)
                                }
                                @if let Some(warning) = system.warning {
                                    p.warning { (warning) }
                                } @else {
                                    div.formats {
                                        @for (format, label, title) in LINUX_ALTERNATIVES {
                                            a href=(release.package(format).url) aria-label={ "Download Linux " (label) } {
                                                strong { (label) } " " (title)
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } @else {
                    p.missing role="status" {
                        "We couldn’t load the installers. You can still download Diddy from GitHub Releases."
                    }
                }
                div.nix {
                    h2 { "Nix and NixOS" }
                    pre tabindex="0" { code { (NIX) } }
                    a href={ (GITHUB) "#nix-and-nixos" } { "How to add it to your system flake" }
                }
                div.links {
                    @if let Some(release) = release {
                        a href=(release.package(Format::Checksums).url) { "SHA-256 checksums" }
                    }
                    a href=(releases) { "All releases" }
                }
            }
        }
    };
    document(assets, &head, Page::Download, body).into_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::{select_release, tests::release};

    #[test]
    fn home_has_no_scripts_and_one_checked_theme() {
        let page = home(&Assets::default());
        assert!(page.starts_with("<!DOCTYPE html>"));
        assert!(!page.contains("<script"));
        assert_eq!(page.matches(" checked").count(), 1);
        assert!(page.contains(r#"id="theme-diddy" checked"#));
    }

    /// The CSS shows a theme's pictures and colours by its id; one it does not know would leave
    /// the page without a picture.
    #[test]
    fn the_styles_know_every_theme() {
        let style = include_str!("style.css");
        for theme in &THEMES {
            let id = theme.id;
            assert!(
                style.contains(&format!("html:has(#theme-{id}:checked) .themed.{id}")),
                "{id}: pictures"
            );
            assert!(style.contains(&format!(".themes .{id} ")), "{id}: swatch");
        }
    }

    #[test]
    fn download_lists_every_package() {
        let data = serde_json::json!([release("v0.1.0-nightly3", true)]);
        let picked = select_release(&data).expect("complete");
        let page = download(&Assets::default(), Some(&picked));
        for format in Format::ALL {
            assert!(page.contains(&picked.package(format).url), "{format:?}");
        }
        assert!(page.contains("Nightly builds may have bugs."));
        assert!(page.contains("3.0 MB"));
        assert!(page.contains("<strong>Nightly</strong>"));
        assert!(!page.contains("<script"));
    }

    #[test]
    fn download_without_release_points_to_github() {
        let page = download(&Assets::default(), None);
        assert!(page.contains("We couldn’t load the installers."));
        assert!(page.contains(r#"href="https://github.com/DiddyDevs/diddy/releases""#));
        assert!(!page.contains("SHA-256 checksums</a>"));
    }
}
