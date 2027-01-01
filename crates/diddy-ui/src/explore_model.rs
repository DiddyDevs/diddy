use std::collections::BTreeSet;

use diddy_core::{
    DirectoryPage, DirectoryQuery, DirectoryRoomType, PublicRoom, RoomAddress, parse_room_address,
};

/// What Explore shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ExploreTarget {
    /// The spaces and rooms the client features.
    #[default]
    Featured,
    /// The public room directory of a server.
    Server(String),
}

/// The servers offered under "Servers".
pub const CONFIG_SERVERS: [&str; 3] = ["matrix.org", "mozilla.org", "gnome.org"];

/// "Featured Spaces".
pub const FEATURED_SPACES: [&str; 3] = [
    "#community:matrix.org",
    "#community:gnome.org",
    "#rust-space:matrix.org",
];

/// "Featured Rooms".
pub const FEATURED_ROOMS: [&str; 6] = [
    "#matrix:matrix.org",
    "#twim:matrix.org",
    "#fedora:fedoraproject.org",
    "#kde:kde.org",
    "#gnome:gnome.org",
    "#matrix-dev:matrix.org",
];

/// A row under "Servers".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerEntry {
    pub name: String,
    /// Added by the user, so it can be taken off the list again.
    pub removable: bool,
}

fn same_server(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The "Servers" rows: the configured ones, then the ones the user added,
/// each once and without the user's own server, which has its own row.
pub fn server_list(own: &str, added: &[String]) -> Vec<ServerEntry> {
    let mut entries: Vec<ServerEntry> = Vec::new();
    let configured = CONFIG_SERVERS.iter().map(|name| (*name, false));
    let added = added.iter().map(|name| (name.as_str(), true));
    for (name, removable) in configured.chain(added) {
        if same_server(name, own) || entries.iter().any(|entry| same_server(&entry.name, name)) {
            continue;
        }
        entries.push(ServerEntry {
            name: name.to_owned(),
            removable,
        });
    }
    entries
}

/// The server name in what was typed into "Add Server": without a scheme,
/// path slash or spaces around it.
pub fn server_input(input: &str) -> Result<String, &'static str> {
    diddy_core::directory::parse_directory_server(input).map(|name| name.to_string())
}

/// The user's servers after viewing `server`: added at the end unless it is
/// listed already.
pub fn with_server(added: &[String], server: &str, own: &str) -> Vec<String> {
    let listed = server_list(own, added)
        .iter()
        .any(|entry| same_server(&entry.name, server));
    let mut servers = added.to_vec();
    if !listed && !same_server(server, own) {
        servers.push(server.to_owned());
    }
    servers
}

/// The user's servers without `server`.
pub fn without_server(added: &[String], server: &str) -> Vec<String> {
    added
        .iter()
        .filter(|name| !same_server(name, server))
        .cloned()
        .collect()
}

/// The page sizes the "Page Limit" menu offers.
pub const PAGE_LIMITS: [u32; 3] = [24, 48, 96];
/// Rooms per page until another size is picked.
pub const DEFAULT_LIMIT: u32 = 24;

pub fn page_limit_label(limit: u32) -> String {
    diddy_i18n::t!("Page Limit: {{limit}}", limit = limit)
}

/// The type filter chips, in order.
pub const ROOM_TYPES: [DirectoryRoomType; 3] = [
    DirectoryRoomType::All,
    DirectoryRoomType::Spaces,
    DirectoryRoomType::Rooms,
];

pub fn room_type_label(room_type: DirectoryRoomType) -> &'static str {
    match room_type {
        DirectoryRoomType::All => diddy_i18n::t!("All"),
        DirectoryRoomType::Spaces => diddy_i18n::t!("Spaces"),
        DirectoryRoomType::Rooms => diddy_i18n::t!("Rooms"),
    }
}

/// The title above the cards.
pub fn results_title(term: &str) -> String {
    if term.is_empty() {
        diddy_i18n::t!("Popular Communities").to_owned()
    } else {
        diddy_i18n::t!("Results for \"{{term}}\"", term = term)
    }
}

/// The space between the cards.
pub const CARD_GAP: f32 = 12.;
/// A card narrower than this cuts off too much.
const MIN_CARD_WIDTH: f32 = 260.;

/// How many cards fit next to each other in `width`, at most four. A card
/// needs more room at a larger text size: `text_scale` is 1 at 100 %.
pub fn grid_columns(width: f32, text_scale: f32) -> usize {
    let card = MIN_CARD_WIDTH * text_scale.max(1.);
    let fit = ((width + CARD_GAP) / (card + CARD_GAP)).floor();
    (fit as usize).clamp(1, 4)
}

/// The room a typed address or matrix.to link names, to offer joining it
/// instead of searching for the words.
pub fn typed_address(input: &str) -> Option<RoomAddress> {
    parse_room_address(input).ok()
}

/// A count as the `millify` package writes it: "999", "1.2K", "3M".
fn directory_count(count: u64) -> String {
    format_count(count, &UNITS[..5])
}

const UNITS: [&str; 7] = ["", "K", "M", "B", "T", "P", "E"];

pub fn millify(count: u64) -> String {
    format_count(count, &UNITS)
}

fn format_count(count: u64, units: &[&str]) -> String {
    let mut value = count as f64;
    let mut unit = 0;
    while unit + 1 < units.len() && (value * 10.).round() / 10. >= 1000. {
        value /= 1000.;
        unit += 1;
    }
    let rounded = (value * 10.).round() / 10.;
    let text = format!("{rounded:.1}");
    let text = text.strip_suffix(".0").unwrap_or(&text);
    format!("{text}{}", units[unit])
}

/// "1.2K Members" under a card.
pub fn members_label(count: u64) -> String {
    // The number shown is rounded; the plural form goes by the exact one.
    diddy_i18n::tn!(
        "{{number}} Member",
        "{{number}} Members",
        count,
        number = directory_count(count)
    )
}

pub fn fallback_name(address: &str) -> String {
    let local = address
        .strip_prefix(['#', '!'])
        .unwrap_or(address)
        .split(':')
        .next()
        .unwrap_or(address);
    if local.is_empty() {
        address.to_owned()
    } else {
        local.to_owned()
    }
}

/// The joins Explore has asked for, and which of their rooms is to be shown.
#[derive(Clone, Debug, Default)]
pub struct Joins {
    /// The keys of the requests under way.
    running: BTreeSet<String>,
    /// Only the latest request sent during this visit may prompt. A key
    /// identifies one request until its answer removes it from running.
    prompt: Option<(String, u64)>,
    /// The join to show the room of: its key, and the room's ID once the
    /// server has named it.
    open: Option<(String, Option<String>)>,
}

impl Joins {
    pub fn running(&self, key: &str) -> bool {
        self.running.contains(key)
    }

    /// The user asks to join; with `open` the room is shown once it is there.
    /// Returns whether a request is to be sent: one is not sent twice.
    pub fn ask(&mut self, key: &str, open: bool, visit: u64) -> bool {
        if open {
            self.open = Some((key.to_owned(), None));
        }
        if !self.running.insert(key.to_owned()) {
            return false;
        }
        self.prompt = Some((key.to_owned(), visit));
        true
    }

    /// The server's answer: the room's ID, or `None` if it did not work.
    /// Returns whether a refusal may open a request-to-join dialog.
    pub fn answered(&mut self, key: &str, room_id: Option<String>, visit: u64) -> bool {
        let origin = self.prompt.take_if(|(room, _)| room == key);
        let prompt = origin.is_some_and(|(_, start)| start == visit) && room_id.is_none();
        self.running.remove(key);
        if let Some((wanted, room)) = &mut self.open
            && wanted == key
        {
            match room_id {
                Some(id) => *room = Some(id),
                None => self.open = None,
            }
        }
        prompt
    }

    /// The user went somewhere else: nothing pulls them away from there.
    pub fn left(&mut self) {
        self.prompt = None;
        self.open.take();
    }

    /// The room to show now, once: joined, listed and still waited for.
    pub fn take_ready(&mut self, listed: impl Fn(&str) -> bool) -> Option<String> {
        let room_id = self.open.as_ref()?.1.as_deref();
        let room_id = room_id.filter(|id| listed(id))?.to_owned();
        self.open = None;
        Some(room_id)
    }
}

/// Where a server page stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PageStatus {
    #[default]
    Loading,
    Loaded,
    Failed(String),
}

/// A query to send, and the number to hand its answer back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageRequest {
    pub generation: u64,
    pub query: DirectoryQuery,
}

/// One page of a server's directory, with its search, type filter, page
/// size and the tokens of the pages around it.
#[derive(Debug, Default)]
pub struct ServerPage {
    query: DirectoryQuery,
    status: PageStatus,
    rooms: Vec<PublicRoom>,
    next: Option<String>,
    prev: Option<String>,
    /// Changes with every request, so answers to an older one are dropped.
    generation: u64,
}

impl ServerPage {
    pub fn query(&self) -> &DirectoryQuery {
        &self.query
    }

    pub fn status(&self) -> &PageStatus {
        &self.status
    }

    pub fn rooms(&self) -> &[PublicRoom] {
        &self.rooms
    }

    pub fn show_paging(&self) -> bool {
        self.status == PageStatus::Loaded && (self.has_prev() || self.has_next())
    }

    pub fn has_next(&self) -> bool {
        self.next.is_some()
    }

    pub fn has_prev(&self) -> bool {
        self.prev.is_some()
    }

    /// The first page of `server`'s directory, everything else as new.
    pub fn open(&mut self, server: &str) -> PageRequest {
        self.query = DirectoryQuery {
            server: server.trim().to_owned(),
            limit: DEFAULT_LIMIT,
            ..DirectoryQuery::default()
        };
        self.request()
    }

    /// Searches for `term`; an empty one asks nothing.
    pub fn search(&mut self, term: &str) -> Option<PageRequest> {
        let term = term.trim();
        if term.is_empty() {
            return None;
        }
        self.query.term = term.to_owned();
        self.query.since = None;
        Some(self.request())
    }

    /// Back to the server's popular communities.
    pub fn clear_search(&mut self) -> PageRequest {
        self.query.term.clear();
        self.query.since = None;
        self.request()
    }

    pub fn set_room_type(&mut self, room_type: DirectoryRoomType) -> PageRequest {
        self.query.room_type = room_type;
        self.query.since = None;
        self.request()
    }

    pub fn set_limit(&mut self, limit: u32) -> PageRequest {
        self.query.limit = limit;
        self.request()
    }

    pub fn next_page(&mut self) -> Option<PageRequest> {
        let token = self.next.clone()?;
        self.query.since = Some(token);
        Some(self.request())
    }

    pub fn prev_page(&mut self) -> Option<PageRequest> {
        let token = self.prev.clone()?;
        self.query.since = Some(token);
        Some(self.request())
    }

    /// Asks again for the page that failed.
    pub fn retry(&mut self) -> Option<PageRequest> {
        matches!(self.status, PageStatus::Failed(_)).then(|| self.request())
    }

    fn request(&mut self) -> PageRequest {
        self.generation += 1;
        self.status = PageStatus::Loading;
        self.rooms.clear();
        self.next = None;
        self.prev = None;
        PageRequest {
            generation: self.generation,
            query: self.query.clone(),
        }
    }

    /// Takes the answer to a request. Returns whether it was still wanted.
    pub fn apply(&mut self, generation: u64, result: Result<DirectoryPage, String>) -> bool {
        if generation != self.generation || self.status != PageStatus::Loading {
            return false;
        }
        match result {
            Ok(page) => {
                self.rooms = page.rooms;
                self.next = page.next;
                self.prev = page.prev;
                self.status = PageStatus::Loaded;
            }
            Err(error) => self.status = PageStatus::Failed(error),
        }
        true
    }
}

/// "1 member", "12 members".
pub fn member_count_label(count: u64) -> String {
    diddy_i18n::tn!("{{count}} member", "{{count}} members", count)
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_latest_join_can_prompt_in_either_answer_order() {
        for first in ["a", "b"] {
            let mut joins = Joins::default();
            assert!(joins.ask("a", true, 0));
            assert!(joins.ask("b", false, 0));
            let second = if first == "a" { "b" } else { "a" };
            assert_eq!(joins.answered(first, None, 0), first == "b");
            assert_eq!(joins.answered(second, None, 0), second == "b");
            assert!(!joins.running("a") && !joins.running("b"));
        }
    }

    #[test]
    fn returning_to_the_same_directory_does_not_revive_a_refusal() {
        let mut joins = Joins::default();
        assert!(joins.ask("a", false, 0));
        // The reply beats the observer that calls left().
        assert!(!joins.answered("a", None, 2));
        assert!(joins.ask("a", false, 2));
        assert!(joins.answered("a", None, 2));
    }

    #[test]
    fn a_current_refusal_can_prompt_for_a_card_or_typed_address() {
        for open in [false, true] {
            let mut joins = Joins::default();
            assert!(joins.ask("a", open, 0));
            assert!(joins.answered("a", None, 0));
            assert!(!joins.running("a"));
        }
    }

    fn room(id: &str) -> PublicRoom {
        PublicRoom {
            room_id: id.into(),
            name: None,
            alias: None,
            topic: String::new(),
            avatar_url: None,
            member_count: 0,
            is_space: false,
            address: RoomAddress {
                target: id.into(),
                via: Vec::new(),
            },
        }
    }

    fn page(ids: &[&str], next: Option<&str>, prev: Option<&str>) -> Result<DirectoryPage, String> {
        Ok(DirectoryPage {
            rooms: ids.iter().map(|id| room(id)).collect(),
            next: next.map(str::to_owned),
            prev: prev.map(str::to_owned),
        })
    }

    #[test]
    fn a_server_page_goes_back_and_forth() {
        let mut page_state = ServerPage::default();
        let first = page_state.open(" matrix.org ");
        assert_eq!(first.query.server, "matrix.org");
        assert_eq!(first.query.limit, DEFAULT_LIMIT);
        assert_eq!(first.query.since, None);
        assert!(page_state.apply(first.generation, page(&["!a"], Some("n1"), None)));
        assert_eq!(*page_state.status(), PageStatus::Loaded);
        assert!(page_state.has_next() && !page_state.has_prev());
        assert_eq!(page_state.prev_page(), None);

        let second = page_state.next_page().unwrap();
        assert_eq!(second.query.since.as_deref(), Some("n1"));
        // The page shown is gone until the next one arrives.
        assert!(page_state.rooms().is_empty());
        assert!(page_state.apply(second.generation, page(&["!b"], None, Some("p1"))));
        let back = page_state.prev_page().unwrap();
        assert_eq!(back.query.since.as_deref(), Some("p1"));
    }

    #[test]
    fn empty_pages_show_navigation_for_either_cursor_and_keep_the_query() {
        for (prev, next, visible) in [
            (Some("p"), None, true),
            (None, Some("n"), true),
            (Some("p"), Some("n"), true),
            (None, None, false),
        ] {
            for forward in [false, true] {
                let mut state = ServerPage::default();
                state.open("example.org");
                state.search("rust").unwrap();
                state.set_room_type(DirectoryRoomType::Spaces);
                let request = state.set_limit(96);
                assert!(state.apply(request.generation, page(&[], next, prev)));
                assert_eq!(state.show_paging(), visible);
                assert_eq!(state.has_prev(), prev.is_some());
                assert_eq!(state.has_next(), next.is_some());

                let (result, cursor) = if forward {
                    (state.next_page(), next)
                } else {
                    (state.prev_page(), prev)
                };
                assert_eq!(
                    result.map(|r| r.query),
                    cursor.map(|token| DirectoryQuery {
                        since: Some(token.to_owned()),
                        ..request.query
                    })
                );
            }
        }
    }

    #[test]
    fn filters_start_from_the_first_page_and_late_answers_are_dropped() {
        let mut page_state = ServerPage::default();
        let first = page_state.open("matrix.org");
        page_state.apply(first.generation, page(&["!a"], Some("n1"), None));
        page_state.next_page();
        let spaces = page_state.set_room_type(DirectoryRoomType::Spaces);
        assert_eq!(spaces.query.since, None);
        assert_eq!(spaces.query.room_type, DirectoryRoomType::Spaces);
        assert!(!page_state.apply(first.generation, page(&["!old"], None, None)));
        assert_eq!(page_state.search("  "), None);
        let search = page_state.search(" rust ").unwrap();
        assert_eq!(search.query.term, "rust");
        assert_eq!(search.query.room_type, DirectoryRoomType::Spaces);
        let bigger = page_state.set_limit(96);
        assert_eq!(bigger.query.limit, 96);
        assert_eq!(bigger.query.term, "rust");
        assert!(page_state.apply(bigger.generation, Err("offline".into())));
        assert_eq!(*page_state.status(), PageStatus::Failed("offline".into()));
        let again = page_state.retry().unwrap();
        assert_eq!(again.query, bigger.query);
        let cleared = page_state.clear_search();
        assert_eq!(cleared.query.term, "");
        // Another server starts over.
        let other = page_state.open("other.example");
        assert_eq!(other.query.room_type, DirectoryRoomType::All);
        assert_eq!(other.query.limit, DEFAULT_LIMIT);
    }

    #[test]
    fn servers_are_listed_once_without_the_own_one() {
        let added = vec!["Example.com".to_owned(), "matrix.org".to_owned()];
        assert_eq!(
            with_server(&[], CONFIG_SERVERS[1], "own.org"),
            Vec::<String>::new()
        );
        assert_eq!(with_server(&[], "own.org", "own.org"), Vec::<String>::new());
        assert_eq!(with_server(&[], "new.org", "own.org"), ["new.org"]);
        assert_eq!(with_server(&added, "EXAMPLE.com", "own.org"), added);
        assert_eq!(without_server(&added, "example.COM"), ["matrix.org"]);
    }

    #[test]
    fn server_names_are_cleaned() {
        assert_eq!(
            server_input(" https://matrix.org/ "),
            Ok("matrix.org".into())
        );
        assert_eq!(server_input("localhost:8448"), Ok("localhost:8448".into()));
        assert!(server_input("[").is_err());
        assert!(server_input("example.org:abc").is_err());
        assert!(server_input("[::1]:8448").is_ok());
        assert!(server_input("").is_err());
        assert!(server_input("not a server").is_err());
        assert!(server_input("@me:matrix.org").is_err());
        assert!(server_input("matrix.org/path").is_err());
    }

    #[test]
    fn wording_and_layout() {
        assert_eq!(results_title(""), "Popular Communities");
        assert_eq!(results_title("rust"), "Results for \"rust\"");
        assert_eq!(page_limit_label(48), "Page Limit: 48");
        let labels: Vec<&str> = ROOM_TYPES.iter().map(|t| room_type_label(*t)).collect();
        assert_eq!(labels, ["All", "Spaces", "Rooms"]);
        assert_eq!(grid_columns(0., 1.), 1);
        assert_eq!(grid_columns(400., 1.), 1);
        assert_eq!(grid_columns(532., 1.), 2);
        assert_eq!(grid_columns(828., 1.), 3);
        assert_eq!(grid_columns(2000., 1.), 4);
        assert_eq!(grid_columns(828., 1.4), 2);
        assert_eq!(grid_columns(828., 0.8), 3);
        assert_eq!(fallback_name("#rust:matrix.org"), "rust");
        assert_eq!(fallback_name("!abc:x.org"), "abc");
        assert_eq!(fallback_name("#:x.org"), "#:x.org");
    }

    #[test]
    fn an_address_is_offered_to_join_and_words_are_searched() {
        for input in [
            "#rust:matrix.org",
            " !abc:x.org ",
            "https://matrix.to/#/#rust:matrix.org",
        ] {
            assert!(typed_address(input).is_some(), "{input}");
        }
        for input in ["", "rust", "#rust", "@me:x.org", "https://example.org"] {
            assert_eq!(typed_address(input), None, "{input}");
        }
    }

    #[test]
    fn millify_shortens_like_the_previous_client() {
        let cases = [
            (0, "0"),
            (999, "999"),
            (1000, "1K"),
            (1234, "1.2K"),
            (10_500, "10.5K"),
            (1250, "1.3K"),
            (15_000, "15K"),
            (999_949, "999.9K"),
            (999_999, "1M"),
            (3_400_000, "3.4M"),
            (2_000_000_000, "2B"),
        ];
        for (count, text) in cases {
            assert_eq!(millify(count), text, "{count}");
        }
        assert_eq!(millify(u64::MAX), "18.4E");
    }

    #[test]
    fn directory_units_stop_at_trillions() {
        assert_eq!(directory_count(1_000_000_000_000_000), "1000T");
    }

    #[test]
    fn member_counts() {
        assert_eq!(member_count_label(0), "0 members");
        assert_eq!(member_count_label(1), "1 member");
        assert_eq!(member_count_label(250), "250 members");
    }
}
