//! Everything that is decided while watching together, without a client, a socket or a clock:
//! the session, the controller and the player's state in one place. The plugin feeds
//! it what happens (a message, a report of the player, a timer tick, a click) together with the
//! time, and carries out the [`Effect`]s it returns.

use serde_json::Value;

use crate::controller::{Correction, DRIFT_LIMIT, PlayerTracker, WatchController};
use crate::player::{PlayerCommand, PlayerReport};
use crate::prefs::WatchPrefs;
use crate::protocol::{
    CallDevice, Incoming, Playback, SharedPatch, SharedWatch, WatchMessage, expected_position,
    is_call_participant, recipients, request_content, state_content,
};
use crate::session::WatchSession;
use crate::sponsorblock::{SkipSegment, SponsorCategory};
use crate::youtube::{PlayerMessage, VideoRef};

/// So many messages of people who are not in the call (yet) are kept, the newest.
const MAX_EARLY: usize = 16;

/// How long a toast stays (ms).
const TOAST_MS: u64 = 4000;

/// A state that comes within this of the request of a late joiner, to somebody who had none, is
/// the answer to it (ms).
const ANSWER_MS: u64 = 5000;

/// What a toast tells, worded in the user's language when it is shown.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    /// What somebody else in the call did to the video.
    Did { user_id: String, change: Change },
    /// SponsorBlock skipped a segment.
    Skipped(SponsorCategory),
}

/// What somebody did to the shared video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Started,
    Stopped,
    Paused,
    Resumed,
    /// To this many seconds into the video.
    Jumped(u32),
    Speed(f64),
}

/// What happened between two shared states at `now`; `None` when they say the same, as a state
/// restated later does.
pub fn change_between(before: &SharedWatch, after: &SharedWatch, now: u64) -> Option<Change> {
    if before.session != after.session {
        return after.is_running().then_some(Change::Started);
    }
    if !after.is_running() {
        return before.is_running().then_some(Change::Stopped);
    }
    if before.state != after.state {
        return Some(if after.state == Playback::Paused {
            Change::Paused
        } else {
            Change::Resumed
        });
    }
    if (before.rate - after.rate).abs() >= 0.01 {
        return Some(Change::Speed(after.rate));
    }
    let to = expected_position(after, now);
    ((expected_position(before, now) - to).abs() > DRIFT_LIMIT).then_some(Change::Jumped(to as u32))
}

#[derive(Clone, Debug, PartialEq)]
pub struct WatchToast {
    /// Grows with every toast, so the UI can tell two equal texts apart.
    pub id: u64,
    pub notice: Notice,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayerError {
    /// YouTube's error code.
    pub code: i32,
}

/// What YouTube says about the quality it plays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QualityReport {
    pub current: Option<String>,
    pub levels: Vec<String>,
}

/// What the call view shows (Diddy gets it as the WIT `watch-view`).
#[derive(Clone, Debug, PartialEq)]
pub struct WatchSnapshot {
    pub shared: Option<SharedWatch>,
    /// The session you closed for yourself (it keeps running for the others).
    pub closed_session: Option<String>,
    pub toast: Option<WatchToast>,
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

#[derive(Clone, Debug)]
pub struct Engine {
    room: String,
    own: CallDevice,
    participants: Vec<CallDevice>,
    /// Messages of people we do not see in the call yet, and when they came: the news that
    /// somebody joined takes another way than their messages, so it may come second.
    early: Vec<(Incoming, u64)>,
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
    /// When the late-joiner request went out.
    requested_at: Option<u64>,
    quality: QualityReport,
    error: Option<PlayerError>,
    toast: Option<(WatchToast, u64)>,
}

impl Engine {
    pub fn new(
        room: String,
        own_user: String,
        own_device: String,
        participants: Vec<CallDevice>,
        prefs: WatchPrefs,
    ) -> Self {
        Self {
            room,
            own: CallDevice {
                user_id: own_user,
                device_id: own_device,
            },
            participants,
            early: Vec::new(),
            prefs,
            session: WatchSession::default(),
            controller: WatchController::default(),
            tracker: PlayerTracker::default(),
            segments: Vec::new(),
            segments_key: None,
            segments_generation: 0,
            loaded: None,
            ready: false,
            requested_at: None,
            quality: QualityReport::default(),
            error: None,
            toast: None,
        }
    }

    /// The room of the call.
    pub fn room(&self) -> &str {
        &self.room
    }

    fn recipients(&self) -> Vec<CallDevice> {
        recipients(&self.participants, &self.own)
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
    fn request_state(&mut self, now: u64, out: &mut Vec<Effect>) {
        let to = self.recipients();
        if self.requested_at.is_some() || to.is_empty() {
            return;
        }
        self.requested_at = Some(now);
        out.push(Effect::Send {
            content: request_content(&self.room),
            to,
        });
    }

    /// Call this once the glue listens.
    pub fn begin(&mut self, now: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        self.request_state(now, &mut out);
        self.sync(now, &mut out);
        out
    }

    pub fn set_participants(&mut self, participants: Vec<CallDevice>, now: u64) -> Vec<Effect> {
        self.participants = participants;
        let mut out = Vec::new();
        self.request_state(now, &mut out);
        self.sync(now, &mut out);
        for (incoming, came) in std::mem::take(&mut self.early) {
            if is_call_participant(&self.participants, &incoming.sender) {
                out.extend(self.receive(incoming, came, now));
            } else {
                self.early.push((incoming, came));
            }
        }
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
            &self.own,
            now,
            pick,
        );
        self.broadcast(&shared, &mut out);
        self.sync(now, &mut out);
        out
    }

    pub fn stop_for_everyone(&mut self, now: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        if let Some(shared) = self.session.stop_for_everyone(&self.own, now) {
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

    /// A message of another call member. One of somebody else waits until they are in the call.
    pub fn on_incoming(&mut self, incoming: Incoming, now: u64) -> Vec<Effect> {
        if is_call_participant(&self.participants, &incoming.sender) {
            return self.receive(incoming, now, now);
        }
        if self.early.len() == MAX_EARLY {
            self.early.remove(0);
        }
        self.early.push((incoming, now));
        Vec::new()
    }

    /// A message of a call member that came at `at`.
    fn receive(&mut self, incoming: Incoming, at: u64, now: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        match incoming.message {
            WatchMessage::State(message) => {
                let before = self.session.shared().cloned();
                if self.session.receive_message(message, &incoming.sender, at) {
                    self.tell(before.as_ref(), &incoming.sender, at, now);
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

    /// Says what `sender` did to the video, whose message that came at `came` replaced `before`
    /// just now. Only somebody's own change is told.
    fn tell(&mut self, before: Option<&SharedWatch>, sender: &str, came: u64, now: u64) {
        let Some(shared) = self.session.shared() else {
            return;
        };
        // The author is the sender's claim: without this, one person in the call could put words
        // into another's mouth. It also keeps quiet about changes that are only passed on.
        let own_words = shared.author.user_id == sender;
        if !own_words || sender == self.own.user_id {
            return;
        }
        let change = match before {
            Some(before) => change_between(before, shared, now),
            // Nothing was on here: soon after asking, this is the answer for a late joiner.
            None => (shared.is_running()
                && self
                    .requested_at
                    .is_none_or(|asked| came < asked || came - asked > ANSWER_MS))
            .then_some(Change::Started),
        };
        // Of a video you closed, only a new one is of interest.
        let closed = self.session.closed_session() == Some(shared.session.as_str());
        if let Some(change) = change
            && (!closed || change == Change::Started)
        {
            let user_id = sender.to_owned();
            self.show_toast(Notice::Did { user_id, change }, now);
        }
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
            out.push(Effect::Player(PlayerCommand::ShowError(code)));
            self.error = Some(PlayerError { code });
        }
        if becomes_ready || changed {
            self.follow_player(now, out);
        }
    }

    /// A change you made in the player: shared with everybody.
    fn publish(&mut self, patch: SharedPatch, now: u64, out: &mut Vec<Effect>) -> bool {
        let Some(shared) = self.session.change(patch, &self.own, now) else {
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
            self.show_toast(Notice::Skipped(segment.category), now);
        }
    }

    fn show_toast(&mut self, notice: Notice, now: u64) {
        let id = self.toast.as_ref().map_or(1, |(toast, _)| toast.id + 1);
        self.toast = Some((WatchToast { id, notice }, now + TOAST_MS));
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
                // Starts where the others are, so it does not first load at 0.
                Some(shared) => out.push(Effect::Player(PlayerCommand::Load {
                    video_id: shared.video_id.clone(),
                    start: expected_position(shared, now),
                })),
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

    pub fn snapshot(&self) -> WatchSnapshot {
        WatchSnapshot {
            shared: self.session.shared().cloned(),
            closed_session: self.session.closed_session().map(str::to_owned),
            toast: self.toast.as_ref().map(|(toast, _)| toast.clone()),
            error: self.error.clone(),
            quality: self.quality.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::StateMessage;
    use crate::youtube::{PlayerInfo, player_state};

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
                author: None,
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
        let [PlayerCommand::Load { video_id, start }] = players(&out)[..] else {
            panic!("expected one load: {out:?}");
        };
        assert_eq!((video_id.as_str(), *start), (ID, 30.0));
        let snapshot = e.snapshot();
        assert!(snapshot.visible() && snapshot.running() && !snapshot.hidden());
    }

    #[test]
    fn a_state_from_a_stranger_is_ignored() {
        let mut e = engine();
        let mut stranger = state_message(5, Playback::Playing, 0.0, T0);
        stranger.sender = "@mallory:x".into();
        assert!(e.on_incoming(stranger, T0).is_empty());
        assert!(e.snapshot().shared.is_none());
    }

    #[test]
    fn what_somebody_says_before_we_see_them_join_counts_once_we_do() {
        let mut e = Engine::new(
            "!room:x".into(),
            "@me:x".into(),
            "LAPTOP".into(),
            vec![device("@me:x", "LAPTOP")],
            WatchPrefs::default(),
        );
        let early = state_message(5, Playback::Playing, 100.0, T0);
        assert!(e.on_incoming(early, T0).is_empty());
        // Somebody else joins: that does not make it count.
        e.set_participants(vec![device("@carol:x", "C")], T0 + 1000);
        assert!(e.snapshot().shared.is_none());
        let out = e.set_participants(call(), T0 + 2000);
        let [PlayerCommand::Load { start, .. }] = players(&out)[..] else {
            panic!("expected one load: {out:?}");
        };
        assert_eq!(*start, 102.0);
    }

    #[test]
    fn strangers_cannot_fill_the_memory() {
        let mut e = engine();
        for seq in 0..100 {
            let mut stranger = state_message(seq, Playback::Playing, 0.0, T0);
            stranger.sender = "@mallory:x".into();
            e.on_incoming(stranger, T0);
        }
        assert_eq!(e.early.len(), MAX_EARLY);
    }

    #[test]
    fn a_state_from_the_call_shows_the_video_and_an_older_one_does_not_replace_it() {
        let mut e = engine();
        let out = e.on_incoming(state_message(5, Playback::Playing, 100.0, T0), T0 + 2000);
        let [PlayerCommand::Load { start, .. }] = players(&out)[..] else {
            panic!("expected one load");
        };
        assert_eq!(start.floor(), 102.0);
        assert!(
            e.on_incoming(state_message(4, Playback::Paused, 0.0, T0), T0)
                .is_empty()
        );
        assert_eq!(e.snapshot().shared.unwrap().seq, 5);
    }

    #[test]
    fn stopping_for_everyone_sends_and_unloads() {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        let out = e.stop_for_everyone(T0 + 1000);
        assert_eq!(sends(&out)[0].0["state"], "stopped");
        assert_eq!(players(&out), [&PlayerCommand::Unload]);
        assert!(!e.snapshot().running());
        assert!(e.stop_for_everyone(T0 + 2000).is_empty());
    }

    #[test]
    fn closing_for_me_unloads_and_reopening_loads_again_where_the_others_are() {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        let out = e.close_for_me(T0 + 1000);
        assert_eq!(players(&out), [&PlayerCommand::Unload]);
        let snapshot = e.snapshot();
        assert!(snapshot.hidden() && !snapshot.visible());
        let out = e.reopen(T0 + 11_000);
        let [PlayerCommand::Load { start, .. }] = players(&out)[..] else {
            panic!("expected one load");
        };
        assert_eq!(start.floor(), 41.0);
    }

    #[test]
    fn a_reloaded_page_gets_the_video_again() {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        let out = e.on_report(PlayerReport::Connected, T0 + 5000);
        let [PlayerCommand::Load { start, .. }] = players(&out)[..] else {
            panic!("expected one load");
        };
        assert_eq!(start.floor(), 35.0);
        // nothing is loaded into a page when there is nothing to watch
        let mut idle = engine();
        assert!(idle.on_report(PlayerReport::Connected, T0).is_empty());
    }

    #[test]
    fn the_first_message_of_the_player_makes_it_ready_and_applies_the_local_choices() {
        let mut e = engine_with(WatchPrefs {
            volume: 55,
            muted: true,
            quality: Some("hd720".into()),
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
        assert_eq!(e.snapshot().shared.unwrap().state, Playback::Paused);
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
        assert!(matches!(players(&out)[..], [PlayerCommand::ShowError(150)]));
        assert_eq!(e.snapshot().error.unwrap().code, 150);
        let out = e.on_report(
            PlayerReport::Message(PlayerMessage::State(player_state::PLAYING)),
            now + 100,
        );
        assert!(players(&out).contains(&&PlayerCommand::ClearError));
        assert!(e.snapshot().error.is_none());
        // a new video forgets the error as well
        e.on_report(PlayerReport::Message(PlayerMessage::Error(100)), now + 200);
        e.start(&video(), now + 300, |_| 2);
        assert!(e.snapshot().error.is_none());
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
        let quality = e.snapshot().quality;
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
        let toast = e.snapshot().toast.unwrap();
        assert_eq!(toast.notice, Notice::Skipped(SponsorCategory::Sponsor));
        // the toast goes away
        e.tick(now + TOAST_MS);
        assert!(e.snapshot().toast.is_none());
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

    fn bob_did(change: Change) -> Option<Notice> {
        Some(Notice::Did {
            user_id: "@bob:x".into(),
            change,
        })
    }

    fn told(e: &Engine) -> Option<Notice> {
        e.snapshot().toast.map(|toast| toast.notice)
    }

    /// What Bob sends, with `author` as the one who is said to have made the change.
    fn by(mut incoming: Incoming, author: &CallDevice) -> Incoming {
        if let WatchMessage::State(message) = &mut incoming.message {
            message.author = Some(author.clone());
        }
        incoming
    }

    #[test]
    fn what_somebody_else_does_to_the_video_is_told() {
        let mut e = engine();
        e.on_incoming(state_message(1, Playback::Playing, 0.0, T0), T0);
        assert_eq!(told(&e), bob_did(Change::Started));
        e.on_incoming(state_message(2, Playback::Paused, 10.0, T0), T0 + 10_000);
        assert_eq!(told(&e), bob_did(Change::Paused));
        let id = e.snapshot().toast.unwrap().id;
        e.on_incoming(state_message(3, Playback::Paused, 200.0, T0), T0 + 11_000);
        assert_eq!(told(&e), bob_did(Change::Jumped(200)));
        assert_eq!(e.snapshot().toast.unwrap().id, id + 1);
    }

    #[test]
    fn nobody_is_told_what_another_is_only_said_to_have_done() {
        let mut e = engine();
        let carol = device("@carol:x", "C");
        e.on_incoming(by(state_message(1, Playback::Playing, 0.0, T0), &carol), T0);
        assert_eq!(e.snapshot().shared.unwrap().author, carol);
        assert_eq!(told(&e), None);
    }

    #[test]
    fn your_own_other_device_is_not_news() {
        let mut e = engine();
        let phone = device("@me:x", "PHONE");
        let mut incoming = by(state_message(1, Playback::Playing, 0.0, T0), &phone);
        incoming.sender = "@me:x".into();
        e.on_incoming(incoming, T0);
        assert!(e.snapshot().running());
        assert_eq!(told(&e), None);
    }

    #[test]
    fn the_answer_to_a_late_joiner_is_no_news() {
        let mut e = engine();
        e.begin(T0);
        e.on_incoming(
            state_message(5, Playback::Playing, 100.0, T0),
            T0 + ANSWER_MS,
        );
        assert!(e.snapshot().running());
        assert_eq!(told(&e), None);
        // Long after asking, a first state is a video that was just started.
        let mut e = engine();
        e.begin(T0);
        let later = T0 + ANSWER_MS + 1;
        e.on_incoming(state_message(1, Playback::Playing, 0.0, later), later);
        assert_eq!(told(&e), bob_did(Change::Started));
    }

    #[test]
    fn of_a_closed_video_only_a_new_one_is_told() {
        let mut e = engine();
        e.on_incoming(state_message(1, Playback::Playing, 0.0, T0), T0);
        e.close_for_me(T0);
        e.tick(T0 + TOAST_MS);
        e.on_incoming(state_message(2, Playback::Paused, 5.0, T0), T0 + 5000);
        assert_eq!(told(&e), None);
        let mut other = state_message(3, Playback::Playing, 0.0, T0 + 6000);
        if let WatchMessage::State(message) = &mut other.message {
            message.session = "BobSecond1234567".into();
        }
        e.on_incoming(other, T0 + 6000);
        assert_eq!(told(&e), bob_did(Change::Started));
    }

    #[test]
    fn the_change_between_two_states_is_named() {
        let mut e = engine();
        e.start(&video(), T0, |_| 1);
        let playing = e.session.shared().unwrap().clone();
        let now = T0 + 10_000;
        let restated = SharedWatch {
            position: 40.0,
            ts: now,
            ..playing.clone()
        };
        assert_eq!(change_between(&playing, &restated, now), None);
        let paused = SharedWatch {
            state: Playback::Paused,
            ..restated.clone()
        };
        assert_eq!(
            change_between(&restated, &paused, now),
            Some(Change::Paused)
        );
        assert_eq!(
            change_between(&paused, &restated, now),
            Some(Change::Resumed)
        );
        let stopped = SharedWatch {
            state: Playback::Stopped,
            ..restated.clone()
        };
        assert_eq!(
            change_between(&paused, &stopped, now),
            Some(Change::Stopped)
        );
        assert_eq!(change_between(&stopped, &stopped, now), None);
        let faster = SharedWatch {
            rate: 1.5,
            ..restated.clone()
        };
        assert_eq!(
            change_between(&restated, &faster, now),
            Some(Change::Speed(1.5))
        );
        let further = SharedWatch {
            position: 200.9,
            ..restated.clone()
        };
        assert_eq!(
            change_between(&restated, &further, now),
            Some(Change::Jumped(200))
        );
        let another = SharedWatch {
            session: "Another123456789".into(),
            ..restated.clone()
        };
        assert_eq!(
            change_between(&restated, &another, now),
            Some(Change::Started)
        );
        let over = SharedWatch {
            session: "Another123456789".into(),
            ..stopped
        };
        assert_eq!(change_between(&restated, &over, now), None);
    }
}

#[cfg(test)]
mod spec;
