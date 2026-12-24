//! The session as the browser keeps it across reloads, and the names of the
//! IndexedDB databases that belong to it.

use serde::{Deserialize, Serialize};

/// The key of the saved session in `localStorage`.
pub const SESSION_KEY: &str = "diddy.session";
/// The key of the stores that still have to be deleted.
pub const TRASH_KEY: &str = "diddy.old-stores";

const VERSION: u32 = 1;

/// A signed-in session. No `Debug`: it holds the access token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    version: u32,
    pub homeserver: String,
    /// The name of its IndexedDB stores.
    pub store: String,
    pub user_id: String,
    pub device_id: String,
    pub access_token: String,
}

impl Saved {
    pub fn new(
        homeserver: String,
        store: String,
        user_id: String,
        device_id: String,
        access_token: String,
    ) -> Self {
        Self {
            version: VERSION,
            homeserver,
            store,
            user_id,
            device_id,
            access_token,
        }
    }

    pub fn encode(&self) -> Option<String> {
        serde_json::to_string(self).ok()
    }

    /// `None` for what is not a session of this version.
    pub fn decode(text: &str) -> Option<Self> {
        serde_json::from_str::<Self>(text)
            .ok()
            .filter(|saved| saved.version == VERSION && is_store_name(&saved.store))
    }
}

const PREFIX: &str = "diddy-";

/// A new store name from random bytes.
pub fn store_name(random: [u8; 12]) -> String {
    let mut name = PREFIX.to_owned();
    for byte in random {
        name.push_str(&format!("{byte:02x}"));
    }
    name
}

/// Whether `name` is one [`store_name`] made. Only those are ever deleted.
pub fn is_store_name(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|hex| hex.len() == 24 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Whether the database belongs to the store: the SDK names them after it,
/// alone or followed by `::`.
pub fn belongs_to(database: &str, store: &str) -> bool {
    database
        .strip_prefix(store)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// The databases the SDK makes for a store, for browsers that cannot list
/// theirs.
pub fn databases(store: &str) -> Vec<String> {
    [
        "",
        "::matrix-sdk-state",
        "::matrix-sdk-crypto",
        "::matrix-sdk-crypto-meta",
        "::event_cache",
        "::media",
    ]
    .iter()
    .map(|suffix| format!("{store}{suffix}"))
    .collect()
}

/// The stores waiting to be deleted, as saved. Names that are not stores are
/// left out.
pub fn decode_trash(text: Option<&str>) -> Vec<String> {
    let mut trash: Vec<String> = text
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    trash.retain(|name| is_store_name(name));
    trash
}

/// The list with `store` in it, once.
pub fn add_trash(mut trash: Vec<String>, store: &str) -> Vec<String> {
    if is_store_name(store) && !trash.iter().any(|name| name == store) {
        trash.push(store.to_owned());
    }
    trash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved() -> Saved {
        Saved::new(
            "https://x.org/".into(),
            store_name([7; 12]),
            "@a:x.org".into(),
            "DEVICE".into(),
            "token".into(),
        )
    }

    #[test]
    fn a_session_comes_back_as_it_was_saved() {
        let saved = saved();
        let text = saved.encode().unwrap_or_default();
        assert!(Saved::decode(&text) == Some(saved));
    }

    #[test]
    fn anything_else_is_no_session() {
        assert!(Saved::decode("").is_none());
        assert!(Saved::decode("{}").is_none());
        let text = saved().encode().unwrap_or_default();
        assert!(Saved::decode(&text.replace("\"version\":1", "\"version\":2")).is_none());
        assert!(Saved::decode(&text.replace("diddy-", "other-")).is_none());
    }

    #[test]
    fn store_names_are_random_hex() {
        let name = store_name([0xab; 12]);
        assert_eq!(name, format!("diddy-{}", "ab".repeat(12)));
        assert!(is_store_name(&name));
        assert!(!is_store_name("diddy-"));
        assert!(!is_store_name("diddy-../../x"));
        assert!(!is_store_name(""));
    }

    #[test]
    fn only_a_stores_own_databases_belong_to_it() {
        let store = store_name([1; 12]);
        for database in databases(&store) {
            assert!(belongs_to(&database, &store), "{database}");
        }
        assert!(!belongs_to(&format!("{store}0"), &store));
        assert!(!belongs_to("something", &store));
    }

    #[test]
    fn the_trash_holds_each_store_once_and_only_stores() {
        let store = store_name([2; 12]);
        let trash = add_trash(Vec::new(), &store);
        let trash = add_trash(trash, &store);
        let trash = add_trash(trash, "localStorage");
        assert_eq!(trash, [store.as_str()]);
        assert_eq!(
            decode_trash(serde_json::to_string(&trash).ok().as_deref()),
            trash
        );
        assert!(decode_trash(Some(r#"["x"]"#)).is_empty());
        assert!(decode_trash(Some("garbage")).is_empty());
        assert!(decode_trash(None).is_empty());
    }
}
