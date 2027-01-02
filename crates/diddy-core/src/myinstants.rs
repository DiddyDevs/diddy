#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use reqwest::Url;

use crate::link_preview::decode_entities;
use crate::service::{Core, CoreFuture};

const ORIGIN: &str = "https://www.myinstants.com";
const HOSTS: [&str; 2] = ["www.myinstants.com", "myinstants.com"];
const SOUND_PREFIX: &str = "/media/sounds/";
/// Longer paths are nothing the site hands out.
const MAX_PATH_BYTES: usize = 300;
const MAX_HTML_BYTES: usize = 3 * 1024 * 1024;
const MAX_AUDIO_BYTES: usize = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: usize = 5;
/// A normal results page has at least this many sounds (36 today); a shorter
/// one is the last.
const FULL_PAGE: usize = 20;

/// A sound of the site.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sound {
    /// Path of the sound file, such as `/media/sounds/xyz.mp3`.
    pub path: String,
    pub name: String,
}

/// One page of search results.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SearchPage {
    pub sounds: Vec<Sound>,
    pub has_next: bool,
}

/// What was typed into the search field.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Target {
    /// A search term, or the link of a search.
    Search { term: String, page: u32 },
    /// The link of a single sound's page.
    Instant { url: String },
}

/// Accepts a search term, a MyInstants search link or the link of a single
/// sound. `None` for nothing and for links that lead elsewhere.
pub fn parse_input(input: &str) -> Option<Target> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Some(Target::Search {
            term: text.to_owned(),
            page: 1,
        });
    }
    let url = Url::parse(text).ok()?;
    if !url.host_str().is_some_and(|host| HOSTS.contains(&host)) {
        return None;
    }
    let path = url.path();
    if path.trim_end_matches('/').ends_with("/search") {
        let query = |key: &str| {
            url.query_pairs()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.trim().to_owned())
        };
        let term = query("name").filter(|term| !term.is_empty())?;
        let page = query("page")
            .and_then(|page| page.parse().ok())
            .unwrap_or(1)
            .max(1);
        return Some(Target::Search { term, page });
    }
    path.contains("/instant/").then(|| Target::Instant {
        url: format!("{ORIGIN}{path}"),
    })
}

/// The address of one page of search results.
pub fn search_url(term: &str, page: u32) -> String {
    let mut url = format!("{ORIGIN}/en/search/");
    if let Ok(with_query) =
        Url::parse_with_params(&url, [("name", term), ("page", &page.to_string())])
    {
        url = with_query.into();
    }
    url
}

/// Whether `path` is a sound file of the site: the only thing a page, a link
/// or another device may make this one download.
pub fn is_sound_path(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES
        && path
            .strip_prefix(SOUND_PREFIX)
            .is_some_and(|file| !file.is_empty())
        && !path.contains(['?', '#', '\\'])
        && !path.contains("..")
        && !path.chars().any(char::is_control)
}

/// The file extension of a sound path in lower case, `mp3` without one.
pub fn sound_extension(path: &str) -> String {
    path.rsplit('/')
        .next()
        .and_then(|file| file.rsplit_once('.'))
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .filter(|extension| !extension.is_empty())
        .unwrap_or_else(|| "mp3".to_owned())
}

/// The sounds of a page of search results, in the order of the site.
pub fn parse_search(html: &str) -> SearchPage {
    let mut sounds: Vec<Sound> = Vec::new();
    // The file of the result being read; its name follows it.
    let mut path = None;
    for tag in tags(html) {
        if tag.name == "div" && tag.has_class("instant") {
            path = None;
        } else if tag.name == "button" && tag.has_class("small-button") {
            path = tag.attr("onclick").as_deref().and_then(played_path);
        } else if tag.name == "a"
            && tag.has_class("instant-link")
            && let Some(path) = path.take()
        {
            let name = element_text(&html[tag.end..], "a");
            if !name.is_empty() && !sounds.iter().any(|sound| sound.path == path) {
                sounds.push(Sound { path, name });
            }
        }
    }
    let has_next = has_next_page(html, sounds.len());
    SearchPage { sounds, has_next }
}

/// Whether another page of results may follow. The site loads further pages
/// by scrolling and no longer has a `rel="next"` link, so a full page counts
/// as "there is more". The link is still honoured in case it comes back.
fn has_next_page(html: &str, sounds: usize) -> bool {
    sounds >= FULL_PAGE
        || tags(html).any(|tag| {
            tag.attr("rel")
                .is_some_and(|rel| rel.eq_ignore_ascii_case("next"))
        })
}

/// The sound of its own page at `url`.
pub fn parse_instant(html: &str, url: &str) -> Option<Sound> {
    // The big button comes first; the recommendations below play others.
    let path = tags(html).find_map(|tag| tag.attr("onclick").as_deref().and_then(played_path))?;
    let title = tags(html)
        .find(|tag| tag.name == "h1")
        .map(|tag| element_text(&html[tag.end..], "h1"))
        .filter(|title| !title.is_empty());
    let name = title.unwrap_or_else(|| {
        url.split('/')
            .rfind(|part| !part.is_empty())
            .unwrap_or("sound")
            .to_owned()
    });
    Some(Sound { path, name })
}

/// Adds the sounds of page `number` to those shown, and says which page
/// loads next. A page with nothing new means the site repeats itself: that
/// is the end.
pub fn add_page(shown: &mut Vec<Sound>, page: SearchPage, number: u32) -> Option<u32> {
    let before = shown.len();
    for sound in page.sounds {
        if !shown.iter().any(|known| known.path == sound.path) {
            shown.push(sound);
        }
    }
    (page.has_next && shown.len() > before).then(|| number.saturating_add(1))
}

/// The file of `play('/media/sounds/…', …)`.
fn played_path(onclick: &str) -> Option<String> {
    let rest = onclick.split_once("play('")?.1;
    let path = rest.split_once('\'')?.0;
    is_sound_path(path).then(|| path.to_owned())
}

/// The text up to `</name>`, without inner tags, entities decoded and
/// whitespace collapsed.
fn element_text(html: &str, name: &str) -> String {
    let inner = html.split(&format!("</{name}>")).next().unwrap_or_default();
    let mut text = String::new();
    let mut rest = inner;
    for tag in tags(inner) {
        let start = inner.len() - rest.len();
        if tag.start >= start {
            text.push_str(&inner[start..tag.start]);
            rest = &inner[tag.end..];
        }
    }
    text.push_str(rest);
    decode_entities(&text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// An opening or closing tag.
struct Tag<'a> {
    /// Lower case in the pages read here; closing tags have an empty name.
    name: &'a str,
    attributes: &'a str,
    /// Where it starts and where the text after it begins.
    start: usize,
    end: usize,
}

impl Tag<'_> {
    /// The value of an attribute, entities decoded.
    fn attr(&self, wanted: &str) -> Option<String> {
        let mut rest = self.attributes;
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
            if rest.is_empty() {
                return None;
            }
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '=' || c == '/')
                .unwrap_or(rest.len())
                // A stray `=` is a name of its own, so the loop moves on.
                .max(1);
            let (name, after) = rest.split_at_checked(end)?;
            rest = after.trim_start();
            let mut value = "";
            if let Some(after) = rest.strip_prefix('=') {
                let after = after.trim_start();
                (value, rest) = match after.chars().next() {
                    Some(quote @ ('"' | '\'')) => {
                        after[1..].split_once(quote).unwrap_or((&after[1..], ""))
                    }
                    _ => after.split_at(after.find(char::is_whitespace).unwrap_or(after.len())),
                };
            }
            if name.eq_ignore_ascii_case(wanted) {
                return Some(decode_entities(value));
            }
        }
    }

    fn has_class(&self, class: &str) -> bool {
        self.attr("class")
            .is_some_and(|classes| classes.split_whitespace().any(|c| c == class))
    }
}

/// The tags of a page in order. Enough for the few elements read here: a `>`
/// inside a quoted attribute does not end the tag.
fn tags(html: &str) -> impl Iterator<Item = Tag<'_>> {
    let mut from = 0;
    std::iter::from_fn(move || {
        loop {
            let start = from + html.get(from..)?.find('<')?;
            let body = &html[start + 1..];
            let closing = body.starts_with('/');
            if !closing && !body.starts_with(|c: char| c.is_ascii_alphabetic()) {
                from = start + 1;
                continue;
            }
            let mut quote = None;
            let mut after_equals = false;
            let close = body.char_indices().find_map(|(index, c)| match quote {
                Some(open) => {
                    if c == open {
                        quote = None;
                    }
                    None
                }
                None if c == '>' => Some(index),
                None => {
                    if after_equals && (c == '"' || c == '\'') {
                        quote = Some(c);
                    }
                    after_equals = c == '=' || (after_equals && c.is_whitespace());
                    None
                }
            })?;
            let end = start + 1 + close + 1;
            from = end;
            let inside = &body[..close];
            let name_end = if closing {
                0
            } else {
                inside
                    .find(|c: char| c.is_whitespace() || c == '/')
                    .unwrap_or(inside.len())
            };
            return Some(Tag {
                name: &inside[..name_end],
                attributes: &inside[name_end..],
                start,
                end,
            });
        }
    })
}

// ---------------------------------------------------------------------------
// Network

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.host_str().is_some_and(|host| HOSTS.contains(&host))
}

#[cfg(not(target_family = "wasm"))]
fn client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = diddy_proxy::client()
        .user_agent("Diddy/1.0 (soundboard import)")
        .timeout(TIMEOUT)
        // Redirects must stay on myinstants.com as well.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < MAX_REDIRECTS && allowed(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

async fn get(url: &str) -> Result<reqwest::Response> {
    let url = Url::parse(url)?;
    ensure!(
        allowed(&url),
        diddy_i18n::t!("Only https://myinstants.com links are read.")
    );
    #[cfg(not(target_family = "wasm"))]
    let request = client()?.get(url);
    #[cfg(target_family = "wasm")]
    let request = {
        let origin = web_sys::window()
            .and_then(|window| window.location().origin().ok())
            .context("Missing browser origin")?;
        diddy_proxy::client()
            .build()?
            .get(format!(
                "{origin}/myinstants{}",
                url.as_str()
                    .strip_prefix(ORIGIN)
                    .context("Invalid MyInstants URL")?
            ))
            .fetch_credentials_omit()
            .timeout(TIMEOUT)
    };
    request
        .send()
        .await
        .context(diddy_i18n::t!("Could not reach MyInstants"))
}

async fn read_at_most(response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    use futures_util::TryStreamExt as _;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.try_next().await? {
        ensure!(
            body.len() + chunk.len() <= limit,
            diddy_i18n::t!("The file on MyInstants is too large.")
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn check_status(response: &reqwest::Response) -> Result<()> {
    if !response.status().is_success() {
        bail!(diddy_i18n::t!(
            "MyInstants answered {{status}}.",
            status = response.status()
        ));
    }
    Ok(())
}

async fn page_html(response: reqwest::Response) -> Result<String> {
    check_status(&response)?;
    let body = read_at_most(response, MAX_HTML_BYTES).await?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

impl Core {
    /// One page of the results for `term`, empty when there are none.
    pub fn myinstants_search(&self, term: String, page: u32) -> CoreFuture<SearchPage> {
        self.run(async move {
            let response = get(&search_url(&term, page)).await?;
            // The site answers 404 for a search without results and for a
            // page past the last one.
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                return Ok(SearchPage::default());
            }
            Ok(parse_search(&page_html(response).await?))
        })
    }

    /// The sound of the page at `url` (a [`Target::Instant`]).
    pub fn myinstants_instant(&self, url: String) -> CoreFuture<Sound> {
        self.run(async move {
            let html = page_html(get(&url).await?).await?;
            parse_instant(&html, &url).context(diddy_i18n::t!("No sound found on that page."))
        })
    }

    /// The sound file at `path`.
    pub fn myinstants_download(&self, path: String) -> CoreFuture<Vec<u8>> {
        self.run(async move {
            ensure!(
                is_sound_path(&path),
                diddy_i18n::t!("Not a MyInstants sound.")
            );
            let response = get(&format!("{ORIGIN}{path}")).await?;
            check_status(&response)?;
            let audio = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|kind| kind.starts_with("audio/"));
            ensure!(audio, diddy_i18n::t!("Not an audio file."));
            read_at_most(response, MAX_AUDIO_BYTES).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = include_str!("fixtures/myinstants-search.html");
    const INSTANT: &str = include_str!("fixtures/myinstants-instant.html");

    fn sound(path: &str, name: &str) -> Sound {
        Sound {
            path: path.into(),
            name: name.into(),
        }
    }

    fn search(term: &str, page: u32) -> Option<Target> {
        Some(Target::Search {
            term: term.into(),
            page,
        })
    }

    #[test]
    fn a_term_and_a_search_link_search() {
        assert_eq!(parse_input("  air horn "), search("air horn", 1));
        assert_eq!(
            parse_input("https://www.myinstants.com/en/search/?name=air+horn&page=3"),
            search("air horn", 3)
        );
        assert_eq!(
            parse_input("HTTPS://myinstants.com/search?name=bruh&page=0"),
            search("bruh", 1)
        );
        // A link without a scheme is a term, as before.
        assert_eq!(
            parse_input("myinstants.com/x"),
            search("myinstants.com/x", 1)
        );
    }

    #[test]
    fn a_sound_link_opens_that_sound_on_the_www_host() {
        assert_eq!(
            parse_input("http://myinstants.com/en/instant/dj-airhorn/?utm=1#top"),
            Some(Target::Instant {
                url: "https://www.myinstants.com/en/instant/dj-airhorn/".into()
            })
        );
    }

    #[test]
    fn nothing_and_other_links_are_not_input() {
        for input in [
            "",
            "   ",
            "https://example.org/en/instant/dj-airhorn/",
            "https://www.myinstants.com.example.org/en/instant/x/",
            "https://www.myinstants.com/en/index/",
            "https://www.myinstants.com/en/search/?name=%20",
            "https://",
        ] {
            assert_eq!(parse_input(input), None, "{input}");
        }
    }

    #[test]
    fn the_search_address_escapes_the_term() {
        assert_eq!(
            search_url("rock & roll", 2),
            "https://www.myinstants.com/en/search/?name=rock+%26+roll&page=2"
        );
    }

    #[test]
    fn only_sound_files_of_the_site_are_sound_paths() {
        assert!(is_sound_path("/media/sounds/airhorn.mp3"));
        for path in [
            "/media/sounds/",
            "/media/images/heart.svg",
            "/media/sounds/../../x",
            "/media/sounds/a.mp3?x=1",
            "/media/sounds/a.mp3#x",
            "/media/sounds/a\\b.mp3",
            "/media/sounds/a\n.mp3",
            "https://example.org/media/sounds/a.mp3",
        ] {
            assert!(!is_sound_path(path), "{path}");
        }
        assert!(!is_sound_path(&format!(
            "/media/sounds/{}.mp3",
            "a".repeat(MAX_PATH_BYTES)
        )));
        assert_eq!(sound_extension("/media/sounds/a.b.WAV"), "wav");
        assert_eq!(sound_extension("/media/sounds/noise"), "mp3");
    }

    #[test]
    fn a_results_page_lists_its_sounds_in_order() {
        let page = parse_search(SEARCH);
        assert_eq!(
            page.sounds,
            [
                sound(
                    "/media/sounds/dj-airhorn-sound-effect-kingbeatz_1.mp3",
                    "DJ Airhorn"
                ),
                sound("/media/sounds/rocknroll.mp3", "rock'n'roll"),
                sound("/media/sounds/mlg-airhorn-d.mp3", "MLG AIRHORN! :>"),
            ]
        );
        // Three results are not a full page.
        assert!(!page.has_next);
    }

    #[test]
    fn a_full_page_or_a_next_link_has_more() {
        let result = |n: usize| {
            format!(
                "<div class=\"instant\"><button class=\"small-button\" \
                 onclick=\"play('/media/sounds/{n}.mp3', 'l', 's')\"></button>\
                 <a class=\"instant-link\" href=\"#\">Sound <b>{n}</b></a></div>"
            )
        };
        let full: String = (0..FULL_PAGE).map(result).collect();
        let page = parse_search(&full);
        assert_eq!(page.sounds.len(), FULL_PAGE);
        assert_eq!(page.sounds[1].name, "Sound 1");
        assert!(page.has_next);
        assert!(parse_search(&format!("{}<a rel=\"next\">", result(1))).has_next);
        assert!(!parse_search(&result(1)).has_next);
    }

    #[test]
    fn broken_results_are_left_out() {
        let html = "<div class='instant'><a class='instant-link'>No button</a></div>\
            <div class='instant'><button class='small-button' \
            onclick=\"play('/evil.mp3')\"></button><a class='instant-link'>Elsewhere</a></div>\
            <div class='instant'><button class='small-button' \
            onclick=\"play('/media/sounds/a.mp3')\"></button><a class='instant-link'> </a></div>\
            <div =broken <p><a class=instant-link>x";
        assert_eq!(parse_search(html), SearchPage::default());
    }

    #[test]
    fn a_sound_page_has_the_sound_of_its_big_button() {
        let url = "https://www.myinstants.com/en/instant/dj-airhorn/";
        assert_eq!(
            parse_instant(INSTANT, url),
            Some(sound(
                "/media/sounds/dj-airhorn-sound-effect-kingbeatz_1.mp3",
                "DJ Airhorn"
            ))
        );
        // Without a heading the end of the link names it.
        let bare = "<button onclick=\"play('/media/sounds/a.mp3')\"></button>";
        assert_eq!(
            parse_instant(bare, url),
            Some(sound("/media/sounds/a.mp3", "dj-airhorn"))
        );
        assert_eq!(parse_instant("<h1>Nothing here</h1>", url), None);
    }

    #[test]
    fn further_pages_add_only_new_sounds_and_stop_at_a_repeat() {
        let page = |paths: &[&str]| SearchPage {
            sounds: paths.iter().map(|path| sound(path, "x")).collect(),
            has_next: true,
        };
        let mut shown = Vec::new();
        assert_eq!(add_page(&mut shown, page(&["a", "b"]), 1), Some(2));
        assert_eq!(add_page(&mut shown, page(&["b", "c"]), 2), Some(3));
        assert_eq!(add_page(&mut shown, page(&["a", "c"]), 3), None);
        assert_eq!(shown.len(), 3);
        let last = SearchPage {
            sounds: vec![sound("d", "x")],
            has_next: false,
        };
        assert_eq!(add_page(&mut shown, last, 4), None);
        assert_eq!(shown.len(), 4);
    }

    #[test]
    fn only_https_on_the_site_is_fetched() {
        let ok = |url: &str| allowed(&Url::parse(url).expect("url"));
        assert!(ok("https://www.myinstants.com/en/search/"));
        assert!(ok("https://myinstants.com/x"));
        assert!(!ok("http://www.myinstants.com/x"));
        assert!(!ok("https://www.myinstants.com:444/x"));
        assert!(!ok("https://example.org/x"));
        assert!(!ok("https://127.0.0.1/x"));
    }
}
