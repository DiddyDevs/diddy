//! Checks rules in every order in which events can happen.
//!
//! An example test runs one order of events. Most of what goes wrong between devices, timers and
//! messages needs an order nobody thought of, so a spec does not list orders: it says what can
//! happen and what must hold, and [`check`] goes through all of them.
//!
//! # The mathematics
//!
//! A [`Model`] is a transition system `(S, s₀, →)`: the states `S`, the start `s₀` and the steps
//! `s —a→ s′` that the actions `a` make. The steps call the real code, there is no second
//! description of it that could differ. `Reach` is the set of all states reachable from `s₀`. A
//! [`Rule`] is a formula over it, of one of these kinds:
//!
//! | | written | means |
//! |---|---|---|
//! | [`Rule::always`] | `□ P` | `∀ s ∈ Reach: P(s)` |
//! | [`Rule::step`] | `□ (a ⇒ P)` | `∀ s ∈ Reach, s —a→ s′: P(s, a, s′)`; `x′` is `x` after the step |
//! | [`Rule::settled`] | `◇□ P` | once everything that must still happen has happened, `P` holds |
//! | [`Rule::possible`] | `∃◇ P` | `∃ s ∈ Reach: P(s)`; shows that the spec gets there at all |
//!
//! `◇□` needs to know what must happen: a message in transit arrives and a timer fires at some
//! point ([`Model::must_happen`]), but nobody has to press a button. A state is settled when no
//! such action is left. A circle of such actions never settles, which breaks every `◇□` rule.
//!
//! # What a passed check means
//!
//! The search is exhaustive: no sampling, no seed. It is a proof for the model as it stands, so
//! for that many devices and that many clicks, and for the code the steps call; the GPUI and SDK
//! glue around it is only as right as the model describes it. A search that reaches
//! [`Model::MAX_STATES`] fails instead of passing half done.
//!
//! # Planted bugs
//!
//! A spec that passes may also be too weak. `cargo xtask plant-bugs` puts the bugs of the
//! `bugs.toml` next to each spec into a copy of the sources, one at a time, and fails unless the
//! rule named there notices.

use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Debug, Write as _};
use std::hash::{DefaultHasher, Hasher as _};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// What can happen, in terms of the code under test.
pub trait Model: Sized {
    /// Two states are the same if their `Debug` output is.
    type State: Clone + Debug;
    type Action: Clone + Debug;

    /// The search fails when there are more states than this.
    const MAX_STATES: usize = 300_000;

    /// `s₀`
    fn start(&self) -> Self::State;

    /// Every action that can happen in `state`.
    fn actions(&self, state: &Self::State) -> Vec<Self::Action>;

    /// Whether the action happens at some point by itself (a delivery, a timer), as opposed to
    /// what a person may or may not do.
    fn must_happen(&self, action: &Self::Action) -> bool;

    /// `s —a→ s′`. The same state and action always give the same.
    fn apply(&self, state: &mut Self::State, action: &Self::Action);

    fn rules(&self) -> Vec<Rule<Self>>;

    /// `action` in `state`, for the way to a broken rule.
    fn describe(&self, _state: &Self::State, action: &Self::Action) -> String {
        format!("{action:?}")
    }

    /// `state`, for the end of that way.
    fn show(&self, state: &Self::State) -> String {
        format!("{state:?}")
    }
}

type OnState<M> = fn(&M, &<M as Model>::State) -> bool;
type OnStep<M> = fn(&M, &<M as Model>::State, &<M as Model>::Action, &<M as Model>::State) -> bool;

enum Kind<M: Model> {
    Always(OnState<M>),
    Step(OnStep<M>),
    Settled(OnState<M>),
    Possible(OnState<M>),
}

/// A formula with a name, and the same as code.
pub struct Rule<M: Model> {
    name: &'static str,
    formula: &'static str,
    kind: Kind<M>,
    known_gap: Option<&'static str>,
}

impl<M: Model> Rule<M> {
    fn new(name: &'static str, formula: &'static str, kind: Kind<M>) -> Self {
        Self {
            name,
            formula,
            kind,
            known_gap: None,
        }
    }

    /// `□ P`: `holds` in every reachable state.
    pub fn always(name: &'static str, formula: &'static str, holds: OnState<M>) -> Self {
        Self::new(name, formula, Kind::Always(holds))
    }

    /// `□ (a ⇒ P)`: every step keeps to it. `holds` gets the state before, the action and the
    /// state after.
    pub fn step(name: &'static str, formula: &'static str, holds: OnStep<M>) -> Self {
        Self::new(name, formula, Kind::Step(holds))
    }

    /// `◇□ P`: `holds` in every state in which nothing is under way any more.
    pub fn settled(name: &'static str, formula: &'static str, holds: OnState<M>) -> Self {
        Self::new(name, formula, Kind::Settled(holds))
    }

    /// `∃◇ P`: some order gets there.
    pub fn possible(name: &'static str, formula: &'static str, holds: OnState<M>) -> Self {
        Self::new(name, formula, Kind::Possible(holds))
    }

    /// The code breaks this rule today; `why` says how, or names the issue. The check then passes only while the rule
    /// is broken, so the fix has to delete this.
    pub fn known_gap(mut self, why: &'static str) -> Self {
        self.known_gap = Some(why);
        self
    }
}

/// A broken rule and the shortest way there.
#[derive(Clone, Debug)]
pub struct Violation {
    pub rule: &'static str,
    formula: &'static str,
    why: String,
    /// The actions from the start.
    pub trace: Vec<String>,
    /// The state at the end of them.
    state: String,
    known_gap: Option<&'static str>,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "✗ {}\n    {}\n    {}", self.rule, self.formula, self.why)?;
        for (index, action) in self.trace.iter().enumerate() {
            writeln!(f, "    {:>3}. {action}", index + 1)?;
        }
        write!(f, "    ends in {}", self.state)
    }
}

/// What [`explore`] found.
#[derive(Debug)]
pub struct Report {
    pub states: usize,
    pub steps: usize,
    /// States in which nothing is under way any more.
    pub settled: usize,
    /// The most actions one after the other on a shortest way to a state.
    pub depth: usize,
    pub violations: Vec<Violation>,
    /// Rules marked as a known gap that hold.
    closed_gaps: Vec<(&'static str, &'static str)>,
    /// The search was cut off at [`Model::MAX_STATES`].
    cut_off: bool,
}

impl Report {
    /// What has to be put right, or `None` when the check passes.
    pub fn failure(&self) -> Option<String> {
        let mut text = String::new();
        for violation in self.violations.iter().filter(|v| v.known_gap.is_none()) {
            let _ = writeln!(text, "{violation}\n");
        }
        for (rule, issue) in &self.closed_gaps {
            let _ = writeln!(
                text,
                "✗ {rule}\n    holds now: delete its known_gap({issue:?})\n"
            );
        }
        if self.cut_off {
            let _ = writeln!(
                text,
                "✗ not every order was checked: stopped at {} states. Make the model smaller or \
                 raise MAX_STATES.",
                self.states
            );
        }
        (!text.is_empty()).then_some(text)
    }
}

/// How a state was reached first.
struct Node<A> {
    from: Option<(usize, A)>,
    depth: usize,
}

/// The states found so far, each with its number.
///
/// Nothing in it depends on the model, on purpose: the specs spend most of their time here, and a
/// generic would be compiled without optimisation in every crate that has a spec, while this is
/// compiled once, optimised (see `profile.ci` in the workspace's manifest).
#[derive(Default)]
struct Seen {
    numbers: HashMap<[u64; 2], usize>,
    /// Only there to be used again.
    text: String,
}

impl Seen {
    /// The number of `state`, if it is known.
    ///
    /// 128 bits of a state's `Debug` output stand for the state: with a million states two of
    /// them share one with a probability below 10⁻²⁶.
    fn look_up(&mut self, state: &dyn Debug) -> ([u64; 2], Option<usize>) {
        self.text.clear();
        let _ = write!(self.text, "{state:?}");
        let print = [0, 1].map(|salt| {
            let mut hasher = DefaultHasher::new();
            hasher.write_u8(salt);
            hasher.write(self.text.as_bytes());
            hasher.finish()
        });
        (print, self.numbers.get(&print).copied())
    }

    fn insert(&mut self, print: [u64; 2], number: usize) {
        self.numbers.insert(print, number);
    }
}

/// Goes through every order and fails with the shortest one that breaks a rule.
///
/// # Panics
///
/// When a rule does not hold, a known gap is closed, or there are too many states.
pub fn check<M: Model>(model: &M) {
    let report = explore(model);
    println!(
        "{} states, {} steps, {} settled, at most {} actions deep",
        report.states, report.steps, report.settled, report.depth
    );
    for rule in model.rules() {
        let gap = rule.known_gap.map(|issue| format!(" (known gap: {issue})"));
        println!(
            "  {}: {}{}",
            rule.name,
            rule.formula,
            gap.unwrap_or_default()
        );
    }
    if let Some(failure) = report.failure() {
        panic!("{failure}");
    }
}

/// Goes through every order, breadth first, so the first way to a state is a shortest one.
pub fn explore<M: Model>(model: &M) -> Report {
    let rules = model.rules();
    let mut found: Vec<Option<Violation>> = rules.iter().map(|_| None).collect();
    let mut possible: Vec<bool> = rules.iter().map(|_| false).collect();
    let mut panicked = None;
    let planted = std::env::var_os("DIDDY_PLANTED_BUG").is_some_and(|bug| !bug.is_empty());

    let start = model.start();
    let mut seen = Seen::default();
    let (print, _) = seen.look_up(&start);
    seen.insert(print, 0);
    let mut nodes = vec![Node {
        from: None,
        depth: 0,
    }];
    let mut queue = VecDeque::from([start]);
    // The steps that happen by themselves: a circle of them never settles.
    let mut unforced: Vec<Vec<usize>> = Vec::new();
    let (mut steps, mut settled, mut cut_off) = (0, 0, false);

    let mut current = 0;
    while let Some(state) = queue.pop_front() {
        let actions = model.actions(&state);
        let is_settled = !actions.iter().any(|action| model.must_happen(action));
        settled += usize::from(is_settled);
        for (index, rule) in rules.iter().enumerate() {
            let (holds, why) = match rule.kind {
                Kind::Always(holds) => (holds(model, &state), "does not hold after"),
                Kind::Settled(holds) if is_settled => (
                    holds(model, &state),
                    "nothing is under way any more, and it does not hold after",
                ),
                Kind::Possible(holds) => {
                    possible[index] |= holds(model, &state);
                    continue;
                }
                Kind::Settled(_) | Kind::Step(_) => continue,
            };
            if !holds && found[index].is_none() {
                let violation = violation(model, rule, why, &nodes, current, None);
                found[index] = Some(announced(violation, planted));
            }
        }

        let mut next_unforced = Vec::new();
        for action in actions {
            steps += 1;
            let mut after = state.clone();
            let ran = catch_unwind(AssertUnwindSafe(|| model.apply(&mut after, &action)));
            if ran.is_err() {
                panicked.get_or_insert_with(|| Violation {
                    rule: "no step panics",
                    formula: "□ ¬panic",
                    why: "the last of these panics (its message is above):".into(),
                    trace: replay(model, &nodes, current, Some(&action)).0,
                    state: model.show(&state),
                    known_gap: None,
                });
                continue;
            }
            for (index, rule) in rules.iter().enumerate() {
                if let Kind::Step(holds) = rule.kind
                    && found[index].is_none()
                    && !holds(model, &state, &action, &after)
                {
                    let why = "the last of these breaks it:";
                    let violation = violation(model, rule, why, &nodes, current, Some(&action));
                    found[index] = Some(announced(violation, planted));
                }
            }
            let (print, known) = seen.look_up(&after);
            let target = if let Some(known) = known {
                known
            } else if nodes.len() >= M::MAX_STATES {
                cut_off = true;
                continue;
            } else {
                let id = nodes.len();
                seen.insert(print, id);
                let depth = nodes[current].depth + 1;
                queue.push_back(after);
                nodes.push(Node {
                    from: Some((current, action.clone())),
                    depth,
                });
                id
            };
            if model.must_happen(&action) {
                next_unforced.push(target);
            }
        }
        unforced.push(next_unforced);
        current += 1;
    }

    if let Some(node) = on_a_circle(&unforced) {
        for (index, rule) in rules.iter().enumerate() {
            if matches!(rule.kind, Kind::Settled(_)) && found[index].is_none() {
                let why = "never settles, what happens by itself goes round in a circle after";
                found[index] = Some(violation(model, rule, why, &nodes, node, None));
            }
        }
    }
    for (index, rule) in rules.iter().enumerate() {
        if matches!(rule.kind, Kind::Possible(_)) && !possible[index] {
            found[index] = Some(violation(
                model,
                rule,
                "no order gets there",
                &nodes,
                0,
                None,
            ));
        }
    }

    let closed_gaps = rules
        .iter()
        .zip(&found)
        .filter(|(_, violation)| violation.is_none())
        .filter_map(|(rule, _)| Some((rule.name, rule.known_gap?)))
        .collect();
    Report {
        states: nodes.len(),
        steps,
        settled,
        depth: nodes.iter().map(|node| node.depth).max().unwrap_or(0),
        violations: found.into_iter().flatten().chain(panicked).collect(),
        closed_gaps,
        cut_off,
    }
}

/// With a bug planted, says at once that a rule is broken: `cargo xtask plant-bugs` waits for that,
/// and the rest of the search may take a minute, as a bug can make many more states possible.
fn announced(violation: Violation, planted: bool) -> Violation {
    if planted && violation.known_gap.is_none() {
        eprintln!("{violation}");
    }
    violation
}

fn violation<M: Model>(
    model: &M,
    rule: &Rule<M>,
    why: &str,
    nodes: &[Node<M::Action>],
    node: usize,
    last: Option<&M::Action>,
) -> Violation {
    let (trace, mut state) = replay(model, nodes, node, last);
    if let Some(action) = last {
        model.apply(&mut state, action);
    }
    Violation {
        rule: rule.name,
        formula: rule.formula,
        why: why.into(),
        trace,
        state: model.show(&state),
        known_gap: rule.known_gap,
    }
}

/// Goes from the start to `node` once more: the actions on the way, then `last`, and the state
/// before `last`.
fn replay<M: Model>(
    model: &M,
    nodes: &[Node<M::Action>],
    mut node: usize,
    last: Option<&M::Action>,
) -> (Vec<String>, M::State) {
    let mut actions = Vec::new();
    while let Some((from, action)) = &nodes[node].from {
        actions.push(action);
        node = *from;
    }
    let mut state = model.start();
    let mut trace = Vec::new();
    for action in actions.into_iter().rev() {
        trace.push(model.describe(&state, action));
        model.apply(&mut state, action);
    }
    trace.extend(last.map(|action| model.describe(&state, action)));
    (trace, state)
}

/// The first state from which `edges` never come to an end: takes away what comes to an end until
/// nothing changes (Kahn's algorithm on the reversed graph).
fn on_a_circle(edges: &[Vec<usize>]) -> Option<usize> {
    let mut left: Vec<usize> = edges.iter().map(Vec::len).collect();
    let mut back: Vec<Vec<usize>> = vec![Vec::new(); edges.len()];
    for (from, targets) in edges.iter().enumerate() {
        for &to in targets {
            back[to].push(from);
        }
    }
    let mut ends: Vec<usize> = (0..edges.len()).filter(|&node| left[node] == 0).collect();
    while let Some(node) = ends.pop() {
        for &from in &back[node] {
            left[from] -= 1;
            if left[from] == 0 {
                ends.push(from);
            }
        }
    }
    left.iter().position(|&left| left > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two writers add one to a number, each by reading it and then writing it back: the
    /// textbook lost update.
    struct Counter {
        /// Reading and writing is one step.
        atomic: bool,
        rules: fn() -> Vec<Rule<Counter>>,
    }

    #[derive(Clone, Debug, Default)]
    struct Count {
        value: u8,
        read: [Option<u8>; 2],
        done: [bool; 2],
    }

    #[derive(Clone, Debug)]
    enum Do {
        Read(usize),
        Write(usize),
    }

    impl Model for Counter {
        type State = Count;
        type Action = Do;
        const MAX_STATES: usize = 100;

        fn start(&self) -> Count {
            Count::default()
        }

        fn actions(&self, s: &Count) -> Vec<Do> {
            (0..2)
                .filter(|&i| !s.done[i])
                .map(|i| match s.read[i] {
                    None => Do::Read(i),
                    Some(_) => Do::Write(i),
                })
                .collect()
        }

        fn must_happen(&self, _: &Do) -> bool {
            true
        }

        fn apply(&self, s: &mut Count, action: &Do) {
            match *action {
                Do::Read(i) if self.atomic => {
                    s.value += 1;
                    s.done[i] = true;
                }
                Do::Read(i) => s.read[i] = Some(s.value),
                Do::Write(i) => {
                    s.value = s.read[i].unwrap() + 1;
                    s.done[i] = true;
                }
            }
        }

        fn rules(&self) -> Vec<Rule<Self>> {
            (self.rules)()
        }
    }

    fn both_count() -> Vec<Rule<Counter>> {
        vec![Rule::settled(
            "both count",
            "◇□ value = 2",
            |_, s: &Count| s.value == 2,
        )]
    }

    fn explore_counter(atomic: bool, rules: fn() -> Vec<Rule<Counter>>) -> Report {
        explore(&Counter { atomic, rules })
    }

    #[test]
    fn finds_the_order_that_loses_an_update() {
        let report = explore_counter(false, both_count);
        let broken = &report.violations[0];
        assert_eq!(broken.rule, "both count");
        assert_eq!(broken.trace, ["Read(0)", "Read(1)", "Write(0)", "Write(1)"]);
        assert!(report.failure().unwrap().contains("✗ both count"));
    }

    #[test]
    fn passes_when_the_rule_holds_in_every_order() {
        let report = explore_counter(true, both_count);
        assert!(report.failure().is_none());
        assert_eq!((report.states, report.settled), (4, 1));
    }

    #[test]
    fn every_kind_of_rule_can_break() {
        let report = explore_counter(false, || {
            vec![
                Rule::always("small", "□ value < 2", |_, s: &Count| s.value < 2),
                Rule::step(
                    "grows",
                    "□ value′ > value",
                    |_, s: &Count, _, after: &Count| after.value > s.value,
                ),
                Rule::possible("three", "∃◇ value = 3", |_, s: &Count| s.value == 3),
                Rule::possible("two", "∃◇ value = 2", |_, s: &Count| s.value == 2),
            ]
        });
        let broken: Vec<_> = report
            .violations
            .iter()
            .map(|v| (v.rule, v.trace.len()))
            .collect();
        assert_eq!(broken, [("small", 4), ("grows", 1), ("three", 0)]);
    }

    #[test]
    fn a_known_gap_passes_until_it_is_closed() {
        let rules = || vec![both_count().remove(0).known_gap("#1")];
        assert!(explore_counter(false, rules).failure().is_none());
        let closed = explore_counter(true, rules).failure().unwrap();
        assert!(closed.contains("holds now"), "{closed}");
    }

    /// Counts up to `end`, or round and round.
    struct Clock {
        end: u32,
        around: bool,
        panics: bool,
    }

    impl Model for Clock {
        type State = u32;
        type Action = &'static str;
        const MAX_STATES: usize = 10;

        fn start(&self) -> u32 {
            0
        }

        fn actions(&self, s: &u32) -> Vec<&'static str> {
            if *s < self.end { vec!["tick"] } else { vec![] }
        }

        fn must_happen(&self, _: &&'static str) -> bool {
            true
        }

        fn apply(&self, s: &mut u32, _: &&'static str) {
            assert!(!self.panics || *s < 2, "planned panic of this test");
            *s = if self.around { (*s + 1) % 3 } else { *s + 1 };
        }

        fn rules(&self) -> Vec<Rule<Self>> {
            vec![Rule::settled("ends", "◇□ true", |_, _| true)]
        }
    }

    fn clock(end: u32, around: bool, panics: bool) -> Report {
        explore(&Clock {
            end,
            around,
            panics,
        })
    }

    #[test]
    fn what_never_comes_to_rest_breaks_the_settled_rules() {
        assert!(clock(5, false, false).failure().is_none());
        let failure = clock(5, true, false).failure().unwrap();
        assert!(failure.contains("never settles"), "{failure}");
    }

    #[test]
    fn a_cut_off_search_fails() {
        let failure = clock(50, false, false).failure().unwrap();
        assert!(failure.contains("not every order"), "{failure}");
    }

    #[test]
    fn a_panic_in_a_step_is_reported_with_the_way_there() {
        let report = clock(5, false, true);
        assert_eq!(report.violations[0].rule, "no step panics");
        assert_eq!(report.violations[0].trace.len(), 3);
    }
}
