//! The order of the space rail, shared with the previous client.
//!
//! It lives in the global account data event `in.cinny.spaces`, in Cinny's
//! format (`cinny/src/app/hooks/useSidebarItems.ts`), so both clients show
//! the same rail:
//!
//! ```json
//! { "sidebar": ["!a:x", { "id": "k3j2", "name": "Games", "content": ["!b:x", "!c:x"] }] }
//! ```
//!
//! A string is a space; an object is a folder of spaces. Older Cinny wrote
//! the list as `shortcut`, which is read when `sidebar` is missing. Writing
//! replaces `sidebar` only; every other field, and every unknown field of a
//! folder, is kept.

use anyhow::Result;
use matrix_sdk::Client;
use matrix_sdk::ruma::events::{AnyGlobalAccountDataEvent, AnyGlobalAccountDataEventContent};
use matrix_sdk::ruma::serde::Raw;
use rand::distr::{Alphanumeric, SampleString};
use serde_json::{Map, Value};
use tokio::sync::Mutex;

use crate::events::CoreEvent;
use crate::service::{Core, CoreFuture};

pub const SPACE_ORDER_TYPE: &str = "in.cinny.spaces";

/// One entry of the rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RailItem {
    /// A space by its room ID: a top-level one, or a sub-space pinned to
    /// the rail.
    Space(String),
    Folder(SpaceFolder),
}

/// Spaces grouped into one tile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpaceFolder {
    /// A random ID, to remember whether the folder is open.
    pub id: String,
    pub name: Option<String>,
    /// Room IDs of its spaces, in order.
    pub content: Vec<String>,
    /// Fields this client does not know, written back unchanged.
    pub extra: Map<String, Value>,
}

/// The rail as stored in `content`, without checking which spaces exist.
/// Entries of the wrong shape are skipped, like the previous client does.
pub fn parse_space_order(content: &Value) -> Vec<RailItem> {
    let list = content
        .get("sidebar")
        .or_else(|| content.get("shortcut"))
        .and_then(Value::as_array);
    let Some(list) = list else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| match item {
            Value::String(id) => Some(RailItem::Space(id.clone())),
            Value::Object(fields) => parse_folder(fields).map(RailItem::Folder),
            _ => None,
        })
        .collect()
}

fn parse_folder(fields: &Map<String, Value>) -> Option<SpaceFolder> {
    let id = fields.get("id")?.as_str()?.to_owned();
    let content = fields
        .get("content")?
        .as_array()?
        .iter()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    let name = fields
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let extra = fields
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "id" | "name" | "content"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Some(SpaceFolder {
        id,
        name,
        content,
        extra,
    })
}

fn item_to_value(item: &RailItem) -> Value {
    match item {
        RailItem::Space(id) => Value::String(id.clone()),
        RailItem::Folder(folder) => {
            let mut fields = folder.extra.clone();
            fields.insert("id".into(), Value::String(folder.id.clone()));
            if let Some(name) = &folder.name {
                fields.insert("name".into(), Value::String(name.clone()));
            }
            fields.insert(
                "content".into(),
                Value::Array(folder.content.iter().cloned().map(Value::String).collect()),
            );
            Value::Object(fields)
        }
    }
}

/// `current` with its `sidebar` replaced by `items`; other fields stay.
pub fn space_order_content(items: &[RailItem], current: &Value) -> Value {
    let mut fields = current.as_object().cloned().unwrap_or_default();
    fields.insert(
        "sidebar".into(),
        Value::Array(items.iter().map(item_to_value).collect()),
    );
    Value::Object(fields)
}

/// A new folder's ID: 12 letters and digits, like Cinny's `randomStr()`.
pub fn new_folder_id() -> String {
    Alphanumeric.sample_string(&mut rand::rng(), 12)
}

/// Reports the stored order, then every change sync brings, as
/// [`CoreEvent::SpaceOrder`].
pub(crate) async fn watch_space_order(client: &Client, events: async_channel::Sender<CoreEvent>) {
    match stored(client).await {
        Ok(content) => {
            let _ = events.try_send(CoreEvent::SpaceOrder(parse_space_order(&content)));
        }
        Err(err) => tracing::warn!("reading the space order failed: {err:#}"),
    }
    client.add_event_handler(move |event: Raw<AnyGlobalAccountDataEvent>| {
        let events = events.clone();
        async move {
            if event.get_field::<String>("type").ok().flatten().as_deref() != Some(SPACE_ORDER_TYPE)
            {
                return;
            }
            let content = event
                .get_field::<Value>("content")
                .ok()
                .flatten()
                .unwrap_or_default();
            let _ = events.try_send(CoreEvent::SpaceOrder(parse_space_order(&content)));
        }
    });
}

/// One read-change-write at a time.
static WRITES: Mutex<()> = Mutex::const_new(());

/// What the last sync stored; `Null` when there is none.
async fn stored(client: &Client) -> Result<Value> {
    Ok(
        match client
            .account()
            .account_data_raw(SPACE_ORDER_TYPE.into())
            .await?
        {
            Some(raw) => raw.deserialize_as_unchecked()?,
            None => Value::Null,
        },
    )
}

impl Core {
    /// The rail's order as the last sync stored it (#146).
    pub fn space_order(&self) -> CoreFuture<Vec<RailItem>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(parse_space_order(&stored(&client).await?))
        })
    }

    /// Stores a new order of the rail, keeping the event's other fields as
    /// the server has them now. A network error is an error: the old order
    /// stays.
    pub fn set_space_order(&self, items: Vec<RailItem>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let _guard = WRITES.lock().await;
            let current = match client
                .account()
                .fetch_account_data(SPACE_ORDER_TYPE.into())
                .await?
            {
                Some(raw) => raw.deserialize_as_unchecked()?,
                None => Value::Null,
            };
            let content = space_order_content(&items, &current);
            let raw: Raw<AnyGlobalAccountDataEventContent> = Raw::new(&content)?.cast_unchecked();
            client
                .account()
                .set_account_data_raw(SPACE_ORDER_TYPE.into(), raw)
                .await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn folder(id: &str, name: Option<&str>, content: &[&str]) -> RailItem {
        RailItem::Folder(SpaceFolder {
            id: id.into(),
            name: name.map(str::to_owned),
            content: content.iter().map(|id| id.to_string()).collect(),
            extra: Map::new(),
        })
    }

    #[test]
    fn reads_spaces_and_folders_in_order() {
        let content = json!({
            "sidebar": ["!a", {"id": "f", "name": "Games", "content": ["!b", "!c"]}, "!d"]
        });
        assert_eq!(
            parse_space_order(&content),
            [
                RailItem::Space("!a".into()),
                folder("f", Some("Games"), &["!b", "!c"]),
                RailItem::Space("!d".into()),
            ]
        );
    }

    #[test]
    fn falls_back_to_the_old_shortcut_list() {
        let content = json!({ "shortcut": ["!a"] });
        assert_eq!(parse_space_order(&content), [RailItem::Space("!a".into())]);
        // `sidebar` wins when both are there.
        let content = json!({ "shortcut": ["!a"], "sidebar": ["!b"] });
        assert_eq!(parse_space_order(&content), [RailItem::Space("!b".into())]);
    }

    #[test]
    fn skips_entries_of_the_wrong_shape() {
        let content = json!({
            "sidebar": [1, null, {"content": ["!x"]}, {"id": "f"}, {"id": "g", "content": ["!a", 2]}]
        });
        assert_eq!(parse_space_order(&content), [folder("g", None, &["!a"])]);
        assert!(parse_space_order(&json!(null)).is_empty());
        assert!(parse_space_order(&json!({ "sidebar": "!a" })).is_empty());
    }

    #[test]
    fn new_folders_get_cinny_like_ids() {
        let id = new_folder_id();
        assert_eq!(id.len(), 12);
        assert!(id.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(id, new_folder_id());
    }

    #[test]
    fn writing_keeps_unknown_fields() {
        let current = json!({
            "shortcut": ["!old"],
            "sidebar": ["!a"],
            "other": 1,
        });
        let stored = json!({"id": "f", "content": ["!b"], "color": "red"});
        let items = parse_space_order(&json!({ "sidebar": ["!c", stored] }));
        assert_eq!(
            space_order_content(&items, &current),
            json!({
                "shortcut": ["!old"],
                "sidebar": ["!c", {"id": "f", "content": ["!b"], "color": "red"}],
                "other": 1,
            })
        );
        assert_eq!(
            space_order_content(&[RailItem::Space("!a".into())], &json!(null)),
            json!({ "sidebar": ["!a"] })
        );
    }
}
