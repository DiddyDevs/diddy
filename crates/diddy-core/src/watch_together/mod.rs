//! Watch together (#89): everybody in a call watches the same YouTube video, in sync. Play,
//! pause, seek and speed are shared; volume, mute and quality stay with each person.
//!
//! GPUI cannot show web pages, so the player is a small page that Diddy serves on 127.0.0.1
//! (see [`server`]); the UI shows it in a webview or the browser. [`Core::watch_together`]
//! creates one [`WatchTogether`] per call: it listens for the other members' messages (to-device
//! events, see [`transport`]), keeps the player page on the shared state and tells the UI what
//! changed. Dropping it stops everything. The rules are pure and tested: [`protocol`] (wire
//! format, last writer wins), [`youtube`], [`sponsorblock`], [`controller`] (drift, seeks, skips),
//! [`session`] and [`engine`], which ties them together; this file is the glue.
//!
//! The UI step: build the participants from the call session (`(user id, device id)` of every
//! member), call [`Core::watch_together`] when the call starts, [`WatchTogether::start`] with
//! what the user pastes, and show [`WatchSnapshot::player_url`] while
//! [`WatchSnapshot::visible`].

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use rand::Rng as _;
use tokio::task::JoinHandle;

use crate::Core;

pub mod controller;
pub mod engine;
pub mod prefs;
pub mod protocol;
pub mod server;
pub mod session;
pub mod sponsorblock;
pub mod transport;
pub mod youtube;

pub use engine::{PlayerError, QualityReport, WatchSnapshot, WatchToast};
pub use prefs::{WatchPrefs, quality_ignored};
pub use protocol::{CallDevice, Playback, SharedWatch};
pub use sponsorblock::SponsorCategory;
pub use youtube::{QualityChoice, VideoRef, parse_youtube_url, quality_label, watch_url};

use engine::{Effect, Engine};
use server::{PlayerReport, PlayerServer};
use transport::Incoming;

/// How often the player is compared with the shared state.
const TICK: std::time::Duration = std::time::Duration::from_millis(500);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// What was pasted is no link to a YouTube video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAYouTubeLink;

impl std::fmt::Display for NotAYouTubeLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("That is not a link to a YouTube video.")
    }
}

impl std::error::Error for NotAYouTubeLink {}

enum Command {
    Participants(Vec<CallDevice>),
    Prefs(WatchPrefs),
    Start(VideoRef),
    StopForEveryone,
    CloseForMe,
    Reopen,
}

/// Watch together in one call. Dropping it stops the listener, the player server and the timer.
pub struct WatchTogether {
    commands: async_channel::Sender<Command>,
    snapshot: Arc<Mutex<WatchSnapshot>>,
    changes: async_channel::Receiver<()>,
    player_url: String,
    task: JoinHandle<()>,
}

impl Drop for WatchTogether {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl WatchTogether {
    /// What to show now.
    pub fn snapshot(&self) -> WatchSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Gets a unit whenever the snapshot changed (several changes may come as one). Await it,
    /// then read [`WatchTogether::snapshot`].
    pub fn changes(&self) -> async_channel::Receiver<()> {
        self.changes.clone()
    }

    /// The page with the player, `http://127.0.0.1:<port>/<secret>/`. Known at once; the page
    /// stays dark until a video is on.
    pub fn player_url(&self) -> &str {
        &self.player_url
    }

    fn command(&self, command: Command) {
        // An error means the call is over: nothing left to do.
        let _ = self.commands.try_send(command);
    }

    /// The devices in the call, `(user id, device id)`, own device included. Call it whenever
    /// somebody joins or leaves; messages go to these devices and only these may change the
    /// video.
    pub fn set_participants(&self, participants: Vec<(String, String)>) {
        self.command(Command::Participants(
            participants
                .into_iter()
                .map(|(user_id, device_id)| CallDevice { user_id, device_id })
                .collect(),
        ));
    }

    /// Volume, mute, quality and SponsorBlock of this device (see [`WatchPrefs::from_settings`]).
    pub fn set_preferences(&self, prefs: WatchPrefs) {
        self.command(Command::Prefs(prefs));
    }

    /// Starts the video of a pasted link for everybody in the call.
    pub fn start(&self, input: &str) -> Result<VideoRef, NotAYouTubeLink> {
        let video = parse_youtube_url(input).ok_or(NotAYouTubeLink)?;
        self.command(Command::Start(video.clone()));
        Ok(video)
    }

    pub fn stop_for_everyone(&self) {
        self.command(Command::StopForEveryone);
    }

    /// Hides the video for you only; it keeps running for the others.
    pub fn close_for_me(&self) {
        self.command(Command::CloseForMe);
    }

    pub fn reopen(&self) {
        self.command(Command::Reopen);
    }
}

impl Core {
    /// Watch together for the call in `room`. `participants` are the devices in the call,
    /// `(user id, device id)` (see [`WatchTogether::set_participants`]).
    pub fn watch_together(
        &self,
        room: String,
        participants: Vec<(String, String)>,
        prefs: WatchPrefs,
    ) -> anyhow::Result<WatchTogether> {
        let (server, reports) = PlayerServer::start(&self.runtime_handle())
            .context("cannot start the player's local server")?;
        let player_url = server.url().to_owned();
        let (commands, command_receiver) = async_channel::unbounded();
        let (change_sender, changes) = async_channel::bounded(1);
        let snapshot = Arc::new(Mutex::new(WatchSnapshot {
            available: false,
            shared: None,
            closed_session: None,
            toast: None,
            player_url: player_url.clone(),
            error: None,
            quality: QualityReport::default(),
        }));
        let participants = participants
            .into_iter()
            .map(|(user_id, device_id)| CallDevice { user_id, device_id })
            .collect();
        let core = self.clone();
        let task = self.spawn(run(
            core,
            Setup {
                room,
                participants,
                prefs,
            },
            server,
            reports,
            command_receiver,
            Arc::clone(&snapshot),
            change_sender,
        ));
        Ok(WatchTogether {
            commands,
            snapshot,
            changes,
            player_url,
            task,
        })
    }
}

struct Setup {
    room: String,
    participants: Vec<CallDevice>,
    prefs: WatchPrefs,
}

enum Event {
    Command(Command),
    Incoming(Incoming),
    Report(PlayerReport),
    Segments(u64, Vec<sponsorblock::SkipSegment>),
    Tick,
}

/// Carries out what the engine decided.
struct Glue {
    client: matrix_sdk::Client,
    server: PlayerServer,
    segments: async_channel::Sender<(u64, Vec<sponsorblock::SkipSegment>)>,
}

impl Glue {
    fn run(&self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Player(command) => self.server.send(&command),
                Effect::Send { content, to } => {
                    let client = self.client.clone();
                    tokio::spawn(async move { transport::send(&client, &content, &to).await });
                }
                Effect::FetchSegments {
                    generation,
                    video_id,
                    categories,
                } => {
                    let segments = self.segments.clone();
                    tokio::spawn(async move {
                        let found = sponsorblock::fetch_segments(&video_id, &categories).await;
                        let _ = segments.send((generation, found)).await;
                    });
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    core: Core,
    setup: Setup,
    server: PlayerServer,
    reports: async_channel::Receiver<PlayerReport>,
    commands: async_channel::Receiver<Command>,
    snapshot: Arc<Mutex<WatchSnapshot>>,
    changed: async_channel::Sender<()>,
) {
    let Ok(client) = core.client().await else {
        return;
    };
    let (Some(user), Some(device)) = (client.user_id(), client.device_id()) else {
        return;
    };
    let (own_user, own_device) = (user.to_string(), device.to_string());
    let (_listener, incoming): (_, async_channel::Receiver<Incoming>) =
        transport::listen(&client, setup.room.clone());
    let (segment_sender, segments) = async_channel::unbounded();
    let player_url = server.url().to_owned();
    let mut engine = Engine::new(
        setup.room,
        own_user,
        own_device,
        server.origin().to_owned(),
        setup.participants,
        setup.prefs,
    );
    let glue = Glue {
        client,
        server,
        segments: segment_sender,
    };
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let effects = engine.begin(now_ms());
    glue.run(effects);
    let mut last = None;
    loop {
        let event = tokio::select! {
            Ok(command) = commands.recv() => Event::Command(command),
            Ok(message) = incoming.recv() => Event::Incoming(message),
            Ok(report) = reports.recv() => Event::Report(report),
            Ok((generation, found)) = segments.recv() => Event::Segments(generation, found),
            _ = ticker.tick() => Event::Tick,
        };
        let now = now_ms();
        let effects = match event {
            Event::Command(Command::Participants(devices)) => engine.set_participants(devices, now),
            Event::Command(Command::Prefs(prefs)) => engine.set_prefs(prefs, now),
            Event::Command(Command::Start(video)) => {
                engine.start(&video, now, |n| rand::rng().random_range(0..n))
            }
            Event::Command(Command::StopForEveryone) => engine.stop_for_everyone(now),
            Event::Command(Command::CloseForMe) => engine.close_for_me(now),
            Event::Command(Command::Reopen) => engine.reopen(now),
            Event::Incoming(message) => engine.on_incoming(message, now),
            Event::Report(report) => engine.on_report(report, now),
            Event::Segments(generation, found) => {
                engine.on_segments(generation, found);
                Vec::new()
            }
            Event::Tick => engine.tick(now),
        };
        glue.run(effects);

        let current = engine.snapshot(true, &player_url);
        if last.as_ref() != Some(&current) {
            *snapshot.lock().unwrap_or_else(PoisonError::into_inner) = current.clone();
            // A full channel already says "changed".
            let _ = changed.try_send(());
            last = Some(current);
        }
    }
}
