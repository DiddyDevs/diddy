//! A release through the hourly check, "Check now", the card, the settings and
//! the download, in every order.

use diddy_spec::{Model, Rule, check};

use super::*;

const VERSIONS: [&str; 2] = ["1.1.0", "1.2.0-nightly1"];

struct Release;

#[derive(Clone, Debug)]
struct State {
    updates: Updates<u8>,
    nightly: bool,
    /// The version the user chose to skip.
    skipped: String,
    /// Downloads under way.
    downloads: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// A check found this version: the hourly one, or "Check now".
    Found(usize, bool),
    /// "Check now" found nothing newer.
    UpToDate,
    /// The ✕ of the card, or "Skip this version".
    Close(bool),
    /// "Update" or "Retry", on the card or in the settings.
    Install,
    /// The download ends: 0 restart, 1 disk image, 2 failed.
    End(u8),
    /// The other channel is chosen.
    Channel,
}

impl State {
    fn channel(&self) -> UpdateChannel {
        UpdateChannel::from_include_nightly(self.nightly)
    }

    fn notice(&self) -> Option<&Notice<u8>> {
        self.updates.0.as_ref()
    }

    fn downloading(&self) -> bool {
        self.notice().is_some_and(|n| n.phase == Phase::Downloading)
    }

    fn ready(&self) -> bool {
        self.notice()
            .is_some_and(|n| matches!(n.phase, Phase::RestartReady(_)))
    }
}

impl Model for Release {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            updates: Updates::default(),
            nightly: false,
            skipped: String::new(),
            downloads: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::UpToDate, Action::Channel, Action::Install];
        for version in 0..VERSIONS.len() {
            actions.push(Action::Found(version, false));
            actions.push(Action::Found(version, true));
        }
        if s.updates.card(s.channel()).is_some() {
            actions.extend([Action::Close(false), Action::Close(true)]);
        }
        if s.downloads > 0 {
            actions.extend((0..3).map(Action::End));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::End(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Found(version, requested) => {
                let version = VERSIONS[version];
                let channel = s.channel();
                if channel.offers(version) {
                    let skipped = s.skipped.clone();
                    s.updates
                        .announce(version.into(), "url".into(), Some(0), &skipped, requested);
                }
            }
            Action::UpToDate => s.updates.up_to_date(),
            Action::Close(skip) => {
                if let Some(version) = s.updates.close(skip) {
                    s.skipped = version;
                }
            }
            Action::Install => {
                if s.updates.start_install().is_some() {
                    s.downloads = (s.downloads + 1).min(2);
                }
            }
            Action::End(how) => {
                s.downloads -= 1;
                s.updates.installed(match how {
                    0 => Installed::Restart("new".into()),
                    1 => Installed::DiskImage,
                    _ => Installed::Failed,
                });
            }
            Action::Channel => s.nightly = !s.nightly,
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only one download runs, and the card knows of it",
                "□ (downloads ≤ 1 ∧ (downloads = 1 ⇔ downloading))",
                |_, s: &State| s.downloads <= 1 && (s.downloads == 1) == s.downloading(),
            ),
            Rule::always(
                "a download stays in sight",
                "□ (downloading ∨ ready ⇒ offered)",
                |_, s: &State| {
                    !(s.downloading() || s.ready()) || s.updates.offered(s.channel()).is_some()
                },
            ),
            Rule::step(
                "closing the card does not forget the download",
                "□ (close ⇒ version′ = version ∧ phase′ = phase)",
                |_, before: &State, action, after: &State| {
                    !matches!(action, Action::Close(_))
                        || before.notice().map(|n| (&n.version, &n.phase))
                            == after.notice().map(|n| (&n.version, &n.phase))
                },
            ),
            Rule::step(
                "what \"Check now\" finds is shown, unless an installation is in the way",
                "□ (check(v) ∧ offers(v) ∧ ¬downloading ∧ ¬(ready ∧ card) ⇒ card′ = v)",
                |_, before: &State, action, after: &State| {
                    let Action::Found(version, true) = *action else {
                        return true;
                    };
                    let version = VERSIONS[version];
                    let busy = before.downloading()
                        || (before.ready() && before.updates.card(before.channel()).is_some());
                    !before.channel().offers(version)
                        || busy
                        || after
                            .updates
                            .card(after.channel())
                            .is_some_and(|n| n.version == version)
                },
            ),
            Rule::step(
                "a closed card only comes back when the user asks",
                "□ (closed ∧ version′ = version ∧ ¬closed′ ⇒ check ∨ install)",
                |_, before: &State, action, after: &State| {
                    let (Some(old), Some(new)) = (before.notice(), after.notice()) else {
                        return true;
                    };
                    !old.closed
                        || new.closed
                        || old.version != new.version
                        || matches!(action, Action::Found(_, true) | Action::Install)
                },
            ),
            Rule::step(
                "the hourly check leaves a skipped version alone",
                "□ (hourly(v) ∧ skipped = v ⇒ updates′ = updates)",
                |_, before: &State, action, after: &State| {
                    let Action::Found(version, false) = *action else {
                        return true;
                    };
                    before.skipped != VERSIONS[version]
                        || format!("{:?}", before.updates) == format!("{:?}", after.updates)
                },
            ),
            Rule::settled("a download ends", "◇□ ¬downloading", |_, s: &State| {
                !s.downloading()
            }),
            Rule::possible(
                "the card is closed with a restart waiting",
                "∃◇ (ready ∧ ¬card)",
                |_, s: &State| s.ready() && s.updates.card(s.channel()).is_none(),
            ),
        ]
    }
}

#[test]
fn a_release_is_offered_until_it_is_installed() {
    check(&Release);
}

struct Manual;

#[derive(Clone, Debug, Default)]
struct Checks {
    source: UpdateSource,
    switches: usize,
    pending: Vec<(usize, u64)>,
    accepted: bool,
}

#[derive(Clone, Debug)]
enum CheckAction {
    Start,
    Switch,
    Finish(usize),
}

impl Model for Manual {
    type State = Checks;
    type Action = CheckAction;

    fn start(&self) -> Checks {
        Checks::default()
    }

    fn actions(&self, s: &Checks) -> Vec<CheckAction> {
        let mut actions: Vec<_> = (0..s.pending.len()).map(CheckAction::Finish).collect();
        if s.switches < 2 {
            actions.push(CheckAction::Switch);
        }
        if !s.pending.iter().any(|(start, _)| *start == s.switches) {
            actions.push(CheckAction::Start);
        }
        actions
    }

    fn must_happen(&self, action: &CheckAction) -> bool {
        matches!(action, CheckAction::Finish(_))
    }

    fn apply(&self, s: &mut Checks, action: &CheckAction) {
        match *action {
            CheckAction::Start => s.pending.push((s.switches, s.source.generation)),
            CheckAction::Switch => {
                s.switches += 1;
                s.source
                    .select("", UpdateChannel::from_include_nightly(s.switches == 1));
            }
            CheckAction::Finish(index) => {
                let (_, generation) = s.pending.remove(index);
                s.accepted = s.source.accept(generation, ()).is_some();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::step(
            "only checks started since the last switch take effect",
            "□ (finish(i) ⇒ (accepted′ ⇔ start[i] = switches))",
            |_, before: &Checks, action, after: &Checks| {
                let CheckAction::Finish(index) = *action else {
                    return true;
                };
                after.accepted == (before.pending[index].0 == before.switches)
            },
        )]
    }
}

#[test]
fn manual_checks_can_finish_in_any_order() {
    check(&Manual);
}
