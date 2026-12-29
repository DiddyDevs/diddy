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
#[cfg(not(target_family = "wasm"))]
use anyhow::Context as _;

pub use call_messages::{CallDevice, CallMessage, SendMode};
pub use call_people::{CallPeople, DeviceKeyChanges};
pub use http::HttpAnswer;
pub use page::{PageReport, PageServer};

use crate::{Core, CoreFuture};

/// Listening for call messages. Dropping it stops listening.
pub type CallMessages = Subscription<CallMessage>;

pub struct Subscription<T> {
    receiver: async_channel::Receiver<T>,
    task: JoinHandle<()>,
}

impl<T> Subscription<T> {
    pub fn receiver(&self) -> async_channel::Receiver<T> {
        self.receiver.clone()
    }
}

impl<T> Drop for Subscription<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Core {
    /// Listens for to-device messages of `event_types`; those that are no plugin's are never
    /// handed on (see [`call_messages::parse_event`]).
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
            let content = call_messages::outgoing(&event_type, &content)?;
            let client = core.client().await?;
            let strategy = core.to_device_strategy();
            call_messages::send(&client, &event_type, &content, &to, mode, strategy).await;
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
        Ok(PageServer::start())
    }

    /// An HTTPS GET for a plugin that may fetch from `hosts` (see [`http::get`]).
    pub fn plugin_http_get(&self, url: String, hosts: Vec<String>) -> CoreFuture<HttpAnswer> {
        self.run(async move { http::get(&url, &hosts).await })
    }
}
