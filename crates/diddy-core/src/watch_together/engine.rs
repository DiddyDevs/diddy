//! Everything that is decided while watching together, without a client, a socket or a clock:
//! the session, the controller and the player's state in one place. The glue in `mod.rs` feeds
//! it what happens (a message, a report of the player, a timer tick, a click) together with the
//! time, and carries out the [`Effect`]s it returns.

use serde_json::Value;

use super::controller::{Correction, PlayerTracker, WatchController};
use super::prefs::WatchPrefs;
use super::protocol::{
    CallDevice, SharedPatch, SharedWatch, WatchMessage, expected_position, is_call_participant,
    recipients, request_content, state_content,
};
use super::server::{PlayerCommand, PlayerReport};
use super::session::WatchSession;
use super::sponsorblock::{SkipSegment, SponsorCategory};
use super::transport::Incoming;
use super::youtube::{PlayerMessage, VideoRef, player_error_text};

/// How long a toast stays (ms).
const TOAST_MS: u64 = 4000;

#[derive(Clone, Debug, PartialEq)]
pub struct WatchToast {
    /// Grows with every toast, so the UI can tell two equal texts apart.
    pub id: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayerError {
    /// YouTube's error code.
    pub code: i32,
    pub text: String,
}

/// What YouTube says about the quality it plays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QualityReport {
    pub current: Option<String>,
    pub levels: Vec<String>,
}

/// What the UI shows. Changes are announced by [`super::WatchTogether::changes`].
#[derive(Clone, Debug, PartialEq)]
pub struct WatchSnapshot {
    /// Messages can be sent and received: you are logged in and listening.
    pub available: bool,
    pub shared: Option<SharedWatch>,
    /// The session you closed for yourself (it keeps running for the others).
    pub closed_session: Option<String>,
    pub toast: Option<WatchToast>,
    /// The page with the player: show it in a webview or the browser while
    /// [`WatchSnapshot::visible`].
    pub player_url: String,
    /// The player could not play the video.
    pub error: Option<PlayerError>,
    pub quality: QualityReport,
}

impl WatchSnapshot {
    /// A video is on (not stopped).
    pub fn running(&self) -> bool {
        self.shared.as_ref().is_some_and(SharedWatch::is_running)
    }

    /// The player should be on screen: a video is on and you did not close it.
    pub fn visible(&self) -> bool {
        self.shared.as_ref().is_some_and(|s| {
            s.is_running() && self.closed_session.as_deref() != Some(s.session.as_str())
        })
    }

    /// A video is on but closed for you (the button then says "show the video").
    pub fn hidden(&self) -> bool {
        self.running() && !self.visible()
    }
}

/// What the glue has to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// To-device message to these devices.
    Send {
        content: Value,
        to: Vec<CallDevice>,
    },
    Player(PlayerCommand),
    /// Load the segments of a video; give the answer to [`Engine::on_segments`].
    FetchSegments {
        generation: u64,
        video_id: String,
        categories: Vec<SponsorCategory>,
    },
}

pub struct Engine {
    room: String,
    own_user: String,
    own_device: String,
    /// The origin of the player page, which the embedded player needs.
    origin: String,
    participants: Vec<CallDevice>,
    prefs: WatchPrefs,
    session: WatchSession,
    controller: WatchController,
    tracker: PlayerTracker,
    segments: Vec<SkipSegment>,
    /// What `segments` were asked for: session and whether SponsorBlock is on.
    segments_key: Option<(String, bool)>,
    segments_generation: u64,
    /// The session the player page shows.
    loaded: Option<String>,
    ready: bool,
    /// The late-joiner request went out.
    requested: bool,
    quality: QualityReport,
    error: Option<PlayerError>,
    toast: Option<(WatchToast, u64)>,
}

impl Engine {
    pub fn new(
        room: String,
        own_user: String,
        own_device: String,
        origin: String,
        participants: Vec<CallDevice>,
        prefs: WatchPrefs,
    ) -> Self {
        Self {
            room,
            own_user,
            own_device,
            origin,
            participants,
            prefs,
            session: WatchSession::default(),
            controller: WatchController::default(),
            tracker: PlayerTracker::default(),
            segments: Vec::new(),
            segments_key: None,
            segments_generation: 0,
            loaded: None,
            ready: false,
            requested: false,
            quality: QualityReport::default(),
            error: None,
            toast: None,
        }
    }

    fn recipients(&self) -> Vec<CallDevice> {
        recipients(&self.participants, &self.own_user, &self.own_device)
    }

    fn broadcast(&self, shared: &SharedWatch, out: &mut Vec<Effect>) {
        let to = self.recipients();
        if !to.is_empty() {
            out.push(Effect::Send {
                content: state_content(&self.room, shared),
                to,
            });
        }
    }

    /// Asks the call for the current state, once somebody is there to answer.
    fn request_state(&mut self, out: &mut Vec<Effect>) {
        let to = self.recipients();
        if self.requested || to.is_empty() {
            return;
        }
        self.requested = true;
        out.push(Effect::Send {
            content: request_content(&self.room),
            to,
        });
    }

    /// Call this once the glue listens.
    pub fn begin(&mut self, now: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        self.request_state(&mut out);
        self.sync(now, &mut out);
        out
    }

    pub fn set_participants(&mut self, participants: Vec<CallDevice>, now: u64) -> Vec<Effect> {
        self.participants = participants;
        let mut out = Vec::new();
        self.request_state(&mut out);
        self.sync(now, &mut out);
        out
    }

    pub fn set_prefs(&mut self, prefs: WatchPrefs, now: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.ready && prefs != self.prefs {
            out.extend(prefs.commands().into_iter().map(Effect::Player));
        }
        self.prefs = prefs;
        self.sync(now, &mut out);
        out
    }

    /// Starts a video for everybody.
    pub fn start(
        &mut self,
        video: &VideoRef,
        now: u64,
        pick: impl FnMut(usize) -> usize,
    ) -> Vec<Effect> {
        let mut out = Vec::new();
        let shared = self.session.start(
            &video.video_id,
            f64::from(video.start),
            &self.own_user,
            now,
            pick,
        );
        self.broadcast(&shared, &mut out);
        self.sync(now, &mut out);
        out
    }

    pub fn stop_for_everyone(&mut self, now: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        if let Some(shared) = self.session.stop_for_everyone(&self.own_user, now) {
            self.broadcast(&shared, &mut out);
        }
        self.sync(now, &mut out);
        out
    }

    pub fn close_for_me(&mut self, now: u64) -> Vec<Effect> {
        self.session.close_for_me();
        let mut out = Vec::new();
        self.sync(now, &mut out);
        out
    }

    pub fn reopen(&mut self, now: u64) -> Vec<Effect> {
        self.session.reopen();
        let mut out = Vec::new();
        self.sync(now, &mut out);
        out
    }

    /// A message of another call member.
    pub fn on_incoming(&mut self, incoming: Incoming, now: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        if !is_call_participant(&self.participants, &incoming.sender) {
            return out;
        }
        match incoming.message {
            WatchMessage::State(message) => {
                if self.session.receive_message(message, &incoming.sender, now) {
                    self.sync(now, &mut out);
                    self.follow_player(now, &mut out);
                }
            }
            WatchMessage::Request { .. } => {
                if let Some(answer) = self.session.answer_request(now) {
                    let to: Vec<CallDevice> = self
                        .recipients()
                        .into_iter()
                        .filter(|device| device.user_id == incoming.sender)
                        .collect();
                    if !to.is_empty() {
                        out.push(Effect::Send {
                            content: state_content(&self.room, &answer),
                            to,
                        });
                    }
                }
            }
        }
        out
    }

    /// The segments a [`Effect::FetchSegments`] asked for. An answer to an older question is
    /// dropped.
    pub fn on_segments(&mut self, generation: u64, segments: Vec<SkipSegment>) {
        if generation == self.segments_generation {
            self.segments = segments;
        }
    }

    /// Something the player page reported.
    pub fn on_report(&mut self, report: PlayerReport, now: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        match report {
            PlayerReport::Connected => {
                // A page that starts (again) shows nothing yet: load the video into it.
                self.loaded = None;
                self.ready = false;
                self.sync(now, &mut out);
            }
            PlayerReport::Message(message) => self.on_player_message(&message, now, &mut out),
        }
        out
    }

    fn on_player_message(&mut self, message: &PlayerMessage, now: u64, out: &mut Vec<Effect>) {
        if self.loaded.is_none() {
            return;
        }
        let becomes_ready =
            !self.ready && matches!(message, PlayerMessage::Ready | PlayerMessage::Info(_));
        if becomes_ready {
            self.ready = true;
            out.push(Effect::Player(PlayerCommand::Listen));
            out.extend(self.prefs.commands().into_iter().map(Effect::Player));
        }
        let effect = self.tracker.on_message(message, &self.controller, now);
        let mut changed = false;
        if let Some(patch) = effect.change {
            changed = self.publish(patch, now, out);
        }
        if effect.started_playing {
            if self.error.take().is_some() {
                out.push(Effect::Player(PlayerCommand::ClearError));
            }
            out.extend(self.prefs.quality_command().map(Effect::Player));
        }
        if let Some((current, levels)) = effect.quality {
            if current.is_some() {
                self.quality.current = current;
            }
            if !levels.is_empty() {
                self.quality.levels = levels;
            }
        }
        if let Some(code) = effect.error {
            let text = player_error_text(code);
            out.push(Effect::Player(PlayerCommand::ShowError(text.clone())));
            self.error = Some(PlayerError { code, text });
        }
        if becomes_ready || changed {
            self.follow_player(now, out);
        }
    }

    /// A change you made in the player: shared with everybody.
    fn publish(&mut self, patch: SharedPatch, now: u64, out: &mut Vec<Effect>) -> bool {
        let Some(shared) = self.session.change(patch, &self.own_user, now) else {
            return false;
        };
        self.broadcast(&shared, out);
        self.sync(now, out);
        true
    }

    /// Regularly: expires toasts, follows the shared state (drift, seeks of the user,
    /// SponsorBlock).
    pub fn tick(&mut self, now: u64) -> Vec<Effect> {
        if self.toast.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.toast = None;
        }
        let mut out = Vec::new();
        self.follow_player(now, &mut out);
        out
    }

    fn follow_player(&mut self, now: u64, out: &mut Vec<Effect>) {
        if !self.ready || self.loaded.is_none() {
            return;
        }
        let result = self
            .controller
            .tick(self.tracker.sample(now), now, &self.segments);
        for correction in result.commands {
            out.push(Effect::Player(match correction {
                Correction::Play => PlayerCommand::Play,
                Correction::Pause => PlayerCommand::Pause,
                Correction::Seek(to) => {
                    self.tracker.seeked(to, now);
                    PlayerCommand::SeekTo(to)
                }
                Correction::Rate(rate) => PlayerCommand::SetRate(rate),
            }));
        }
        if let Some(patch) = result.change {
            self.publish(patch, now, out);
        }
        if let Some(segment) = result.skipped {
            let label = segment.category.label().to_lowercase();
            self.show_toast(format!("Skipped {label} segment (SponsorBlock)"), now);
        }
    }

    fn show_toast(&mut self, text: String, now: u64) {
        let id = self.toast.as_ref().map_or(1, |(toast, _)| toast.id + 1);
        self.toast = Some((WatchToast { id, text }, now + TOAST_MS));
    }

    /// Brings the player page and the segments in line with the session.
    fn sync(&mut self, now: u64, out: &mut Vec<Effect>) {
        let visible = self.session.visible().cloned();
        self.controller.set_shared(visible.as_ref());

        let wanted = visible.as_ref().map(|s| s.session.clone());
        if wanted != self.loaded {
            self.loaded = wanted;
            self.ready = false;
            self.tracker = PlayerTracker::default();
            self.error = None;
            self.quality = QualityReport::default();
            match &visible {
                Some(shared) => out.extend(
                    // Starts where the others are, so it does not first load at 0.
                    PlayerCommand::load(
                        &shared.video_id,
                        expected_position(shared, now),
                        &self.origin,
                    )
                    .map(Effect::Player),
                ),
                None => out.push(Effect::Player(PlayerCommand::Unload)),
            }
        }

        let key = visible
            .as_ref()
            .map(|s| (s.session.clone(), self.prefs.sponsorblock));
        if key != self.segments_key {
            self.segments.clear();
            self.segments_generation += 1;
            if let (Some(shared), true) = (&visible, self.prefs.sponsorblock) {
                out.push(Effect::FetchSegments {
                    generation: self.segments_generation,
                    video_id: shared.video_id.clone(),
                    categories: self.prefs.categories().to_vec(),
                });
            }
            self.segments_key = key;
        }
    }

    pub fn snapshot(&self, available: bool, player_url: &str) -> WatchSnapshot {
        WatchSnapshot {
            available,
            shared: self.session.shared().cloned(),
            closed_session: self.session.closed_session().map(str::to_owned),
            toast: self.toast.as_ref().map(|(toast, _)| toast.clone()),
            player_url: player_url.to_owned(),
            error: self.error.clone(),
            quality: self.quality.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch_together::protocol::{Playback, StateMessage};
    use crate::watch_together::youtube::{PlayerInfo, player_state};

    const T0: u64 = 1_000_000;
    const ID: &str = "dQw4w9WgXcQ";

    fn device(user: &str, device: &str) -> CallDevice {
        CallDevice {
            user_id: user.into(),
            device_id: device.into(),
        }
    }

    fn call() -> Vec<CallDevice> {
        vec![
            device("@me:x", "LAPTOP"),
            device("@me:x", "PHONE"),
            device("@bob:x", "B1"),
        ]
    }

    fn engine_with(prefs: WatchPrefs) -> Engine {
        Engine::new(
            "!room:x".into(),
            "@me:x".into(),
            "LAPTOP".into(),
            "http://127.0.0.1:9".into(),
            call(),
            prefs,
        )
    }

    fn engine() -> Engine {
        engine_with(WatchPrefs::default())
    }

    fn video() -> VideoRef {
        VideoRef {
            video_id: ID.into(),
            start: 30,
        }
    }

    fn players(effects: &[Effect]) -> Vec<&PlayerCommand> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Player(command) => Some(command),
                _ => None,
            })
            .collect()
    }

    fn sends(effects: &[Effect]) -> Vec<(&Value, &Vec<CallDevice>)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Send { content, to } => Some((content, to)),
                _ => None,
            })
            .collect()
    }

    fn info(time: f64, state: i32) -> PlayerReport {
        PlayerReport::Message(PlayerMessage::Info(PlayerInfo {
            current_time: Some(time),
            player_state: Some(state),
            duration: Some(600.0),
            ..PlayerInfo::default()
        }))
    }

    fn state_message(seq: u64, state: Playback, position: f64, ts: u64) -> Incoming {
        Incoming {
            sender: "@bob:x".into(),
            message: WatchMessage::State(StateMessage {
                room: "!room:x".into(),
                session: "BobSession123456".into(),
                video_id: ID.into(),
                state,
                position,
                rate: 1.0,
                ts,
                seq,
            }),
        }
    }

    /// An engine with a video running and the page ready and in sync.
    fn watching() -> (Engine, u64) {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        e.on_report(PlayerReport::Connected, T0);
        let mut now = T0;
        for _ in 0..4 {
            now += 500;
            let expected = e.session.position(now).unwrap();
            e.on_report(info(expected, player_state::PLAYING), now);
            e.tick(now);
        }
        (e, now)
    }

    #[test]
    fn the_late_joiner_request_goes_out_once_somebody_is_there() {
        let mut e = Engine::new(
            "!room:x".into(),
            "@me:x".into(),
            "LAPTOP".into(),
            "http://127.0.0.1:9".into(),
            vec![device("@me:x", "LAPTOP")],
            WatchPrefs::default(),
        );
        assert!(sends(&e.begin(T0)).is_empty());
        let out = e.set_participants(call(), T0);
        let sent = sends(&out);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, &request_content("!room:x"));
        assert_eq!(
            sent[0].1,
            &[device("@bob:x", "B1"), device("@me:x", "PHONE")]
        );
        assert!(sends(&e.set_participants(call(), T0)).is_empty());
    }

    #[test]
    fn starting_sends_the_state_to_the_others_and_loads_the_player_where_it_starts() {
        let mut e = engine();
        let out = e.start(&video(), T0, |_| 1);
        let sent = sends(&out);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0["kind"], "state");
        assert_eq!(sent[0].0["seq"], 1);
        assert_eq!(sent[0].0["position"], 30.0);
        assert!(!sent[0].1.contains(&device("@me:x", "LAPTOP")));
        assert!(sent[0].1.contains(&device("@me:x", "PHONE")));
        let [PlayerCommand::Load { embed_url, .. }] = players(&out)[..] else {
            panic!("expected one load: {out:?}");
        };
        assert!(embed_url.contains("start=30"));
        assert!(embed_url.contains("origin=http%3A%2F%2F127.0.0.1%3A9"));
        let snapshot = e.snapshot(true, "http://127.0.0.1:9/t/");
        assert!(snapshot.visible() && snapshot.running() && !snapshot.hidden());
    }

    #[test]
    fn a_state_from_a_stranger_is_ignored() {
        let mut e = engine();
        let mut stranger = state_message(5, Playback::Playing, 0.0, T0);
        stranger.sender = "@mallory:x".into();
        assert!(e.on_incoming(stranger, T0).is_empty());
        assert!(e.snapshot(true, "").shared.is_none());
    }

    #[test]
    fn a_state_from_the_call_shows_the_video_and_an_older_one_does_not_replace_it() {
        let mut e = engine();
        let out = e.on_incoming(state_message(5, Playback::Playing, 100.0, T0), T0 + 2000);
        let [PlayerCommand::Load { embed_url, .. }] = players(&out)[..] else {
            panic!("expected one load");
        };
        assert!(embed_url.contains("start=102"));
        assert!(
            e.on_incoming(state_message(4, Playback::Paused, 0.0, T0), T0)
                .is_empty()
        );
        assert_eq!(e.snapshot(true, "").shared.unwrap().seq, 5);
    }

    #[test]
    fn stopping_for_everyone_sends_and_unloads() {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        let out = e.stop_for_everyone(T0 + 1000);
        assert_eq!(sends(&out)[0].0["state"], "stopped");
        assert_eq!(players(&out), [&PlayerCommand::Unload]);
        assert!(!e.snapshot(true, "").running());
        assert!(e.stop_for_everyone(T0 + 2000).is_empty());
    }

    #[test]
    fn closing_for_me_unloads_and_reopening_loads_again_where_the_others_are() {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        let out = e.close_for_me(T0 + 1000);
        assert_eq!(players(&out), [&PlayerCommand::Unload]);
        let snapshot = e.snapshot(true, "");
        assert!(snapshot.hidden() && !snapshot.visible());
        let out = e.reopen(T0 + 11_000);
        let [PlayerCommand::Load { embed_url, .. }] = players(&out)[..] else {
            panic!("expected one load");
        };
        assert!(embed_url.contains("start=41"));
    }

    #[test]
    fn a_reloaded_page_gets_the_video_again() {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        let out = e.on_report(PlayerReport::Connected, T0 + 5000);
        let [PlayerCommand::Load { embed_url, .. }] = players(&out)[..] else {
            panic!("expected one load");
        };
        assert!(embed_url.contains("start=35"));
        // nothing is loaded into a page when there is nothing to watch
        let mut idle = engine();
        assert!(idle.on_report(PlayerReport::Connected, T0).is_empty());
    }

    #[test]
    fn the_first_message_of_the_player_makes_it_ready_and_applies_the_local_choices() {
        let mut e = engine_with(WatchPrefs {
            volume: 55,
            muted: true,
            quality: crate::watch_together::youtube::QualityChoice::Hd720,
            sponsorblock: false,
        });
        e.start(&video(), T0, |_| 1);
        e.on_report(PlayerReport::Connected, T0);
        let out = e.on_report(info(30.0, player_state::UNSTARTED), T0 + 500);
        let commands = players(&out);
        assert_eq!(commands[0], &PlayerCommand::Listen);
        assert_eq!(commands[1], &PlayerCommand::SetVolume(55));
        assert_eq!(commands[2], &PlayerCommand::Mute);
        assert_eq!(commands[3], &PlayerCommand::SetQuality("hd720".into()));
        // not again with the next message
        let out = e.on_report(info(30.0, player_state::UNSTARTED), T0 + 600);
        assert!(!players(&out).contains(&&PlayerCommand::Listen));
    }

    #[test]
    fn messages_of_a_player_without_a_video_are_ignored() {
        let mut e = engine();
        assert!(e.on_report(info(1.0, player_state::PLAYING), T0).is_empty());
        assert!(!e.ready);
    }

    #[test]
    fn a_player_that_does_not_play_is_told_to_play() {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        e.on_report(PlayerReport::Connected, T0);
        let out = e.on_report(info(30.0, player_state::CUED), T0 + 500);
        assert!(players(&out).contains(&&PlayerCommand::Play));
    }

    #[test]
    fn a_drifting_player_is_seeked_back() {
        let (mut e, now) = watching();
        let now = now + 500;
        e.on_report(info(5.0, player_state::PLAYING), now);
        let out = e.tick(now);
        // the report already moved the position; the tick either seeks or noticed the user
        assert!(
            players(&out)
                .iter()
                .any(|c| matches!(c, PlayerCommand::SeekTo(_)))
                || !sends(&out).is_empty()
        );
    }

    #[test]
    fn pausing_in_the_player_is_shared() {
        let (mut e, now) = watching();
        // let the suppression of our own commands pass
        let now = now + 5000;
        let out = e.on_report(
            PlayerReport::Message(PlayerMessage::State(player_state::PAUSED)),
            now,
        );
        let sent = sends(&out);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0["state"], "paused");
        assert_eq!(e.snapshot(true, "").shared.unwrap().state, Playback::Paused);
    }

    #[test]
    fn a_seek_of_the_user_is_shared_after_the_player_was_in_sync() {
        let (mut e, now) = watching();
        let now = now + 1500;
        e.tick(now);
        let now = now + 500;
        e.on_report(info(400.0, player_state::PLAYING), now);
        let out = e.tick(now);
        let sent = sends(&out);
        assert_eq!(sent.len(), 1, "{out:?}");
        assert_eq!(sent[0].0["position"], 400.0);
    }

    #[test]
    fn an_error_shows_over_the_video_until_it_plays_again() {
        let (mut e, now) = watching();
        let out = e.on_report(PlayerReport::Message(PlayerMessage::Error(150)), now);
        assert!(matches!(players(&out)[..], [PlayerCommand::ShowError(_)]));
        let error = e.snapshot(true, "").error.unwrap();
        assert_eq!(error.code, 150);
        assert!(error.text.contains("outside YouTube"));
        let out = e.on_report(
            PlayerReport::Message(PlayerMessage::State(player_state::PLAYING)),
            now + 100,
        );
        assert!(players(&out).contains(&&PlayerCommand::ClearError));
        assert!(e.snapshot(true, "").error.is_none());
        // a new video forgets the error as well
        e.on_report(PlayerReport::Message(PlayerMessage::Error(100)), now + 200);
        e.start(&video(), now + 300, |_| 2);
        assert!(e.snapshot(true, "").error.is_none());
    }

    #[test]
    fn the_reported_quality_is_kept() {
        let (mut e, now) = watching();
        e.on_report(
            PlayerReport::Message(PlayerMessage::Quality("large".into())),
            now,
        );
        e.on_report(
            PlayerReport::Message(PlayerMessage::Info(PlayerInfo {
                available_quality_levels: Some(vec!["large".into(), "hd720".into()]),
                ..PlayerInfo::default()
            })),
            now,
        );
        let quality = e.snapshot(true, "").quality;
        assert_eq!(quality.current.as_deref(), Some("large"));
        assert_eq!(quality.levels, ["large", "hd720"]);
    }

    #[test]
    fn changed_choices_reach_a_ready_player_only() {
        let mut e = engine();
        let louder = WatchPrefs {
            volume: 90,
            ..WatchPrefs::default()
        };
        assert!(e.set_prefs(louder.clone(), T0).is_empty());
        e.start(&video(), T0, |_| 1);
        e.on_report(PlayerReport::Connected, T0);
        e.on_report(info(30.0, player_state::PLAYING), T0 + 500);
        let quieter = WatchPrefs {
            volume: 10,
            ..louder
        };
        let out = e.set_prefs(quieter, T0 + 1000);
        assert!(players(&out).contains(&&PlayerCommand::SetVolume(10)));
    }

    #[test]
    fn sponsorblock_segments_are_fetched_for_the_session_and_skipped() {
        let mut e = engine_with(WatchPrefs {
            sponsorblock: true,
            ..WatchPrefs::default()
        });
        let out = e.start(&video(), T0, |_| 1);
        let Some(Effect::FetchSegments {
            generation,
            video_id,
            categories,
        }) = out
            .iter()
            .find(|e| matches!(e, Effect::FetchSegments { .. }))
        else {
            panic!("no fetch: {out:?}");
        };
        assert_eq!(
            (video_id.as_str(), categories.as_slice()),
            (ID, &SponsorCategory::DEFAULT[..])
        );
        // an answer to an older question is dropped
        e.on_segments(generation - 1, vec![]);
        e.on_segments(
            *generation,
            vec![SkipSegment {
                start: 40.0,
                end: 60.0,
                category: SponsorCategory::Sponsor,
                uuid: "u".into(),
            }],
        );
        assert_eq!(e.segments.len(), 1);

        e.on_report(PlayerReport::Connected, T0);
        let mut now = T0;
        // in sync before the segment at 40 s (the video started at 30 s)
        for _ in 0..4 {
            now += 500;
            let expected = e.session.position(now).unwrap();
            e.on_report(info(expected, player_state::PLAYING), now);
            e.tick(now);
        }
        now = T0 + 10_000;
        let out = e.on_report(info(40.0, player_state::PLAYING), now);
        let out: Vec<Effect> = out.into_iter().chain(e.tick(now)).collect();
        assert!(
            players(&out).contains(&&PlayerCommand::SeekTo(60.0)),
            "{out:?}"
        );
        let sent = sends(&out);
        assert_eq!(sent[0].0["position"], 60.0);
        let toast = e.snapshot(true, "").toast.unwrap();
        assert_eq!(toast.text, "Skipped sponsor segment (SponsorBlock)");
        // the toast goes away
        e.tick(now + TOAST_MS);
        assert!(e.snapshot(true, "").toast.is_none());
    }

    #[test]
    fn switching_sponsorblock_off_forgets_the_segments() {
        let mut e = engine_with(WatchPrefs {
            sponsorblock: true,
            ..WatchPrefs::default()
        });
        e.start(&video(), T0, |_| 1);
        let generation = e.segments_generation;
        e.on_segments(
            generation,
            vec![SkipSegment {
                start: 1.0,
                end: 5.0,
                category: SponsorCategory::Sponsor,
                uuid: "u".into(),
            }],
        );
        let out = e.set_prefs(WatchPrefs::default(), T0 + 1);
        assert!(e.segments.is_empty());
        assert!(
            !out.iter()
                .any(|e| matches!(e, Effect::FetchSegments { .. }))
        );
    }

    #[test]
    fn a_late_joiners_request_is_answered_to_that_user_only() {
        let (mut e, now) = watching();
        let request = Incoming {
            sender: "@bob:x".into(),
            message: WatchMessage::Request {
                room: "!room:x".into(),
            },
        };
        let out = e.on_incoming(request, now + 2000);
        let sent = sends(&out);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, &[device("@bob:x", "B1")]);
        assert_eq!(sent[0].0["kind"], "state");
        assert_eq!(sent[0].0["ts"], now + 2000);
        let expected = e.session.position(now + 2000).unwrap();
        assert_eq!(sent[0].0["position"], (expected * 1000.0).round() / 1000.0);
        // no state, no answer; a stranger gets none either
        let mut empty = engine();
        let request = Incoming {
            sender: "@bob:x".into(),
            message: WatchMessage::Request {
                room: "!room:x".into(),
            },
        };
        assert!(empty.on_incoming(request, T0).is_empty());
        let stranger = Incoming {
            sender: "@mallory:x".into(),
            message: WatchMessage::Request {
                room: "!room:x".into(),
            },
        };
        assert!(e.on_incoming(stranger, now).is_empty());
    }
}
