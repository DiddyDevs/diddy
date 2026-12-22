//! The SponsorBlock segments belong to the video on screen, in every order in which videos start,
//! the setting changes and the answers of the server come.

use diddy_spec::{Model, Rule, check};

use super::super::*;
use super::T0;
use crate::sponsorblock::SponsorCategory;

/// One person alone in a call.
struct Skipping {
    /// How often a video starts or stops or the setting changes.
    clicks: u8,
}

#[derive(Clone, Debug)]
struct State {
    engine: Engine,
    clicks: u8,
    /// Questions under way: the generation and the video.
    asked: Vec<(u64, String)>,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Start,
    Stop,
    CloseForMe,
    SponsorBlock(bool),
    /// The server answers a question, by its place among those under way.
    Answer(usize),
}

fn segment_of(video_id: &str) -> SkipSegment {
    SkipSegment {
        start: 10.0,
        end: 20.0,
        category: SponsorCategory::Sponsor,
        uuid: video_id.into(),
    }
}

impl Model for Skipping {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let prefs = WatchPrefs {
            sponsorblock: true,
            ..WatchPrefs::default()
        };
        let (room, user, device) = ("!room:x".into(), "@me:x".into(), "ME".into());
        State {
            engine: Engine::new(room, user, device, Vec::new(), prefs),
            clicks: 0,
            asked: Vec::new(),
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.asked.len()).map(Action::Answer).collect();
        if s.clicks < self.clicks {
            let on = s.engine.prefs.sponsorblock;
            actions.extend([Action::Start, Action::SponsorBlock(!on)]);
            if s.engine.session.visible().is_some() {
                actions.extend([Action::Stop, Action::CloseForMe]);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        s.clicks += u8::from(!self.must_happen(action));
        let now = T0 + u64::from(s.clicks);
        let out = match *action {
            Action::Start => {
                let video = VideoRef {
                    // Another video each time.
                    video_id: format!("dQw4w9WgXc{}", s.clicks),
                    start: 0,
                };
                let session = usize::from(s.clicks);
                s.engine.start(&video, now, |_| session)
            }
            Action::Stop => s.engine.stop_for_everyone(now),
            Action::CloseForMe => s.engine.close_for_me(now),
            Action::SponsorBlock(sponsorblock) => {
                let prefs = WatchPrefs {
                    sponsorblock,
                    ..s.engine.prefs.clone()
                };
                s.engine.set_prefs(prefs, now)
            }
            Action::Answer(index) => {
                let (generation, video_id) = s.asked.remove(index);
                s.engine
                    .on_segments(generation, vec![segment_of(&video_id)]);
                Vec::new()
            }
        };
        for effect in out {
            if let Effect::FetchSegments {
                generation,
                video_id,
                ..
            } = effect
            {
                s.asked.push((generation, video_id));
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        // `video` is the one on screen or `∅`, `skipping` whether SponsorBlock is on.
        vec![
            Rule::always(
                "only segments of the video on screen are skipped",
                "□ ∀ g ∈ segments: video(g) = video ∧ skipping",
                |_, s: &State| {
                    let video = s.engine.session.visible().map(|shared| &shared.video_id);
                    let mut segments = s.engine.segments.iter();
                    segments.all(|g| Some(&g.uuid) == video && s.engine.prefs.sponsorblock)
                },
            ),
            Rule::settled(
                "the segments of the video on screen are there",
                "◇□ (video ≠ ∅ ∧ skipping ⇒ segments = answer(video))",
                |_, s: &State| {
                    let Some(shared) = s.engine.session.visible() else {
                        return true;
                    };
                    !s.engine.prefs.sponsorblock
                        || s.engine.segments == [segment_of(&shared.video_id)]
                },
            ),
        ]
    }
}

#[test]
fn answers_come_in_any_order() {
    check(&Skipping { clicks: 5 });
}
