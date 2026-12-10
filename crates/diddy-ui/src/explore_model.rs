//! Paging through a public room directory, as plain data. The view sends the
//! queries this hands out and gives the answers back.

use std::collections::HashSet;

use diddy_core::{DirectoryPage, DirectoryQuery, PublicRoom};

/// The next page is asked for once this few rooms are left below the screen.
const PREFETCH: usize = 10;
/// A server that keeps answering with nothing new, but says there is more, is
/// not asked forever.
const MAX_EMPTY_PAGES: u32 = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ListStatus {
    /// A page is on its way.
    Loading,
    /// There is another page to ask for.
    More,
    /// Everything has arrived.
    #[default]
    End,
    Failed(String),
}

/// A query to send, and the number to hand its answer back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageRequest {
    pub generation: u64,
    pub query: DirectoryQuery,
}

/// The results of one search, as far as they have been loaded.
#[derive(Debug, Default)]
pub struct DirectoryList {
    rooms: Vec<PublicRoom>,
    /// IDs in `rooms`. Pages overlap when the directory changes in between.
    seen: HashSet<String>,
    query: DirectoryQuery,
    status: ListStatus,
    empty_pages: u32,
    /// Changes with every search, so answers to an older one are dropped.
    generation: u64,
}

impl DirectoryList {
    pub fn rooms(&self) -> &[PublicRoom] {
        &self.rooms
    }

    pub fn status(&self) -> &ListStatus {
        &self.status
    }

    /// The server and search term the list is about.
    pub fn query(&self) -> &DirectoryQuery {
        &self.query
    }

    /// Starts over with a new search.
    pub fn search(&mut self, server: &str, term: &str) -> PageRequest {
        self.rooms.clear();
        self.seen.clear();
        self.empty_pages = 0;
        self.generation += 1;
        self.query = DirectoryQuery {
            server: server.trim().to_owned(),
            term: term.trim().to_owned(),
            since: None,
        };
        self.request()
    }

    /// The next page, if there is one and none is on its way.
    pub fn load_more(&mut self) -> Option<PageRequest> {
        (self.status == ListStatus::More).then(|| self.request())
    }

    /// Asks again for the page that failed.
    pub fn retry(&mut self) -> Option<PageRequest> {
        matches!(self.status, ListStatus::Failed(_)).then(|| self.request())
    }

    /// Whether to load the next page with the rows up to `visible_end` on
    /// screen.
    pub fn wants_more(&self, visible_end: usize) -> bool {
        self.status == ListStatus::More && visible_end + PREFETCH >= self.rooms.len()
    }

    fn request(&mut self) -> PageRequest {
        self.status = ListStatus::Loading;
        PageRequest {
            generation: self.generation,
            query: self.query.clone(),
        }
    }

    /// Takes the answer to a request. Returns whether it was still wanted.
    pub fn apply(&mut self, generation: u64, result: Result<DirectoryPage, String>) -> bool {
        if generation != self.generation || self.status != ListStatus::Loading {
            return false;
        }
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                self.status = ListStatus::Failed(error);
                return true;
            }
        };
        let before = self.rooms.len();
        for room in page.rooms {
            if self.seen.insert(room.room_id.clone()) {
                self.rooms.push(room);
            }
        }
        self.empty_pages = if self.rooms.len() == before {
            self.empty_pages + 1
        } else {
            0
        };
        // The same token again would only bring the same page again.
        let stuck = page.next == self.query.since || self.empty_pages >= MAX_EMPTY_PAGES;
        self.status = match page.next {
            Some(next) if !stuck => {
                self.query.since = Some(next);
                ListStatus::More
            }
            _ => ListStatus::End,
        };
        true
    }
}

/// "1 member", "12 members".
pub fn member_count_label(count: u64) -> String {
    match count {
        1 => "1 member".to_owned(),
        count => format!("{count} members"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::RoomAddress;

    fn room(id: &str) -> PublicRoom {
        PublicRoom {
            room_id: id.into(),
            name: None,
            alias: None,
            topic: String::new(),
            avatar_url: None,
            member_count: 0,
            is_space: false,
            invite_only: false,
            address: RoomAddress {
                target: id.into(),
                via: Vec::new(),
            },
        }
    }

    fn page(ids: &[&str], next: Option<&str>) -> Result<DirectoryPage, String> {
        Ok(DirectoryPage {
            rooms: ids.iter().map(|id| room(id)).collect(),
            next: next.map(str::to_owned),
        })
    }

    fn ids(list: &DirectoryList) -> Vec<&str> {
        list.rooms()
            .iter()
            .map(|room| room.room_id.as_str())
            .collect()
    }

    #[test]
    fn pages_follow_the_token_to_the_end() {
        let mut list = DirectoryList::default();
        let first = list.search(" matrix.org ", " rust ");
        assert_eq!(first.query.server, "matrix.org");
        assert_eq!(first.query.term, "rust");
        assert_eq!(first.query.since, None);
        assert_eq!(*list.status(), ListStatus::Loading);
        // One request at a time.
        assert_eq!(list.load_more(), None);

        assert!(list.apply(first.generation, page(&["!a", "!b"], Some("t1"))));
        assert_eq!(*list.status(), ListStatus::More);
        let second = list.load_more().unwrap();
        assert_eq!(second.query.since.as_deref(), Some("t1"));
        assert_eq!(second.query.term, "rust");

        // A room listed on both pages appears once.
        assert!(list.apply(second.generation, page(&["!b", "!c"], None)));
        assert_eq!(ids(&list), ["!a", "!b", "!c"]);
        assert_eq!(*list.status(), ListStatus::End);
        assert_eq!(list.load_more(), None);
    }

    #[test]
    fn answers_to_an_old_search_are_dropped() {
        let mut list = DirectoryList::default();
        let old = list.search("", "a");
        let new = list.search("", "b");
        assert!(!list.apply(old.generation, page(&["!old"], None)));
        assert!(list.rooms().is_empty());
        assert_eq!(*list.status(), ListStatus::Loading);
        assert!(list.apply(new.generation, page(&["!new"], None)));
        assert_eq!(ids(&list), ["!new"]);
        // And a second answer to the same request.
        assert!(!list.apply(new.generation, page(&["!again"], None)));
    }

    #[test]
    fn a_failed_page_can_be_asked_for_again() {
        let mut list = DirectoryList::default();
        let first = list.search("", "");
        list.apply(first.generation, page(&["!a"], Some("t1")));
        let second = list.load_more().unwrap();
        list.apply(second.generation, Err("offline".into()));
        assert_eq!(*list.status(), ListStatus::Failed("offline".into()));
        // Scrolling does not retry by itself.
        assert!(!list.wants_more(1));
        assert_eq!(list.load_more(), None);
        assert_eq!(list.retry(), Some(second));
        assert_eq!(ids(&list), ["!a"]);
    }

    #[test]
    fn a_server_going_in_circles_is_not_followed() {
        let mut list = DirectoryList::default();
        let first = list.search("", "");
        list.apply(first.generation, page(&["!a"], Some("t1")));
        let second = list.load_more().unwrap();
        list.apply(second.generation, page(&["!b"], Some("t1")));
        assert_eq!(*list.status(), ListStatus::End);

        let mut request = list.search("", "");
        for token in 0.. {
            list.apply(request.generation, page(&[], Some(&format!("t{token}"))));
            match list.load_more() {
                Some(next) => request = next,
                None => {
                    assert_eq!(token, MAX_EMPTY_PAGES - 1);
                    break;
                }
            }
        }
        assert_eq!(*list.status(), ListStatus::End);
    }

    #[test]
    fn more_is_wanted_near_the_end_only() {
        let mut list = DirectoryList::default();
        let first = list.search("", "");
        let many: Vec<String> = (0..30).map(|n| format!("!{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        list.apply(first.generation, page(&many, Some("t1")));
        assert!(!list.wants_more(8));
        assert!(list.wants_more(20));
        assert!(list.wants_more(31));
    }

    #[test]
    fn member_counts() {
        assert_eq!(member_count_label(0), "0 members");
        assert_eq!(member_count_label(1), "1 member");
        assert_eq!(member_count_label(250), "250 members");
    }
}
