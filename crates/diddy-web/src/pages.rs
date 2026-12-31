//! The pages, rendered on the server. There is no JavaScript: the theme picker is a group of
//! radio buttons, and the CSS recolours the page and swaps the pictures for the checked one.
//! Until one is checked, the page follows the light or dark setting of the device.

use std::collections::HashMap;

use maud::{DOCTYPE, Html, html};

use crate::icons::{self, icon};
use crate::release::{Format, Package, REPOSITORY, Release};
use crate::rules::{Language, megabytes};
use crate::texts::{TAGLINE, Texts};

const SITE: &str = "https://diddy.zip";
const GITHUB: &str = "https://github.com/DiddyDevs/diddy";
const MAIL: &str = "mail@diddy.zip";
const NIX: &str = "nix run github:DiddyDevs/diddy/channel/nightly --accept-flake-config";
/// A first look at the command line on the download page.
const CLI: &str =
    "diddy message send Lounge \"The build is done\"\nclaude mcp add diddy -- diddy mcp";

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

/// Which version of a page: its language, and whether the visitor asked for that language by the
/// path. If so, the links keep it; otherwise the browser decides again on the next page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub language: Language,
    pub explicit: bool,
}

impl View {
    /// In the order of [`View::index`].
    pub const ALL: [Self; 4] = [
        Self::new(Language::English, false),
        Self::new(Language::English, true),
        Self::new(Language::German, false),
        Self::new(Language::German, true),
    ];

    const fn new(language: Language, explicit: bool) -> Self {
        Self { language, explicit }
    }

    pub fn index(self) -> usize {
        self.language as usize * 2 + usize::from(self.explicit)
    }

    /// The link to a page in this view.
    fn link(self, page: Page) -> String {
        if self.explicit {
            page.path_in(self.language)
        } else {
            page.path().to_owned()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Download,
}

impl Page {
    /// Where the browser picks the language.
    fn path(self) -> &'static str {
        match self {
            Self::Home => "/",
            Self::Download => "/download",
        }
    }

    fn path_in(self, language: Language) -> String {
        format!("/{}{}", language.tag(), self.path().trim_end_matches('/'))
    }

    fn title(self, texts: &Texts) -> &'static str {
        match self {
            Self::Home => texts.home_title,
            Self::Download => texts.download_title,
        }
    }

    fn description(self, texts: &Texts) -> &'static str {
        match self {
            Self::Home => texts.home_description,
            Self::Download => texts.download_description,
        }
    }
}

fn document(assets: &Assets, view: View, page: Page, body: Html) -> String {
    let texts = view.language.texts();
    let tag = view.language.tag();
    let url = format!("{SITE}{}", page.path_in(view.language));
    html! {
        (DOCTYPE)
        html lang=(tag) {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (page.title(texts)) }
                meta name="description" content=(page.description(texts));
                meta name="theme-color" media="(prefers-color-scheme: light)" content="#ff5c9e";
                meta name="theme-color" media="(prefers-color-scheme: dark)" content="#000000";
                link rel="canonical" href=(url);
                @for language in Language::ALL {
                    link rel="alternate" hreflang=(language.tag()) href={ (SITE) (page.path_in(language)) };
                }
                link rel="alternate" hreflang="x-default" href={ (SITE) (page.path()) };
                link rel="preload" href=(assets.url("bagel-fat-one.woff2")) as="font" type="font/woff2" crossorigin;
                link rel="preload" href=(assets.url("figtree.woff2")) as="font" type="font/woff2" crossorigin;
                @for (scheme, theme) in [("light", THEMES[0]), ("dark", THEMES[1])] {
                    link rel="preload" href=(assets.url(&format!("balloon-{theme}.webp"))) as="image"
                        type="image/webp" media={ "(prefers-color-scheme: " (scheme) ")" };
                }
                link rel="stylesheet" href=(assets.url("style.css"));
                link rel="license" href="/licenses.txt";
                link rel="icon" type="image/svg+xml" href="/favicon.svg";
                meta property="og:type" content="website";
                meta property="og:site_name" content="Diddy";
                meta property="og:locale" content=(match view.language {
                    Language::English => "en_US",
                    Language::German => "de_DE",
                });
                meta property="og:title" content=(page.title(texts));
                meta property="og:description" content=(texts.share_text);
                meta property="og:url" content=(url);
                meta property="og:image" content={ (SITE) "/og-yours.png" };
                meta property="og:image:width" content="1200";
                meta property="og:image:height" content="630";
                meta property="og:image:alt" content=(texts.share_image_alt);
                meta name="twitter:card" content="summary_large_image";
            }
            body #top {
                (navigation(view, page))
                (body)
                footer.site-footer {
                    div.wrap {
                        (brand(view, page))
                        a href={ "mailto:" (MAIL) } { (MAIL) }
                        a href=(GITHUB) { (texts.source_code) }
                        a href="/licenses.txt" { (texts.licenses) }
                    }
                }
            }
        }
    }
    .into_string()
}

fn brand(view: View, page: Page) -> Html {
    let home = view.link(Page::Home);
    html! {
        a.brand href=(if page == Page::Home { "#top" } else { &home }) aria-label=(view.language.texts().home_label) {
            img src="/favicon.svg" width="40" height="40" alt="";
            "Diddy"
        }
    }
}

fn navigation(view: View, page: Page) -> Html {
    let texts = view.language.texts();
    let home = match page {
        Page::Home => String::new(),
        Page::Download => view.link(Page::Home),
    };
    let (other, name) = match view.language {
        Language::English => (Language::German, "Deutsch"),
        Language::German => (Language::English, "English"),
    };
    html! {
        header.wrap.site-header {
            (brand(view, page))
            nav aria-label=(texts.nav_label) {
                a href={ (home) "#calls" } { (texts.nav_calls) }
                a href={ (home) "#features" } { (texts.nav_features) }
                a href={ (home) "#faq" } { (texts.nav_faq) }
            }
            div.controls {
                a href=(page.path_in(other)) lang=(other.tag()) hreflang=(other.tag()) { (name) }
                a href=(GITHUB) aria-label=(texts.github_label) { (icons::github(24)) }
            }
        }
    }
}

/// The themes of the app that the page can wear. The first is the page's own in light mode, the
/// second in dark mode; the styles say so as well.
const THEMES: [&str; 6] = ["diddy", "daaark", "butter", "easter", "newyear", "green"];

/// The letter in the colours of `themes`.
fn balloon(assets: &Assets, themes: &[&str]) -> Html {
    html! {
        div.balloon {
            @for theme in themes {
                img.themed.(theme) src=(assets.url(&format!("balloon-{theme}.webp")))
                    width="1200" height="1200" alt="" loading="lazy";
            }
        }
    }
}

/// One of the crew that also chats in the screenshots.
fn face(assets: &Assets, name: &str) -> Html {
    html! {
        img.face src=(assets.url(&format!("face-{name}.webp"))) width="96" height="96" alt="" loading="lazy";
    }
}

const CALL_ICONS: [icons::Icon; 5] = [
    icons::SPADE,
    icons::TV,
    icons::MONITOR_UP,
    icons::AUDIO_LINES,
    icons::SMARTPHONE,
];
const FEATURE_FACES: [&str; 3] = ["mochi", "kiki", "ferris"];
const QUESTION_FACES: [&str; 5] = ["otis", "luna", "pixel", "kiki", "wren"];

/// The landing page; also the body of the 404 response.
pub fn home(assets: &Assets, view: View) -> String {
    let texts = view.language.texts();
    let tag = view.language.tag();
    let download = view.link(Page::Download);
    let body = html! {
        main {
            section.hero aria-labelledby="headline" {
                div.wrap.stage {
                    div.intro {
                        h1 #headline lang="en" { (TAGLINE) }
                        p { (texts.intro) }
                        div.actions {
                            a.button href=(download) { (icon(icons::DOWNLOAD, 20)) (texts.download) }
                            a.button.quiet href=(GITHUB) { (icons::github(20)) "GitHub" }
                        }
                        fieldset.themes {
                            legend { (texts.theme_legend) }
                            @for (theme, name) in THEMES.iter().zip(texts.themes) {
                                label.(theme) {
                                    input type="radio" name="theme" id={ "theme-" (theme) };
                                    span { (name) }
                                }
                            }
                        }
                    }
                    (balloon(assets, &THEMES))
                }
                div.wrap.window {
                    @for (theme, name) in THEMES.iter().zip(texts.themes) {
                        @let large = assets.url(&format!("app-{tag}-{theme}-2400.webp"));
                        @let small = assets.url(&format!("app-{tag}-{theme}-1280.webp"));
                        img.themed.(theme) src=(large) srcset={ (small) " 1280w, " (large) " 2400w" }
                            sizes="(max-width: 700px) 900px, (max-width: 1360px) 92vw, 1240px"
                            width="2400" height="1520" loading="lazy" alt={ (texts.window_alt) (name) };
                    }
                }
            }
            (calls(assets, view.language))
            section.features #features aria-labelledby="features-title" {
                div.wrap {
                    h2 #features-title { (texts.features_title) }
                    @for (name, (title, text)) in FEATURE_FACES.iter().zip(texts.features) {
                        article { (face(assets, name)) h3 { (title) } p { (text) } }
                    }
                }
            }
            section.faq #faq aria-labelledby="questions" {
                div.wrap {
                    h2 #questions { (texts.faq_title) }
                    div.chat {
                        @for (name, (question, answer)) in QUESTION_FACES.iter().zip(texts.questions) {
                            div.ask { (face(assets, name)) h3 { (question) } }
                            div.reply { p { (answer) } (face(assets, "juno")) }
                        }
                    }
                }
            }
            section.finale aria-labelledby="get" {
                div.wrap {
                    h2 #get { (texts.finale) }
                    div.actions {
                        @for system in &systems(texts) {
                            a.button href=(download) { ((system.logo)()) (system.name) }
                        }
                        a.button href=(download) { (icons::phone()) (texts.ios_name) }
                    }
                }
                img.crew src=(assets.url("crew.webp")) width="2400" height="520" loading="lazy" alt=(texts.crew_alt);
            }
        }
    };
    document(assets, view, Page::Home, body)
}

fn calls(assets: &Assets, language: Language) -> Html {
    let texts = language.texts();
    let tag = language.tag();
    let large = assets.url(&format!("call-{tag}-2000.webp"));
    let small = assets.url(&format!("call-{tag}-1100.webp"));
    html! {
        section.calls #calls aria-labelledby="calls-title" {
            div.wrap {
                h2 #calls-title { (texts.calls_title) }
                div.pictures {
                    img.call src=(large) srcset={ (small) " 1100w, " (large) " 2000w" }
                        sizes="(max-width: 700px) 92vw, 980px" width="2000" height="1267" loading="lazy"
                        alt=(texts.call_alt);
                    img.poker src=(assets.url(&format!("poker-{tag}.webp"))) width="1400" height="891"
                        loading="lazy" alt=(texts.poker_alt);
                }
                ul {
                    @for (symbol, (title, text)) in CALL_ICONS.iter().zip(texts.calls) {
                        li { (icon(*symbol, 28)) h3 { (title) } p { (text) } }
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
    logo: fn() -> Html,
    /// The files the button does not offer, listed under it.
    rows: Vec<Row>,
    /// How to start an installer that is not code-signed.
    warning: Option<&'static str>,
}

/// A line of further downloads under a card's button.
struct Row {
    label: &'static str,
    title: Option<&'static str>,
    links: Vec<Link>,
}

struct Link {
    format: Format,
    text: &'static str,
    /// Format and architecture: the text alone repeats from row to row.
    name: String,
}

/// A Linux format in both architectures.
fn linux_row(label: &'static str, title: &'static str, x64: Format, arm: Format) -> Row {
    let link = |format, arch: &'static str| Link {
        format,
        text: arch,
        name: format!("{label} {arch}"),
    };
    Row {
        label,
        title: Some(title),
        links: vec![link(x64, "x86_64"), link(arm, "ARM64")],
    }
}

fn systems(texts: &Texts) -> [System; 3] {
    [
        System {
            name: "Windows",
            arch: "x64",
            format: Format::Windows,
            label: ".exe",
            logo: icons::windows,
            rows: vec![Row {
                label: "ARM64",
                title: None,
                links: vec![Link {
                    format: Format::WindowsArm,
                    text: ".exe",
                    name: ".exe ARM64".to_owned(),
                }],
            }],
            warning: Some(texts.windows_warning),
        },
        System {
            name: "macOS",
            arch: texts.apple_silicon,
            format: Format::Mac,
            label: ".dmg",
            logo: icons::apple,
            rows: Vec::new(),
            warning: Some(texts.mac_warning),
        },
        System {
            name: "Linux",
            arch: "x86_64",
            format: Format::AppImage,
            label: "AppImage",
            logo: icons::linux,
            rows: vec![
                linux_row(
                    "AppImage",
                    texts.appimage,
                    Format::AppImage,
                    Format::AppImageArm,
                ),
                linux_row(".deb", texts.deb, Format::Deb, Format::DebArm),
                linux_row(".rpm", texts.rpm, Format::Rpm, Format::RpmArm),
                linux_row(
                    "Flatpak",
                    texts.flatpak,
                    Format::Flatpak,
                    Format::FlatpakArm,
                ),
                Row {
                    label: ".pkg.tar.zst",
                    title: Some(texts.arch),
                    links: vec![Link {
                        format: Format::Arch,
                        text: "x86_64",
                        name: ".pkg.tar.zst x86_64".to_owned(),
                    }],
                },
            ],
            warning: None,
        },
    ]
}

/// One download on the download page.
struct Card<'a> {
    logo: Html,
    name: &'a str,
    /// What it runs on; the size follows it.
    detail: &'a str,
    file: &'a Package,
    /// The kind of file, on the button.
    label: &'a str,
    below: Html,
}

/// A system's card, if `release` has its main installer.
fn system_card(
    language: Language,
    texts: &Texts,
    release: &Release,
    system: &System,
) -> Option<Html> {
    let file = release.package(system.format)?;
    let below = html! {
        @if !system.rows.is_empty() {
            div.formats {
                @for row in &system.rows {
                    @let links: Vec<_> = row
                        .links
                        .iter()
                        .filter_map(|link| release.package(link.format).map(|package| (link, package)))
                        .collect();
                    @if !links.is_empty() {
                        div {
                            strong { (row.label) }
                            @if let Some(title) = row.title {
                                span { (title) }
                            }
                            @for (link, package) in links {
                                a href=(package.url)
                                    aria-label={ (texts.download) ": " (link.name) } {
                                    (link.text)
                                }
                            }
                        }
                    }
                }
            }
        }
        @if let Some(warning) = system.warning {
            p.warning { (warning) }
        }
    };
    Some(card(
        language,
        Card {
            logo: (system.logo)(),
            name: system.name,
            detail: system.arch,
            file,
            label: system.label,
            below,
        },
    ))
}

fn card(language: Language, card: Card) -> Html {
    let download = language.texts().download;
    html! {
        li {
            (card.logo)
            h2 { (card.name) }
            p { (card.detail) ", " (megabytes(card.file.bytes, language)) }
            a.button href=(card.file.url) aria-label={ (download) ": " (card.name) " " (card.label) } {
                (icon(icons::DOWNLOAD, 20)) (card.label)
            }
            (card.below)
        }
    }
}

/// The download page with the installers of `release`, or a link to GitHub when there is none.
pub fn download(assets: &Assets, view: View, release: Option<&Release>) -> String {
    let texts = view.language.texts();
    let body = html! {
        main.download {
            div.wrap.stage {
                div.intro {
                    h1 { (texts.download_headline) }
                    @if let Some(release) = release {
                        p {
                            strong { (if release.nightly { texts.nightly } else { texts.stable }) }
                            " " a href=(release.page_url()) { (release.tag) }
                            @if release.nightly { br; (texts.nightly_note) }
                        }
                    }
                }
                (balloon(assets, &THEMES[..2]))
            }
            div.wrap.sheet {
                @if let Some(release) = release {
                    ul {
                        @for system in &systems(texts) {
                            @if let Some(card) = system_card(view.language, texts, release, system) {
                                (card)
                            }
                        }
                        @if let Some(ios) = &release.ios {
                            @let below = html! {
                                // Another release has its own checksums: say which one this is.
                                @if ios.tag != release.tag {
                                    p { a href=(ios.page_url()) { (ios.tag) } }
                                }
                                p.warning { (texts.ios_warning) }
                            };
                            (card(view.language, Card {
                                logo: icons::phone(),
                                name: texts.ios_name,
                                detail: texts.ios_version,
                                file: &ios.package,
                                label: ".ipa",
                                below,
                            }))
                        }
                    }
                } @else {
                    p.missing role="status" { (texts.no_release) }
                }
                div.panel {
                    h2 { (texts.cli_title) }
                    p { (texts.cli_text) }
                    pre tabindex="0" { code { (CLI) } }
                    a href={ (GITHUB) "/blob/main/docs/command-line.md" } { (texts.cli_link) }
                }
                div.panel {
                    h2 { (texts.nix_title) }
                    pre tabindex="0" { code { (NIX) } }
                    a href={ (GITHUB) "/blob/main/docs/install.md#nix-and-nixos" } { (texts.nix_link) }
                }
                div.panel {
                    h2 { (texts.browser_title) }
                    p { (texts.browser_text) }
                    a href={ (GITHUB) "/tree/main/crates/diddy-browser-server#readme" } { (texts.browser_link) }
                }
                div.links {
                    @if let Some(checksums) = release.and_then(|release| release.package(Format::Checksums)) {
                        a href=(checksums.url) { (texts.checksums) }
                    }
                    a href={ "https://github.com/" (REPOSITORY) "/releases" } { (texts.all_releases) }
                }
            }
        }
    };
    document(assets, view, Page::Download, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::{
        select_release,
        tests::{release, release_with_ipa},
    };

    const ENGLISH: View = View::ALL[0];
    const GERMAN: View = View::ALL[3];

    #[test]
    fn views_know_their_place() {
        for (index, view) in View::ALL.into_iter().enumerate() {
            assert_eq!(view.index(), index);
        }
    }

    #[test]
    fn home_has_no_scripts_and_leaves_the_theme_to_the_device() {
        for view in View::ALL {
            let page = home(&Assets::default(), view);
            assert!(page.starts_with("<!DOCTYPE html>"));
            assert!(!page.contains("<script"));
            assert!(!page.contains(" checked"));
        }
    }

    #[test]
    fn section_navigation_reaches_home_from_both_pages() {
        for view in View::ALL {
            let page = home(&Assets::default(), view);
            for (source, prefix) in [
                (Page::Home, String::new()),
                (Page::Download, view.link(Page::Home)),
            ] {
                let header = navigation(view, source).into_string();
                let nav = header
                    .split_once("<nav ")
                    .unwrap()
                    .1
                    .split_once("</nav>")
                    .unwrap()
                    .0;
                assert_eq!(nav.matches("<a ").count(), 3);
                for id in ["calls", "features", "faq"] {
                    assert!(page.contains(&format!(r#"id="{id}""#)));
                    assert!(nav.contains(&format!(r#"href="{prefix}#{id}""#)));
                }
            }
        }
    }

    #[test]
    fn links_keep_a_language_that_was_asked_for() {
        let page = home(&Assets::default(), ENGLISH);
        assert!(page.contains(r#"<html lang="en">"#));
        assert!(page.contains(r#"href="/download""#));
        assert!(page.contains(r#"href="/de" lang="de""#));

        let page = home(&Assets::default(), GERMAN);
        assert!(page.contains(r#"<html lang="de">"#));
        assert!(page.contains(r#"href="/de/download""#));
        assert!(!page.contains(r#"href="/download""#));
        assert!(page.contains(r#"href="/en" lang="en""#));

        let page = download(&Assets::default(), GERMAN, None);
        assert!(page.contains(r##"href="/de#faq""##));
        assert!(page.contains(r#"href="/en/download" lang="en""#));
        assert!(page.contains(r#"rel="canonical" href="https://diddy.zip/de/download""#));
        assert!(page.contains(r#"hreflang="x-default" href="https://diddy.zip/download""#));
    }

    /// The CSS shows a theme's pictures and colours by its id; one it does not know would leave
    /// the page without a picture.
    #[test]
    fn the_styles_know_every_theme() {
        let style = include_str!("style.css");
        for id in THEMES {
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
        for view in View::ALL {
            let page = download(&Assets::default(), view, Some(&picked));
            for format in Format::ALL {
                assert!(
                    page.contains(&picked.package(format).expect("package").url),
                    "{format:?}"
                );
            }
            assert!(page.contains("<strong>Nightly</strong>"));
            assert!(!page.contains("<script"));
        }
        let page = download(&Assets::default(), ENGLISH, Some(&picked));
        assert!(page.contains("Nightly builds may have bugs."));
        assert!(page.contains("3.0 MB"));
        assert!(page.contains(r#"<strong>.pkg.tar.zst</strong><span>Arch Linux</span>"#));
        assert!(page.contains(r#"aria-label="Download: .pkg.tar.zst x86_64""#));
        let page = download(&Assets::default(), GERMAN, Some(&picked));
        assert!(page.contains("Nightly-Versionen können Fehler haben."));
        assert!(page.contains("3,0 MB"));
    }

    #[test]
    fn download_omits_the_arch_row_when_the_package_is_missing() {
        let mut data = serde_json::json!([release("v0.1.0-nightly3", true)]);
        data[0]["assets"]
            .as_array_mut()
            .expect("assets")
            .retain(|asset| {
                !asset["name"]
                    .as_str()
                    .expect("name")
                    .ends_with("-x86_64.pkg.tar.zst")
            });
        let picked = select_release(&data).expect("complete without Arch");
        let page = download(&Assets::default(), ENGLISH, Some(&picked));
        assert!(!page.contains(".pkg.tar.zst"));
        assert!(page.contains(".flatpak"));
        assert!(page.contains("SHA256SUMS"));
    }

    #[test]
    fn download_links_have_distinct_names() {
        let data = serde_json::json!([release_with_ipa("v0.1.0", false)]);
        let picked = select_release(&data).expect("complete");
        for view in View::ALL {
            let page = download(&Assets::default(), view, Some(&picked));
            let names: Vec<&str> = page
                .split(r#"aria-label=""#)
                .skip(1)
                .filter_map(|rest| rest.split('"').next())
                .filter(|name| name.starts_with(view.language.texts().download))
                .collect();
            // Every installer, the AppImage a second time in its row, and the iPhone app: the
            // checksums are not a download button.
            assert_eq!(names.len(), Format::ALL.len() + 1, "{names:?}");
            let distinct: std::collections::HashSet<_> = names.iter().collect();
            assert_eq!(distinct.len(), names.len(), "{names:?}");
        }
    }

    #[test]
    fn download_offers_the_iphone_app() {
        let data = serde_json::json!([release_with_ipa("v0.1.0-nightly3", true)]);
        let picked = select_release(&data).expect("complete");
        let ios = picked.ios.as_ref().expect("an ipa");
        let page = download(&Assets::default(), ENGLISH, Some(&picked));
        assert!(page.contains(&ios.package.url));
        assert!(page.contains(r#"aria-label="Download: iPhone and iPad .ipa""#));
        assert!(page.contains("iOS 16 or newer, 8.0 MB"));
        // Only the line under the headline names the release.
        assert_eq!(page.matches(&picked.page_url()).count(), 1);
    }

    #[test]
    fn download_names_the_older_release_of_the_iphone_app() {
        let data = serde_json::json!([
            release("v0.1.0-nightly3", true),
            release_with_ipa("v0.1.0-nightly2", true),
        ]);
        let picked = select_release(&data).expect("complete");
        let ios = picked.ios.as_ref().expect("an ipa");
        let page = download(&Assets::default(), GERMAN, Some(&picked));
        assert!(page.contains(&format!(
            r#"<a href="{}">v0.1.0-nightly2</a>"#,
            ios.page_url()
        )));
    }

    #[test]
    fn download_without_an_ipa_has_no_iphone_card() {
        let data = serde_json::json!([release("v0.1.0", false)]);
        let picked = select_release(&data).expect("complete");
        let page = download(&Assets::default(), ENGLISH, Some(&picked));
        assert!(!page.contains(".ipa"));
        assert!(!page.contains("iOS 16"));
    }

    #[test]
    fn both_languages_share_the_brand_and_link_to_the_guides() {
        for view in View::ALL {
            let page = home(&Assets::default(), view);
            assert!(page.contains(r#"<h1 id="headline" lang="en">Make Matrix yours.</h1>"#));
            assert!(page.contains("/og-yours.png"));
            let install = download(&Assets::default(), view, None);
            assert!(install.contains("/blob/main/docs/install.md#nix-and-nixos"));
            assert!(install.contains(match view.language {
                Language::English => "It supports calls, voice messages",
                Language::German => "Anrufe, Sprachnachrichten",
            }));
        }
    }

    #[test]
    fn download_always_shows_the_browser_client() {
        let data = serde_json::json!([release_with_ipa("v0.1.0", false)]);
        let picked = select_release(&data).expect("complete");
        for view in View::ALL {
            for release in [Some(&picked), None] {
                let page = download(&Assets::default(), view, release);
                assert!(page.contains(view.language.texts().browser_text));
                assert!(page.contains(
                    r#"href="https://github.com/DiddyDevs/diddy/tree/main/crates/diddy-browser-server#readme""#
                ));
            }
        }
    }

    #[test]
    fn download_without_release_points_to_github() {
        let page = download(&Assets::default(), ENGLISH, None);
        assert!(page.contains("We couldn’t load the installers."));
        assert!(page.contains(r#"href="https://github.com/DiddyDevs/diddy/releases""#));
        assert!(!page.contains("SHA-256 checksums</a>"));
    }
}
