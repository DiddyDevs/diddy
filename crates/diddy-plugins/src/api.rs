//! Plain-data types that cross between the host application and plugins.
//!
//! They mirror the WIT records in `wit/plugin.wit` but belong to this crate,
//! so the application never depends on generated bindings and a change of the
//! binding generator cannot reach it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::call_view::{CallView, UiAction};

/// A message of a room the user has open.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct MessageEvent {
    pub room_id: String,
    pub event_id: Option<String>,
    pub sender: String,
    pub sender_name: String,
    /// "text", "notice" or "emote".
    pub kind: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub is_own: bool,
}

/// A slash command a plugin registered.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    pub usage: String,
}

/// The user submitted `/name args`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CommandInvocation {
    pub name: String,
    pub args: String,
    pub room_id: String,
}

/// A plugin's answer to a slash command.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Deserialize),
    serde(tag = "tag", content = "val", rename_all = "lowercase")
)]
pub enum CommandReply {
    /// Send this text instead of the typed command.
    Send(String),
    /// Nothing to send; the plugin dealt with it.
    Handled,
    /// Tell the user why it did not work and keep the typed text.
    Failed(String),
}

/// One device in the call.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CallDevice {
    pub user_id: String,
    pub device_id: String,
}

/// The call the user is in.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CallInfo {
    pub room_id: String,
    pub own_user_id: String,
    pub own_device_id: String,
    /// Everybody in the call, the own device included.
    pub devices: Vec<CallDevice>,
}

/// What the application knows about the people of the call, for `display-name` and
/// `encrypted-devices`. The host only answers from it for who is in the call right now, so
/// entries of people who left do no harm.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallPeople {
    /// Display names by Matrix user id, as the call view shows them.
    pub names: BTreeMap<String, String>,
    /// Devices whose keys are known, so a message can reach them encrypted.
    pub encrypted: BTreeSet<CallDevice>,
}

/// What a plugin sends, receives and tells its page, in `Debug` output only its length: it
/// can be what only one person may see (the cards in a hand), and `Debug` ends up in logs and
/// error texts.
struct Withheld<'a>(&'a str);

impl fmt::Debug for Withheld<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0.len())
    }
}

/// A to-device message from somebody in the call.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CallMessage {
    pub event_type: String,
    pub sender: String,
    /// The event's `content` as JSON text.
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

impl fmt::Debug for CallMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallMessage")
            .field("event_type", &self.event_type)
            .field("sender", &self.sender)
            .field("content", &Withheld(&self.content))
            .finish()
    }
}

/// What the plugin's page says.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "tag", content = "val", rename_all = "kebab-case")
)]
pub enum PageReport {
    /// A page started (opened or reloaded); the page's origin.
    Connected(String),
    /// A text the page sent.
    Message(String),
}

impl fmt::Debug for PageReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connected(origin) => f.debug_tuple("Connected").field(origin).finish(),
            Self::Message(text) => f.debug_tuple("Message").field(&Withheld(text)).finish(),
        }
    }
}

/// Something that happened, for the plugins whose permissions cover it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "tag", content = "val", rename_all = "kebab-case")
)]
pub enum PluginEvent {
    CallStarted(CallInfo),
    CallDevices(Vec<CallDevice>),
    CallEnded,
    CallMessage(CallMessage),
    Tick,
    HttpResponse {
        id: u64,
        result: Result<HttpResponse, String>,
    },
    Page(PageReport),
    /// The user changed one of the plugin's settings.
    SettingsChanged,
    /// The user pressed something of the plugin's call view.
    UiAction(UiAction),
}

/// Something a plugin asked the application to do during a call. The runtime
/// only collects these; the application performs them, so the plugin crate
/// needs no Matrix client and every effect passes the same checks.
#[derive(Clone, PartialEq)]
pub enum Effect {
    SendMessage {
        room_id: String,
        body: String,
    },
    Notify {
        title: String,
        body: String,
    },
    /// A to-device message to devices of the call (checked to be in it).
    SendCallMessage {
        event_type: String,
        content: String,
        to: Vec<CallDevice>,
    },
    /// A to-device message that must only go out encrypted, never in plain text.
    SendEncryptedCallMessage {
        event_type: String,
        content: String,
        to: Vec<CallDevice>,
    },
    /// `tick` events every this many milliseconds during calls, or none.
    SetTicks(Option<u32>),
    /// An HTTPS GET of a URL on one of the plugin's hosts; answer with
    /// [`PluginEvent::HttpResponse`] and this id.
    HttpGet {
        id: u64,
        url: String,
    },
    /// The HTML document of the plugin's page.
    SetPage(String),
    /// A text for the plugin's page.
    PagePost(String),
    /// The plugin's part of the call view.
    SetCallView(Box<CallView>),
}

impl fmt::Debug for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let call_message = |f: &mut fmt::Formatter<'_>, name, event_type, content, to| {
            f.debug_struct(name)
                .field("event_type", event_type)
                .field("content", &Withheld(content))
                .field("to", to)
                .finish()
        };
        match self {
            Self::SendMessage { room_id, body } => f
                .debug_struct("SendMessage")
                .field("room_id", room_id)
                .field("body", body)
                .finish(),
            Self::Notify { title, body } => f
                .debug_struct("Notify")
                .field("title", title)
                .field("body", body)
                .finish(),
            Self::SendCallMessage {
                event_type,
                content,
                to,
            } => call_message(f, "SendCallMessage", event_type, content, to),
            Self::SendEncryptedCallMessage {
                event_type,
                content,
                to,
            } => call_message(f, "SendEncryptedCallMessage", event_type, content, to),
            Self::SetTicks(interval) => f.debug_tuple("SetTicks").field(interval).finish(),
            Self::HttpGet { id, url } => f
                .debug_struct("HttpGet")
                .field("id", id)
                .field("url", url)
                .finish(),
            Self::SetPage(html) => f.debug_tuple("SetPage").field(&Withheld(html)).finish(),
            Self::PagePost(text) => f.debug_tuple("PagePost").field(&Withheld(text)).finish(),
            Self::SetCallView(view) => f.debug_tuple("SetCallView").field(view).finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_holds_no_message_and_nothing_for_the_page() {
        let secret = r#"{"cards":["As","Kd"]}"#.to_owned();
        let message = CallMessage {
            event_type: "app.example".into(),
            sender: "@a:x".into(),
            content: secret.clone(),
        };
        let events = [
            PluginEvent::CallMessage(message),
            PluginEvent::Page(PageReport::Message(secret.clone())),
        ];
        let effects = [
            Effect::SendCallMessage {
                event_type: "app.example".into(),
                content: secret.clone(),
                to: vec![],
            },
            Effect::SendEncryptedCallMessage {
                event_type: "app.example".into(),
                content: secret.clone(),
                to: vec![],
            },
            Effect::PagePost(secret.clone()),
            Effect::SetPage(secret),
        ];
        let shown = format!("{events:?} {effects:?}");
        assert!(!shown.contains("As") && !shown.contains("cards"), "{shown}");
        assert_eq!(shown.matches("<21 bytes>").count(), 6, "{shown}");
    }
}
