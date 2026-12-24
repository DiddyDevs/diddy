//! What Diddy does for plugins (`diddy-plugins`) that needs the Matrix client or the network:
//! the to-device messages of a call ([`call_messages`]), the names and keys of its people
//! ([`call_people`]), HTTPS requests ([`http`]) and the local server of a plugin's page
//! ([`page`]). The
//! plugin host has already checked that the plugin may (permissions, the manifest's event
//! types and hosts, recipients in the call); these check again what they can, so a mistake on
//! one side is not enough.

pub mod call_messages;
pub mod call_people;
pub mod http;
pub mod page;

use crate::tasks::task::JoinHandle;
use anyhow::Context as _;

pub use call_messages::{CallDevice, CallMessage, SendMode};
pub use call_people::{CallPeople, DeviceKeyChanges};
pub use http::HttpAnswer;
pub use page::{PageReport, PageServer};

use crate::{Core, CoreFuture};

/// Listening for call messages. Dropping it stops listening.
pub struct CallMessages {
    receiver: async_channel::Receiver<CallMessage>,
    task: JoinHandle<()>,
}

impl CallMessages {
    pub fn receiver(&self) -> async_channel::Receiver<CallMessage> {
        self.receiver.clone()
    }
}

impl Drop for CallMessages {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Core {
    /// Listens for to-device messages of `event_types` (none of the `m.` namespace, which the
    /// plugin host never lets a plugin list).
    pub fn call_messages(&self, event_types: Vec<String>) -> CallMessages {
        let (sender, receiver) = async_channel::bounded(64);
        let core = self.clone();
        let task = self.spawn(async move {
            let Ok(client) = core.client().await else {
                return;
            };
            let (_guard, incoming) = call_messages::listen(&client, event_types);
            while let Ok(message) = incoming.recv().await {
                if sender.send(message).await.is_err() {
                    return;
                }
            }
        });
        CallMessages { receiver, task }
    }

    /// Sends a to-device message of `event_type` to `to`: encrypted where the keys are
    /// known, plain to the other devices. `content` is a JSON object.
    pub fn send_call_message(
        &self,
        event_type: String,
        content: String,
        to: Vec<CallDevice>,
    ) -> CoreFuture<()> {
        self.send_to_call(event_type, content, to, SendMode::PreferEncrypted)
    }

    /// As [`Core::send_call_message`], but never in plain text: a device whose keys are not
    /// known gets nothing.
    pub fn send_encrypted_call_message(
        &self,
        event_type: String,
        content: String,
        to: Vec<CallDevice>,
    ) -> CoreFuture<()> {
        self.send_to_call(event_type, content, to, SendMode::EncryptedOnly)
    }

    fn send_to_call(
        &self,
        event_type: String,
        content: String,
        to: Vec<CallDevice>,
        mode: SendMode,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            anyhow::ensure!(
                !event_type.starts_with("m."),
                "plugins cannot send Matrix protocol messages"
            );
            let content: serde_json::Value =
                serde_json::from_str(&content).context("the content is no JSON")?;
            anyhow::ensure!(content.is_object(), "the content is no JSON object");
            let client = core.client().await?;
            call_messages::send(&client, &event_type, &content, &to, mode).await;
            Ok(())
        })
    }

    /// Starts the server of a plugin's page on 127.0.0.1. The receiver gets what the page
    /// reports; dropping the server stops it.
    pub fn plugin_page_server(
        &self,
    ) -> anyhow::Result<(PageServer, async_channel::Receiver<PageReport>)> {
        #[cfg(not(target_family = "wasm"))]
        {
            PageServer::start(&self.runtime_handle())
                .context("cannot start the page's local server")
        }
        #[cfg(target_family = "wasm")]
        anyhow::bail!("Plugin pages require the desktop app")
    }

    /// An HTTPS GET for a plugin that may fetch from `hosts` (see [`http::get`]).
    pub fn plugin_http_get(&self, url: String, hosts: Vec<String>) -> CoreFuture<HttpAnswer> {
        self.run(async move { http::get(&url, &hosts).await })
    }
}
