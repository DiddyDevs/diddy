//! Reading JSON objects in file order (serde_json's `Map` sorts its keys), and
//! writing language files the way people edit them: two-space indents, keys in
//! the order of the English file.

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

/// A JSON value with object keys in file order.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    String(String),
    Object(Vec<(String, Node)>),
    Array(Vec<Node>),
    /// A number, boolean or null: never valid in a language file.
    Other,
}

impl Node {
    pub fn kind(&self) -> &'static str {
        match self {
            Node::String(_) => "a text",
            Node::Object(_) => "an object",
            Node::Array(_) => "a list",
            Node::Other => "a number, true, false or null",
        }
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;

        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = Node;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Node, E> {
                Ok(Node::String(v.to_owned()))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Node, E> {
                Ok(Node::String(v))
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Node::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
                let mut entries: Vec<(String, Node)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Node>()? {
                    // A repeated key replaces the earlier value, as in JavaScript.
                    if let Some(entry) = entries.iter_mut().find(|(k, _)| *k == key) {
                        entry.1 = value;
                    } else {
                        entries.push((key, value));
                    }
                }
                Ok(Node::Object(entries))
            }
        }

        deserializer.deserialize_any(NodeVisitor)
    }
}

pub fn parse(text: &str) -> Result<Node, serde_json::Error> {
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text))
}

/// `value` as a JSON string literal.
pub fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

/// Writes an object with one entry per line; `entries` are already written
/// values. `indent` is the indent of the object's own braces.
pub fn object(entries: &[(String, String)], indent: usize) -> String {
    if entries.is_empty() {
        return "{}".to_owned();
    }
    let inner = " ".repeat(indent + 2);
    let lines: Vec<String> = entries
        .iter()
        .map(|(key, value)| format!("{inner}{}: {value}", quote(key)))
        .collect();
    format!("{{\n{}\n{}}}", lines.join(",\n"), " ".repeat(indent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_keep_their_order() {
        let node = parse(r#"{"b": "1", "a": {"z": [], "y": 2}}"#).unwrap();
        assert_eq!(
            node,
            Node::Object(vec![
                ("b".into(), Node::String("1".into())),
                (
                    "a".into(),
                    Node::Object(vec![
                        ("z".into(), Node::Array(vec![])),
                        ("y".into(), Node::Other)
                    ])
                ),
            ])
        );
    }

    #[test]
    fn a_byte_order_mark_is_allowed() {
        assert_eq!(parse("\u{feff}\"x\"").unwrap(), Node::String("x".into()));
    }

    #[test]
    fn objects_are_written_one_entry_a_line() {
        let inner = object(&[("x".into(), quote("ä \"q\""))], 2);
        let outer = object(&[("a".into(), quote("1")), ("b".into(), inner)], 0);
        assert_eq!(
            outer,
            "{\n  \"a\": \"1\",\n  \"b\": {\n    \"x\": \"ä \\\"q\\\"\"\n  }\n}"
        );
        assert_eq!(object(&[], 0), "{}");
    }
}
