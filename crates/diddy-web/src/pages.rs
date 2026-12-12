//! The pages, rendered on the server. There is no JavaScript: the example views switch with
//! radio buttons and the FAQ uses `<details>`, so both work with CSS alone.

use maud::{DOCTYPE, Markup, html};

use crate::icons::{self, icon};
use crate::release::{Format, REPOSITORY, Release};
use crate::rules::megabytes;

const GITHUB: &str = "https://github.com/DiddyDevs/diddy";
const MAIL: &str = "mail@diddy.zip";
const SHARE_TEXT: &str =
    "An open-source Matrix client for Linux, macOS and Windows. Built in Rust.";
const SHARE_IMAGE_ALT: &str =
    "Diddy — Matrix chat, made native. A pixel cat in pink headphones watches the city at dusk.";

/// Hashed URLs of the assets the pages link to.
pub struct Assets {
    pub style: String,
    pub rooftop: String,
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
                meta name="theme-color" content="#060408";
                meta name="color-scheme" content="dark";
                link rel="canonical" href=(head.url);
                link rel="stylesheet" href=(assets.style);
                link rel="preload" href=(assets.rooftop) as="image" type="image/webp";
                link rel="license" href="/licenses.txt" title="Third-party licenses";
                link rel="icon" type="image/svg+xml" href="/favicon.svg";
                meta property="og:type" content="website";
                meta property="og:site_name" content="Diddy";
                meta property="og:title" content=(head.title);
                meta property="og:description" content=(SHARE_TEXT);
                meta property="og:url" content=(head.url);
                meta property="og:image" content="https://diddy.zip/og-rooftop.png";
                meta property="og:image:alt" content=(SHARE_IMAGE_ALT);
                meta name="twitter:card" content="summary_large_image";
            }
            body {
                (body)
                footer.wrap.site-footer {
                    (brand(page))
                    a href={ "mailto:" (MAIL) } { (MAIL) }
                    a href="#top" aria-label="Back to top" { (icon(icons::ARROW_UP, 21)) }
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
            img src="/favicon.svg" width="38" height="38" alt="";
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
                a href={ (home) "#features" } { "Features" }
                a href={ (home) "#faq" } { "FAQ" }
                a.contact href={ "mailto:" (MAIL) } { "Contact " (icon(icons::ARROW_UP_RIGHT, 16)) }
            }
        }
    }
}

const QUESTIONS: [(&str, &str); 4] = [
    (
        "What is Matrix?",
        "Matrix is an open network for messaging and calls. You choose a server for your account and can talk to people on other connected servers, even if they use a different app.",
    ),
    (
        "Can I use my existing account?",
        "Yes. Sign in with your Matrix account and homeserver. Have another signed-in device or your recovery key handy to restore your encrypted chats.",
    ),
    (
        "Which version should I download?",
        "Choose the installer for your operating system on the download page. Nightly builds let you try new features early and may have bugs.",
    ),
    (
        "Is Diddy free?",
        "Yes. Diddy is free and open source under the AGPL-3.0 license. You can read the code, report issues and contribute on GitHub.",
    ),
];

/// The landing page; also the body of the 404 response.
pub fn home(assets: &Assets) -> String {
    let head = Head {
        title: "Diddy — Native Matrix chat for desktop",
        description: "An open-source Matrix client for Linux, macOS and Windows. Chat, call and share your screen right from your desktop.",
        url: "https://diddy.zip/",
    };
    let body = html! {
        main #top {
            section.hero aria-labelledby="headline" {
                img.sky src=(assets.rooftop) fetchpriority="high" alt="";
                (navigation(Page::Home))
                div.wrap.intro {
                    h1 #headline { "Matrix chat," br; "made native." (icons::heart()) }
                    p { "Diddy is an open-source chat app built in Rust for Linux, macOS and Windows." }
                    div.actions {
                        a.primary href="/download" { (icons::stroked(icons::DOWNLOAD, 19, "2.3")) "Download" }
                        a.source href=(GITHUB) {
                            (icons::github(20)) "GitHub " (icon(icons::ARROW_UP_RIGHT, 16))
                        }
                    }
                }
            }
            (features())
            section.wrap.faq #faq aria-labelledby="questions" {
                h2 #questions { "FAQ" }
                div {
                    @for (question, answer) in QUESTIONS {
                        details {
                            summary { (question) (icon(icons::PLUS, 20)) }
                            p { (answer) }
                        }
                    }
                }
            }
        }
    };
    document(assets, &head, Page::Home, body).into_string()
}

struct View {
    id: &'static str,
    name: &'static str,
    icon: icons::Icon,
    text: &'static str,
}

const VIEWS: [View; 3] = [
    View {
        id: "chat",
        name: "Chat",
        icon: icons::MESSAGES_SQUARE,
        text: "Keep friends close in encrypted rooms. Reply in threads, react with emoji or send a voice message.",
    },
    View {
        id: "calls",
        name: "Calls",
        icon: icons::HEADPHONES,
        text: "Jump into a call right from the room. Share your screen or play a clip from your soundboard.",
    },
    View {
        id: "profiles",
        name: "Profiles",
        icon: icons::CIRCLE_USER_ROUND,
        text: "Pick your avatar, set a status and give your profile a splash of color. Switch accounts without signing out.",
    },
];

/// "Inside Diddy": three example views behind radio buttons. The inputs come first so the CSS
/// can show the checked view's label, text and illustration with sibling selectors.
fn features() -> Markup {
    let message = |name: &str, time: &str, text: &str, reaction: bool| {
        html! {
            div.message.(name.to_lowercase()) {
                (icons::avatar(name, 38))
                div {
                    strong { (name) } small { (time) }
                    p { (text) }
                    @if reaction {
                        span.reaction { (icon(icons::GAMEPAD_2, 16)) " 2" }
                    }
                }
            }
        }
    };
    html! {
        section.wrap.features #features aria-labelledby="inside" {
            @for (index, view) in VIEWS.iter().enumerate() {
                input.view-input type="radio" name="view" id={ "view-" (view.id) }
                    aria-controls={ "panel-" (view.id) } checked[index == 0];
            }
            div.copy {
                h2 #inside { "Inside Diddy" }
                div.controls {
                    @for view in &VIEWS {
                        label.(view.id) for={ "view-" (view.id) } { (icon(view.icon, 19)) (view.name) }
                    }
                }
                @for view in &VIEWS {
                    p.view-text.(view.id) { (view.text) }
                }
            }
            div.example {
                div.bar {
                    (icon(icons::HASH, 20)) "night-owls " (icon(icons::LOCK_KEYHOLE, 14)) (icon(icons::PHONE, 17))
                }
                div.panel.chat #panel-chat role="img" aria-label="Illustration of the Chat view in Diddy" {
                    div.messages {
                        (message("Mochi", "10:42 PM", "anyone still up for a game?", false))
                        (message("Luna", "10:43 PM", "one more round. just one.", true))
                        (message("Mochi", "10:43 PM", "that’s what you said two hours ago", false))
                    }
                    div.composer {
                        (icon(icons::CIRCLE_PLUS, 19)) "Send a message…" (icon(icons::SMILE, 19)) (icon(icons::SEND_HORIZONTAL, 19))
                    }
                }
                div.panel.calls #panel-calls role="img" aria-label="Illustration of the Calls view in Diddy" {
                    div.call {
                        @for name in ["Mochi", "Luna"] {
                            div { (icons::avatar(name, 66)) (name) }
                        }
                    }
                    div.toolbar {
                        @for tool in [icons::MIC, icons::VIDEO, icons::MONITOR_UP, icons::AUDIO_LINES, icons::PHONE_OFF] {
                            span { (icon(tool, 18)) }
                        }
                    }
                }
                div.panel.profiles #panel-profiles role="img" aria-label="Illustration of the Profiles view in Diddy" {
                    div.profile {
                        div.banner {}
                        (icons::avatar("Mochi", 76))
                        strong { "Mochi" }
                        p { "@mochi:example.org" }
                        span { (icon(icons::HEADPHONES, 16)) " Listening to rooftop radio" }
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
}

const SYSTEMS: [System; 3] = [
    System {
        name: "Windows",
        arch: "x64",
        format: Format::Windows,
        label: ".exe",
        logo: icons::windows,
    },
    System {
        name: "macOS",
        arch: "Apple silicon",
        format: Format::Mac,
        label: ".dmg",
        logo: icons::apple,
    },
    System {
        name: "Linux",
        arch: "x86_64",
        format: Format::AppImage,
        label: "AppImage",
        logo: icons::linux,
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
        main #top {
            (navigation(Page::Download))
            section.downloads aria-labelledby="download-title" {
                div.heading {
                    h1 #download-title { "Download Diddy" }
                    div.version {
                        @if let Some(release) = release {
                            span { (if release.nightly { "Nightly" } else { "Stable" }) }
                            a href=(release.page_url()) { (release.tag) (icon(icons::ARROW_UP_RIGHT, 14)) }
                        } @else {
                            "Desktop releases"
                        }
                    }
                }
                @if let Some(release) = release {
                    ul {
                        @for system in &SYSTEMS {
                            @let file = release.package(system.format);
                            li {
                                ((system.logo)())
                                div.system {
                                    h2 { (system.name) }
                                    p { (system.arch) " · " span { (megabytes(file.bytes)) } }
                                }
                                a.installer href=(file.url) aria-label={ "Download " (system.name) " " (system.label) } {
                                    (icon(icons::DOWNLOAD, 18)) (system.label)
                                }
                                @if system.format == Format::AppImage {
                                    div.formats {
                                        @for (format, label, title) in LINUX_ALTERNATIVES {
                                            a href=(release.package(format).url) title=(title) aria-label={ "Download Linux " (label) } {
                                                (icon(icons::DOWNLOAD, 14)) (label)
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    p.note {
                        @if release.nightly { "Nightly builds may have bugs. " }
                        "Windows and macOS may warn you about unsigned installers."
                    }
                } @else {
                    p.note role="status" {
                        "We couldn’t load the installers. You can still download Diddy from GitHub Releases."
                    }
                }
                div.links {
                    @if let Some(release) = release {
                        a href=(release.package(Format::Checksums).url) { (icon(icons::FILE_CHECK, 17)) "SHA-256 checksums" }
                    }
                    a href=(releases) { "All releases " (icon(icons::ARROW_UP_RIGHT, 16)) }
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

    fn assets() -> Assets {
        Assets {
            style: "/assets/style.0.css".into(),
            rooftop: "/assets/rooftop.0.webp".into(),
        }
    }

    #[test]
    fn home_has_no_scripts_and_links_its_assets() {
        let page = home(&assets());
        assert!(page.starts_with("<!DOCTYPE html>"));
        assert!(!page.contains("<script"));
        assert!(page.contains(r#"href="/assets/style.0.css""#));
        assert!(page.contains(r#"src="/assets/rooftop.0.webp""#));
        // Exactly the first view is selected.
        assert_eq!(page.matches(" checked").count(), 1);
        assert!(page.contains(r#"id="view-chat" aria-controls="panel-chat" checked"#));
        assert_eq!(page.matches("<details>").count(), QUESTIONS.len());
    }

    #[test]
    fn download_lists_every_package() {
        let data = serde_json::json!([release("v0.1.1-nightly.20261211.184", true)]);
        let picked = select_release(&data).expect("complete");
        let page = download(&assets(), Some(&picked));
        for format in Format::ALL {
            assert!(page.contains(&picked.package(format).url), "{format:?}");
        }
        assert!(page.contains("Nightly builds may have bugs."));
        assert!(page.contains("3.0 MB"));
        assert!(page.contains(">Nightly</span>"));
        assert!(!page.contains("<script"));
    }

    #[test]
    fn download_without_release_points_to_github() {
        let page = download(&assets(), None);
        assert!(page.contains("We couldn’t load the installers."));
        assert!(page.contains(r#"href="https://github.com/DiddyDevs/diddy/releases""#));
        assert!(!page.contains("SHA-256 checksums</a>"));
    }
}
