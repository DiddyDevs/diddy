//! Stepping through a viewer's pictures, in every order with pictures that
//! arrive, load from history and are deleted meanwhile.

use std::collections::BTreeSet;

use diddy_core::MediaSourceRef;
use diddy_spec::{Model, Rule, check};

use super::*;

struct Looking;

pub(super) fn entry(name: &str, at: u64, kind: MediaKind, spoiler: bool) -> ViewerEntry {
    ViewerEntry {
        media: MediaContent {
            kind,
            filename: name.into(),
            caption: None,
            mimetype: None,
            size: None,
            width: None,
            height: None,
            blurhash: None,
            duration_ms: None,
            source: MediaSourceRef::Plain(format!("mxc://x/{name}")),
            preview: None,
            animated: false,
            upload: None,
            spoiler: spoiler.then(Default::default),
            voice: None,
        },
        credit: Credit {
            sender: name.into(),
            timestamp_ms: at,
        },
        event_id: Some(name.into()),
        item_id: name.into(),
        key: name.into(),
        reply_to: None,
    }
}

fn picture(at: u64) -> ViewerEntry {
    let mut entry = entry(&at.to_string(), at, MediaKind::Image, false);
    if at == 3 {
        entry.event_id = None;
    }
    entry
}

#[derive(Clone, Debug)]
struct State {
    /// The times of the pictures the timeline shows.
    timeline: BTreeSet<u64>,
    gallery: Gallery,
    /// The picture on screen.
    shown: u64,
    arrived: bool,
    older: bool,
    deleted: u8,
    steps: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Arrive,
    LoadOlder,
    Delete(u64),
    Step { forward: bool },
}

impl State {
    fn entries(&self) -> Vec<ViewerEntry> {
        self.timeline
            .iter()
            .copied()
            .map(|at| {
                let mut entry = picture(at);
                if self.older {
                    entry.credit.sender = "Renamed".into();
                }
                if self.arrived && at == 3 {
                    entry.event_id = Some("confirmed".into());
                    entry.key = "confirmed".into();
                }
                entry
            })
            .collect()
    }

    /// The nearest picture of the timeline on that side of the shown one.
    fn neighbour(&self, forward: bool) -> Option<u64> {
        if forward {
            self.timeline.range(self.shown + 1..).next().copied()
        } else {
            self.timeline.range(..self.shown).next_back().copied()
        }
    }
}

impl Model for Looking {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let timeline = BTreeSet::from([2, 3, 4]);
        let entries = timeline.iter().copied().map(picture).collect();
        State {
            gallery: Gallery::open(entries, &picture(3).media),
            timeline,
            shown: 3,
            arrived: false,
            older: false,
            deleted: 0,
            steps: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !s.arrived {
            actions.push(Action::Arrive);
        }
        if !s.older {
            actions.push(Action::LoadOlder);
        }
        if s.deleted < 3 {
            actions.extend(s.timeline.iter().copied().map(Action::Delete));
        }
        if s.steps < 4 {
            actions.extend([true, false].map(|forward| Action::Step { forward }));
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Arrive => {
                s.arrived = true;
                s.timeline.insert(5);
            }
            Action::LoadOlder => {
                s.older = true;
                s.timeline.insert(1);
            }
            Action::Delete(at) => {
                s.deleted += 1;
                s.timeline.remove(&at);
            }
            Action::Step { forward } => {
                s.steps += 1;
                if let Some(entry) = s.gallery.step(forward) {
                    s.shown = entry.credit.timestamp_ms;
                }
                return;
            }
        }
        s.gallery.loaded(s.entries());
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "an arrow leads to the nearest picture the timeline shows",
                "□ (Step ⇒ shown′ = neighbour(shown), or shown without one)",
                |_, before: &State, action, after: &State| match *action {
                    Action::Step { forward } => {
                        after.shown == before.neighbour(forward).unwrap_or(before.shown)
                    }
                    _ => true,
                },
            ),
            Rule::step(
                "the picture on screen stays until one steps",
                "□ (¬Step ⇒ shown′ = shown)",
                |_, before: &State, action, after: &State| {
                    matches!(action, Action::Step { .. }) || after.shown == before.shown
                },
            ),
            Rule::always(
                "there is an arrow exactly where there is a picture",
                "□ (arrow ⇔ ∃ neighbour)",
                |_, s: &State| {
                    [true, false]
                        .iter()
                        .all(|&side| s.gallery.can_step(side) == s.neighbour(side).is_some())
                },
            ),
            Rule::always(
                "refresh keeps exactly one copy of the shown message",
                "□ (current.item = shown ∧ (gone ⇔ shown ∉ timeline) ∧ count = |timeline ∪ {shown}|)",
                |_, s: &State| {
                    let gone = !s.timeline.contains(&s.shown);
                    let shown = s.shown.to_string();
                    let key = if s.arrived && s.shown == 3 {
                        "confirmed"
                    } else {
                        shown.as_str()
                    };
                    s.gallery.gone == gone
                        && s.gallery.pictures.len() == s.timeline.len() + usize::from(gone)
                        && s.gallery.beside(0).is_some_and(|entry| {
                            entry.item_id == shown && (gone || entry.key == key)
                        })
                },
            ),
            Rule::possible(
                "a new picture is reached after the shown one was deleted",
                "∃◇ (shown = 5 ∧ 3 ∉ timeline)",
                |_, s: &State| s.shown == 5 && !s.timeline.contains(&3),
            ),
        ]
    }
}

#[test]
fn the_arrows_follow_the_timeline() {
    check(&Looking);
}
