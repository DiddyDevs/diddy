//! What the front ends (command line, MCP, HTTP) and the process that has the profile say to each
//! other: one JSON object per line. Requests run side by side; `id` tells the answers apart.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::events::{Event, Filter};
use crate::failure::Failure;

/// The longest line. A file in a message is in it as text.
pub const MAX_LINE: usize = 96 * 1024 * 1024;

/// The first line of the process that has the profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub version: String,
    /// The desktop app, which can call and stream, rather than a process without a window.
    pub desktop: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub ask: Ask,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    Run {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        #[serde(default)]
        input: Value,
    },
    /// Events until the connection ends. The first answer is the cursor they start after.
    Watch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        filter: Filter,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    /// Ends the process, unless it is the desktop app.
    Stop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub id: u64,
    #[serde(flatten)]
    pub say: Say,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Say {
    Result(Value),
    Error(Failure),
    Event(Box<Event>),
    /// The process is ending and has not begun with it: ask the next one.
    Leaving,
}

impl From<Result<Value, Failure>> for Say {
    fn from(outcome: Result<Value, Failure>) -> Self {
        match outcome {
            Ok(value) => Self::Result(value),
            Err(failure) => Self::Error(failure),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn requests_and_answers_survive_the_way() {
        let request = Request {
            id: 3,
            ask: Ask::Run {
                command: "room.list".into(),
                account: None,
                input: json!({ "limit": 2 }),
            },
        };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        for say in [
            Say::Result(json!([1])),
            Say::Result(Value::Null),
            Say::Error(Failure::invalid("x")),
            Say::Leaving,
        ] {
            let reply = Reply { id: 3, say };
            let line = serde_json::to_string(&reply).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Reply>(&line).unwrap(), reply);
        }
    }
}
