//! Watch together (#89): the host's part. The plugin that ships with Diddy
//! (`diddy-watch-together`) decides everything; Diddy serves the page with the YouTube player
//! (see [`server`]), which the UI shows in a webview or the browser, and carries out the
//! player commands of the plugin. The Matrix messages and SponsorBlock's HTTP request go
//! through the plugin host's services (`plugin_host`).

pub mod server;
pub mod youtube;

use anyhow::Context as _;

pub use server::{PlayerCommand, PlayerReport, PlayerServer};
pub use youtube::{QualityChoice, quality_label, watch_url};

use crate::Core;

impl Core {
    /// Starts the player page on 127.0.0.1. The receiver gets what the page reports; dropping
    /// the server stops it.
    pub fn player_server(
        &self,
    ) -> anyhow::Result<(PlayerServer, async_channel::Receiver<PlayerReport>)> {
        PlayerServer::start(&self.runtime_handle())
            .context("cannot start the player's local server")
    }
}
