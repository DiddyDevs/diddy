//! Keeps the local player on the shared state and turns what the user does in the player into
//! changes for everybody. Pure logic (no player, no timers): the clock is an argument.

use std::collections::HashSet;

use crate::protocol::{MAX_RATE, MIN_RATE, Playback, SharedPatch, SharedWatch, expected_position};
use crate::sponsorblock::{SkipSegment, segment_to_skip};
use crate::youtube::{PlayerInfo, PlayerMessage, player_state};

/// What the player reports, read at `at` (ms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerSample {
    pub position: f64,
    pub state: i32,
    pub rate: f64,
    pub duration: Option<f64>,
    pub at: u64,
}

/// What the controller wants the player to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Correction {
    Play,
    Pause,
    Seek(f64),
    Rate(f64),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TickResult {
    pub commands: Vec<Correction>,
    /// A change the local user made (to send to everybody).
    pub change: Option<SharedPatch>,
    /// Set when the change is a SponsorBlock skip.
    pub skipped: Option<SkipSegment>,
}

#[derive(Clone, Copy, Debug)]
pub struct ControllerOptions {
    /// Seek when the player is further than this from the shared position (s).
    pub drift_limit: f64,
    /// Ignore player events this long after we commanded the player (ms).
    pub suppress_ms: u64,
    /// Do not repeat a play command more often than this (autoplay may be blocked) (ms).
    pub play_retry_ms: u64,
    /// How long a player may load before it is told again where to be (ms).
    pub load_ms: u64,
}

impl Default for ControllerOptions {
    fn default() -> Self {
        Self {
            drift_limit: 1.5,
            suppress_ms: 1200,
            play_retry_ms: 2500,
            load_ms: 15_000,
        }
    }
}

/// The player fetches the video and shows nothing new meanwhile.
fn is_loading(state: i32) -> bool {
    state == player_state::BUFFERING || state == player_state::UNSTARTED
}

fn is_running(state: i32) -> bool {
    state == player_state::PLAYING || state == player_state::BUFFERING
}

#[derive(Clone, Debug, Default)]
pub struct WatchController {
    shared: Option<SharedWatch>,
    suppress_until: u64,
    last_sample: Option<PlayerSample>,
    last_play_command: Option<u64>,
    /// Since when the player loads the shared position, and the change that position is from.
    loading: Option<(u64, u64)>,
    /// The player matched the shared state at the last quiet tick (only then a jump is the user).
    synced: bool,
    /// Segments skipped in this session.
    skipped: HashSet<String>,
    options: ControllerOptions,
}

impl WatchController {
    pub fn new(options: ControllerOptions) -> Self {
        Self {
            options,
            ..Self::default()
        }
    }

    pub fn set_shared(&mut self, shared: Option<&SharedWatch>) {
        if shared.map(|s| &s.session) != self.shared.as_ref().map(|s| &s.session) {
            self.skipped.clear();
            self.last_sample = None;
            self.synced = false;
            self.loading = None;
        }
        self.shared = shared.cloned();
    }

    pub fn is_suppressed(&self, now: u64) -> bool {
        now < self.suppress_until
    }

    fn commanded(&mut self, now: u64) {
        self.suppress_until = now + self.options.suppress_ms;
        self.last_sample = None;
        self.synced = false;
    }

    /// The shared state while it is running (not stopped).
    fn running(&self) -> Option<&SharedWatch> {
        self.shared.as_ref().filter(|s| s.is_running())
    }

    /// The player changed its state. Returns a change for everybody when the user pressed play
    /// or pause in the player; our own commands (and their echo) are ignored.
    pub fn on_player_state(&self, state: i32, position: f64, now: u64) -> Option<SharedPatch> {
        let shared = self.running()?;
        if self.is_suppressed(now) {
            return None;
        }
        if state == player_state::PLAYING && shared.state == Playback::Paused {
            return Some(SharedPatch::state_at(Playback::Playing, position));
        }
        if state == player_state::PAUSED && shared.state == Playback::Playing {
            return Some(SharedPatch::state_at(Playback::Paused, position));
        }
        None
    }

    /// The user changed the speed in the player.
    pub fn on_player_rate(&self, rate: f64, now: u64) -> Option<SharedPatch> {
        let shared = self.running()?;
        if self.is_suppressed(now)
            || !(MIN_RATE..=MAX_RATE).contains(&rate)
            || (rate - shared.rate).abs() < 0.01
        {
            return None;
        }
        Some(SharedPatch::rate(rate))
    }

    /// Called regularly with what the player reports: notices seeks of the user, skips
    /// SponsorBlock segments and brings the player back to the shared state (play / pause /
    /// seek / speed).
    pub fn tick(&mut self, sample: PlayerSample, now: u64, segments: &[SkipSegment]) -> TickResult {
        let Some(shared) = self.running().cloned() else {
            return TickResult::default();
        };
        let limit = self.options.drift_limit;
        let suppressed = self.is_suppressed(now);
        let last = self.last_sample.replace(sample);
        let loaded = sample.state != player_state::UNSTARTED && sample.state != player_state::CUED;

        // 1. A jump in the player's own timeline that we did not cause: the user seeked (only
        //    once the player was in sync, so jumps while it starts up or loads are no seeks).
        if !suppressed
            && self.synced
            && loaded
            && let Some(last) = last
        {
            let elapsed = sample.at.saturating_sub(last.at) as f64 / 1000.0;
            let moved = sample.position - last.position;
            let allowed = if is_running(last.state) {
                elapsed * last.rate.max(shared.rate)
            } else {
                0.0
            };
            if moved < -limit || moved > allowed + limit {
                return TickResult {
                    change: Some(SharedPatch::position(sample.position)),
                    ..TickResult::default()
                };
            }
        }

        // 2. SponsorBlock: skipping is a seek for everybody.
        if !suppressed
            && shared.state == Playback::Playing
            && sample.state == player_state::PLAYING
            && let Some(segment) = segment_to_skip(segments, sample.position, &mut self.skipped)
        {
            let segment = segment.clone();
            self.skipped.insert(segment.uuid.clone());
            self.commanded(now);
            return TickResult {
                commands: vec![Correction::Seek(segment.end)],
                change: Some(SharedPatch::position(segment.end)),
                skipped: Some(segment),
            };
        }

        // 3. Follow the shared state.
        let mut commands = Vec::new();
        let mut expected = expected_position(&shared, now);
        let duration = sample.duration.filter(|d| *d > 0.0);
        let at_end = duration.is_some_and(|d| expected >= d - limit);
        if let Some(duration) = duration {
            expected = expected.min(duration);
        }
        let ended = sample.state == player_state::ENDED;
        let far = !(ended && at_end) && (sample.position - expected).abs() > limit;
        // The shared position moves on while the player loads. Another seek would only make it
        // load anew, again and again, so it catches up once it plays.
        if !is_loading(sample.state) {
            self.loading = None;
        }
        let loads = self.loading.is_some_and(|(since, seq)| {
            seq == shared.seq && now.saturating_sub(since) < self.options.load_ms
        });
        if far && !loads {
            commands.push(Correction::Seek(expected));
        }
        if !loads && (far || is_loading(sample.state)) {
            self.loading = Some((now, shared.seq));
        }
        if shared.state == Playback::Playing && !is_running(sample.state) && !(ended && at_end) {
            if self
                .last_play_command
                .is_none_or(|at| now.saturating_sub(at) >= self.options.play_retry_ms)
            {
                commands.push(Correction::Play);
                self.last_play_command = Some(now);
            }
        } else if shared.state == Playback::Paused && is_running(sample.state) {
            commands.push(Correction::Pause);
        }
        if loaded && (sample.rate - shared.rate).abs() >= 0.01 {
            commands.push(Correction::Rate(shared.rate));
        }
        if !commands.is_empty() {
            self.commanded(now);
        } else if !suppressed && loaded && !far {
            self.synced = true;
        }
        TickResult {
            commands,
            ..TickResult::default()
        }
    }
}

/// What the player last told us, so its position can be read between reports.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerTracker {
    current_time: f64,
    received_at: u64,
    pub state: i32,
    pub rate: f64,
    pub duration: Option<f64>,
}

impl Default for PlayerTracker {
    fn default() -> Self {
        Self {
            current_time: 0.0,
            received_at: 0,
            state: player_state::UNSTARTED,
            rate: 1.0,
            duration: None,
        }
    }
}

/// What a player message means for the rest of the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageEffect {
    /// A change the user made in the player.
    pub change: Option<SharedPatch>,
    /// The player started playing (a time to ask for the chosen quality again, and to forget
    /// an error).
    pub started_playing: bool,
    /// The quality YouTube reports now and, when given, the levels it offers.
    pub quality: Option<(Option<String>, Vec<String>)>,
    pub error: Option<i32>,
}

impl PlayerTracker {
    /// Where the player is at `now`.
    pub fn position(&self, now: u64) -> f64 {
        let running = self.state == player_state::PLAYING;
        let elapsed = now.saturating_sub(self.received_at) as f64 / 1000.0;
        self.current_time + if running { elapsed * self.rate } else { 0.0 }
    }

    pub fn sample(&self, now: u64) -> PlayerSample {
        PlayerSample {
            position: self.position(now),
            state: self.state,
            rate: self.rate,
            duration: self.duration,
            at: now,
        }
    }

    /// We told the player to seek: assume it is there.
    pub fn seeked(&mut self, to: f64, now: u64) {
        self.current_time = to;
        self.received_at = now;
    }

    fn apply_info(&mut self, info: &PlayerInfo, now: u64) {
        if let Some(time) = info.current_time {
            self.current_time = time;
            self.received_at = now;
        }
        if let Some(state) = info.player_state {
            self.state = state;
        }
        if let Some(rate) = info.playback_rate {
            self.rate = rate;
        }
        if let Some(duration) = info.duration.filter(|d| *d > 0.0) {
            self.duration = Some(duration);
        }
    }

    /// Takes one message of the player in and says what follows from it.
    pub fn on_message(
        &mut self,
        message: &PlayerMessage,
        controller: &WatchController,
        now: u64,
    ) -> MessageEffect {
        let mut effect = MessageEffect::default();
        match message {
            PlayerMessage::Ready => {}
            PlayerMessage::Info(info) => {
                self.apply_info(info, now);
                if info.playback_quality.is_some() || info.available_quality_levels.is_some() {
                    effect.quality = Some((
                        info.playback_quality.clone(),
                        info.available_quality_levels.clone().unwrap_or_default(),
                    ));
                }
            }
            PlayerMessage::State(state) => {
                self.current_time = self.position(now);
                self.received_at = now;
                self.state = *state;
                effect.change = controller.on_player_state(*state, self.current_time, now);
                effect.started_playing = *state == player_state::PLAYING;
            }
            PlayerMessage::Rate(rate) => {
                self.rate = *rate;
                effect.change = controller.on_player_rate(*rate, now);
            }
            PlayerMessage::Quality(quality) => {
                effect.quality = Some((Some(quality.clone()), Vec::new()));
            }
            PlayerMessage::Error(code) => effect.error = Some(*code),
        }
        effect
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sponsorblock::SponsorCategory;

    const T0: u64 = 1_000_000;

    fn shared(state: Playback, position: f64) -> SharedWatch {
        SharedWatch {
            session: "AbCdEfGh12345678".into(),
            video_id: "dQw4w9WgXcQ".into(),
            state,
            position,
            rate: 1.0,
            ts: T0,
            seq: 1,
            author: crate::protocol::CallDevice {
                user_id: "@a:x".into(),
                device_id: "A".into(),
            },
        }
    }

    fn controller(state: Playback, position: f64) -> WatchController {
        let mut c = WatchController::default();
        c.set_shared(Some(&shared(state, position)));
        c
    }

    fn sample(position: f64, state: i32, at: u64) -> PlayerSample {
        PlayerSample {
            position,
            state,
            rate: 1.0,
            duration: Some(600.0),
            at,
        }
    }

    /// Ticks until the controller considers the player in sync.
    fn in_sync(c: &mut WatchController, at: u64) -> u64 {
        let mut now = at;
        for _ in 0..8 {
            let expected = expected_position(&shared(Playback::Playing, 0.0), now);
            let r = c.tick(sample(expected, player_state::PLAYING, now), now, &[]);
            assert!(r.commands.is_empty() && r.change.is_none());
            now += 500;
        }
        now
    }

    #[test]
    fn nothing_happens_without_a_running_session() {
        let mut c = WatchController::default();
        assert_eq!(c.tick(sample(5.0, 1, T0), T0, &[]), TickResult::default());
        c.set_shared(Some(&shared(Playback::Stopped, 0.0)));
        assert_eq!(c.tick(sample(5.0, 1, T0), T0, &[]), TickResult::default());
        assert!(c.on_player_state(2, 1.0, T0).is_none());
        assert!(c.on_player_rate(2.0, T0).is_none());
    }

    #[test]
    fn a_far_player_is_seeked_to_the_shared_position() {
        let mut c = controller(Playback::Playing, 100.0);
        let r = c.tick(
            sample(0.0, player_state::PLAYING, T0 + 2000),
            T0 + 2000,
            &[],
        );
        assert_eq!(r.commands, [Correction::Seek(102.0)]);
        // a small drift is left alone
        let mut c = controller(Playback::Playing, 100.0);
        let r = c.tick(
            sample(101.0, player_state::PLAYING, T0 + 2000),
            T0 + 2000,
            &[],
        );
        assert!(r.commands.is_empty());
    }

    #[test]
    fn a_player_that_loads_is_not_told_to_seek_again_and_again() {
        let mut c = controller(Playback::Playing, 100.0);
        let r = c.tick(sample(0.0, player_state::PLAYING, T0), T0, &[]);
        assert_eq!(r.commands, [Correction::Seek(100.0)]);
        // the connection is slow, and the others play on
        for now in (T0 + 500..T0 + 10_000).step_by(500) {
            let r = c.tick(sample(100.0, player_state::BUFFERING, now), now, &[]);
            assert_eq!(r, TickResult::default());
        }
        // then it catches up
        let now = T0 + 10_000;
        let r = c.tick(sample(100.0, player_state::PLAYING, now), now, &[]);
        assert_eq!(r.commands, [Correction::Seek(110.0)]);
        assert_eq!(r.change, None);
    }

    #[test]
    fn a_player_that_loads_follows_a_seek_of_somebody_else() {
        let mut c = controller(Playback::Playing, 100.0);
        c.tick(sample(100.0, player_state::BUFFERING, T0), T0, &[]);
        let now = T0 + 5000;
        let mut next = shared(Playback::Playing, 300.0);
        (next.seq, next.ts) = (2, now);
        c.set_shared(Some(&next));
        let r = c.tick(sample(100.0, player_state::BUFFERING, now), now, &[]);
        assert_eq!(r.commands, [Correction::Seek(300.0)]);
    }

    #[test]
    fn a_player_that_never_gets_done_loading_is_told_again() {
        let mut c = controller(Playback::Playing, 100.0);
        let mut seeks = 0;
        for now in (T0..T0 + 40_000).step_by(500) {
            let r = c.tick(sample(100.0, player_state::BUFFERING, now), now, &[]);
            seeks += r.commands.len();
        }
        assert_eq!(seeks, 2);
    }

    #[test]
    fn a_position_that_arrives_after_loading_is_no_seek_of_the_user() {
        let mut c = controller(Playback::Playing, 100.0);
        c.tick(sample(5.0, player_state::BUFFERING, T0), T0, &[]);
        // it still reports where it was
        for now in (T0 + 500..T0 + 4000).step_by(500) {
            c.tick(sample(5.0, player_state::BUFFERING, now), now, &[]);
        }
        let now = T0 + 4000;
        let r = c.tick(sample(104.0, player_state::PLAYING, now), now, &[]);
        assert_eq!(r, TickResult::default());
    }

    #[test]
    fn a_stopped_player_is_told_to_play_but_not_every_tick() {
        let mut c = controller(Playback::Playing, 0.0);
        let r = c.tick(sample(0.0, player_state::PAUSED, T0), T0, &[]);
        assert_eq!(r.commands, [Correction::Play]);
        // suppressed right after, and the retry waits
        let r = c.tick(sample(0.0, player_state::PAUSED, T0 + 500), T0 + 500, &[]);
        assert!(r.commands.is_empty());
        let r = c.tick(sample(2.6, player_state::PAUSED, T0 + 2600), T0 + 2600, &[]);
        assert_eq!(r.commands, [Correction::Play]);
    }

    #[test]
    fn a_playing_player_is_paused_when_the_shared_state_is_paused() {
        let mut c = controller(Playback::Paused, 30.0);
        let r = c.tick(sample(30.0, player_state::PLAYING, T0), T0, &[]);
        assert_eq!(r.commands, [Correction::Pause]);
    }

    #[test]
    fn the_speed_follows_the_shared_rate() {
        let mut s = shared(Playback::Playing, 0.0);
        s.rate = 1.5;
        let mut c = WatchController::default();
        c.set_shared(Some(&s));
        let r = c.tick(sample(0.0, player_state::PLAYING, T0), T0, &[]);
        assert_eq!(r.commands, [Correction::Rate(1.5)]);
        // not while the video is not loaded yet
        let mut c = WatchController::default();
        c.set_shared(Some(&s));
        let r = c.tick(sample(0.0, player_state::UNSTARTED, T0), T0, &[]);
        assert!(!r.commands.contains(&Correction::Rate(1.5)));
    }

    #[test]
    fn the_end_of_the_video_is_left_alone() {
        let mut c = controller(Playback::Playing, 595.0);
        let mut s = sample(600.0, player_state::ENDED, T0 + 10_000);
        s.duration = Some(600.0);
        let r = c.tick(s, T0 + 10_000, &[]);
        assert!(r.commands.is_empty());
    }

    #[test]
    fn a_jump_the_user_made_is_shared() {
        let mut c = controller(Playback::Playing, 0.0);
        let now = in_sync(&mut c, T0);
        let r = c.tick(sample(300.0, player_state::PLAYING, now), now, &[]);
        assert_eq!(r.change, Some(SharedPatch::position(300.0)));
        assert!(r.commands.is_empty());
    }

    #[test]
    fn a_jump_before_the_player_was_in_sync_is_no_seek() {
        // the first tick commands a seek, so the player is not in sync when it reports 300 s
        let mut c = controller(Playback::Playing, 0.0);
        let r = c.tick(sample(50.0, player_state::PLAYING, T0), T0, &[]);
        assert_eq!(r.commands, [Correction::Seek(0.0)]);
        let now = T0 + 1300;
        let r = c.tick(sample(300.0, player_state::PLAYING, now), now, &[]);
        assert!(r.change.is_none());
        assert_eq!(r.commands.len(), 1);
    }

    #[test]
    fn our_own_seek_is_not_taken_for_the_users() {
        let mut c = controller(Playback::Playing, 100.0);
        let r = c.tick(sample(0.0, player_state::PLAYING, T0), T0, &[]);
        assert!(matches!(r.commands[0], Correction::Seek(_)));
        let r = c.tick(
            sample(100.5, player_state::PLAYING, T0 + 500),
            T0 + 500,
            &[],
        );
        assert!(r.change.is_none());
    }

    #[test]
    fn pressing_play_or_pause_in_the_player_is_shared() {
        let c = controller(Playback::Paused, 5.0);
        assert_eq!(
            c.on_player_state(player_state::PLAYING, 6.0, T0),
            Some(SharedPatch::state_at(Playback::Playing, 6.0))
        );
        assert!(c.on_player_state(player_state::PAUSED, 6.0, T0).is_none());
        assert!(
            c.on_player_state(player_state::BUFFERING, 6.0, T0)
                .is_none()
        );
        let c = controller(Playback::Playing, 5.0);
        assert_eq!(
            c.on_player_state(player_state::PAUSED, 6.0, T0),
            Some(SharedPatch::state_at(Playback::Paused, 6.0))
        );
    }

    #[test]
    fn the_echo_of_our_commands_is_ignored() {
        let mut c = controller(Playback::Paused, 30.0);
        c.tick(sample(30.0, player_state::PLAYING, T0), T0, &[]);
        assert!(c.is_suppressed(T0 + 1000));
        assert!(
            c.on_player_state(player_state::PAUSED, 30.0, T0 + 1000)
                .is_none()
        );
        assert!(c.on_player_rate(2.0, T0 + 1000).is_none());
        assert!(!c.is_suppressed(T0 + 1200));
    }

    #[test]
    fn a_speed_change_in_the_player_is_shared() {
        let c = controller(Playback::Playing, 0.0);
        assert_eq!(c.on_player_rate(1.5, T0), Some(SharedPatch::rate(1.5)));
        assert!(c.on_player_rate(1.001, T0).is_none());
        assert!(c.on_player_rate(3.0, T0).is_none());
        assert!(c.on_player_rate(0.1, T0).is_none());
    }

    fn segment(start: f64, end: f64) -> SkipSegment {
        SkipSegment {
            start,
            end,
            category: SponsorCategory::Sponsor,
            uuid: "seg".into(),
        }
    }

    #[test]
    fn a_sponsor_segment_is_skipped_for_everybody_once() {
        let segments = [segment(10.0, 20.0)];
        let mut c = controller(Playback::Playing, 10.0);
        let r = c.tick(sample(10.0, player_state::PLAYING, T0), T0, &segments);
        assert_eq!(r.commands, [Correction::Seek(20.0)]);
        assert_eq!(r.change, Some(SharedPatch::position(20.0)));
        assert_eq!(r.skipped.unwrap().uuid, "seg");
        // after the suppression window the segment does not trigger again
        let now = T0 + 1500;
        let r = c.tick(sample(11.5, player_state::PLAYING, now), now, &segments);
        assert!(r.skipped.is_none());
    }

    #[test]
    fn nothing_is_skipped_while_paused() {
        let segments = [segment(10.0, 20.0)];
        let mut c = controller(Playback::Paused, 12.0);
        let r = c.tick(sample(12.0, player_state::PAUSED, T0), T0, &segments);
        assert!(r.skipped.is_none() && r.change.is_none());
    }

    #[test]
    fn a_new_session_forgets_skipped_segments() {
        let segments = [segment(10.0, 20.0)];
        let mut c = controller(Playback::Playing, 10.0);
        c.tick(sample(10.0, player_state::PLAYING, T0), T0, &segments);
        let mut next = shared(Playback::Playing, 10.0);
        next.session = "ZZZZZZZZ00000000".into();
        next.ts = T0 + 5000;
        c.set_shared(Some(&next));
        let r = c.tick(
            sample(10.0, player_state::PLAYING, T0 + 5000),
            T0 + 5000,
            &segments,
        );
        assert!(r.skipped.is_some());
    }

    #[test]
    fn the_tracker_reads_the_position_between_reports() {
        let mut t = PlayerTracker::default();
        let c = controller(Playback::Playing, 0.0);
        let info = |time, state| {
            PlayerMessage::Info(PlayerInfo {
                current_time: time,
                player_state: state,
                ..PlayerInfo::default()
            })
        };
        t.on_message(&info(Some(10.0), Some(player_state::PLAYING)), &c, T0);
        assert_eq!(t.position(T0 + 2000), 12.0);
        t.rate = 2.0;
        assert_eq!(t.position(T0 + 2000), 14.0);
        t.on_message(&info(None, Some(player_state::PAUSED)), &c, T0 + 2000);
        assert_eq!(t.position(T0 + 9000), 10.0);
        t.seeked(50.0, T0 + 9000);
        assert_eq!(t.position(T0 + 9500), 50.0);
        // an unrelated duration of 0 is ignored
        t.on_message(
            &PlayerMessage::Info(PlayerInfo {
                duration: Some(0.0),
                ..PlayerInfo::default()
            }),
            &c,
            T0,
        );
        assert_eq!(t.duration, None);
    }

    #[test]
    fn the_tracker_turns_player_messages_into_effects() {
        let mut t = PlayerTracker::default();
        let c = controller(Playback::Paused, 5.0);
        let effect = t.on_message(&PlayerMessage::State(player_state::PLAYING), &c, T0);
        assert!(effect.started_playing);
        assert_eq!(
            effect.change,
            Some(SharedPatch::state_at(Playback::Playing, 0.0))
        );
        let effect = t.on_message(&PlayerMessage::Error(150), &c, T0);
        assert_eq!(effect.error, Some(150));
        let effect = t.on_message(&PlayerMessage::Quality("hd720".into()), &c, T0);
        assert_eq!(effect.quality, Some((Some("hd720".into()), Vec::new())));
        let effect = t.on_message(
            &PlayerMessage::Info(PlayerInfo {
                available_quality_levels: Some(vec!["hd720".into()]),
                ..PlayerInfo::default()
            }),
            &c,
            T0,
        );
        assert_eq!(effect.quality, Some((None, vec!["hd720".into()])));
        let effect = t.on_message(&PlayerMessage::Rate(1.5), &c, T0);
        assert_eq!(t.rate, 1.5);
        assert_eq!(effect.change, Some(SharedPatch::rate(1.5)));
    }
}
