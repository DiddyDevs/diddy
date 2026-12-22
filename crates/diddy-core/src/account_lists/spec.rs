//! No change to a list in the account data gets lost, and none that was undone on purpose comes
//! back, in every order in which devices read, write and hear of each other's writes.

use diddy_spec::{Model, Rule, check};

use super::*;

const ITEMS: [&str; 2] = ["x", "y"];

struct Lists {
    /// Devices with Diddy.
    devices: usize,
    /// How often a person puts something on the list or takes it off.
    clicks: usize,
    /// Another client adds something once and drops the field with the IDs. It reads and writes
    /// in one step, or our changes would be lost without a trace.
    other_client: bool,
    rules: fn() -> Vec<Rule<Lists>>,
}

/// What a person did: the wish `on` for `item`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Click {
    item: &'static str,
    on: bool,
}

#[derive(Clone, Debug, Default)]
enum Run {
    #[default]
    Idle,
    /// Asked for the content, for this click.
    Read(usize),
    /// Wrote this once the server has it.
    Write(Value, Pending),
}

/// A [`Write`] under way.
#[derive(Clone, Debug)]
struct Pending {
    written: Written,
    again: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct Device {
    journal: Journal,
    run: Run,
    /// Sync brought the list.
    news: bool,
    writes: usize,
    /// The clicks made here.
    clicks: Vec<usize>,
}

#[derive(Clone, Debug)]
struct State {
    account: Value,
    devices: Vec<Device>,
    clicks: Vec<Click>,
    /// `(a, b)`: whoever made the click `b` knew of `a`, on the same item.
    knew: Vec<(usize, usize)>,
    other_client_wrote: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Click(usize, &'static str, bool),
    /// The next part of the device's run.
    Go(usize),
    OtherClient,
}

/// Puts the click `n` on the list. An item says which click put it there or took it off.
fn change(n: usize, click: Click) -> Change {
    Arc::new(move |content| {
        if is_on(content, click.item) == click.on {
            return Ok(None);
        }
        let mut next = content.as_object().cloned().unwrap_or_default();
        next.insert(click.item.into(), json!({ "on": click.on, "click": n }));
        Ok(Some(next.into()))
    })
}

fn is_on(content: &Value, item: &str) -> bool {
    content[item]["on"] == true
}

impl State {
    /// The click `n` is made on the current content.
    fn note_what_it_knew(&mut self, device: usize, n: usize) {
        let item = self.clicks[n].item;
        let shown = self.account[item]["click"].as_u64().map(|n| n as usize);
        let own = self.devices[device].clicks.iter().copied();
        let known: Vec<_> = own
            .chain(shown)
            .filter(|&old| old != n && self.clicks[old].item == item)
            .collect();
        for old in known {
            let before = self.knew.iter().filter(|(_, later)| *later == old);
            let mut all: Vec<_> = before.map(|(first, _)| *first).collect();
            all.push(old);
            self.knew.extend(all.into_iter().map(|old| (old, n)));
        }
        self.knew.sort_unstable();
        self.knew.dedup();
    }

    fn go(&mut self, i: usize) {
        let click = match std::mem::take(&mut self.devices[i].run) {
            Run::Write(content, pending) => {
                self.account = content.clone();
                self.devices[i].journal.wrote(Write {
                    content,
                    written: pending.written,
                    again: pending.again,
                });
                self.tell_everybody();
                return;
            }
            Run::Read(n) => {
                self.note_what_it_knew(i, n);
                Some(change(n, self.clicks[n]))
            }
            Run::Idle => {
                self.devices[i].news = false;
                None
            }
        };
        let device = &mut self.devices[i];
        let id = format!("{i}-{}", device.writes);
        let write = device.journal.next(&self.account, click, id, 0);
        if let Some(write) = write.expect("no change fails") {
            device.writes += 1;
            let pending = Pending {
                written: write.written,
                again: write.again,
            };
            device.run = Run::Write(write.content, pending);
        }
    }

    fn tell_everybody(&mut self) {
        for device in &mut self.devices {
            // `write_account_list` looks no further without a write of ours.
            device.news = !device.journal.0.is_empty();
        }
    }
}

impl Model for Lists {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            account: Value::Null,
            devices: vec![Device::default(); self.devices],
            clicks: Vec::new(),
            knew: Vec::new(),
            other_client_wrote: !self.other_client,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for (i, device) in s.devices.iter().enumerate() {
            let idle = matches!(device.run, Run::Idle);
            // A click during a run waits for the lock: the same as one after it.
            if idle && s.clicks.len() < self.clicks {
                for item in ITEMS {
                    actions.extend([true, false].map(|on| Action::Click(i, item, on)));
                }
            }
            if !idle || device.news {
                actions.push(Action::Go(i));
            }
        }
        if !s.other_client_wrote {
            actions.push(Action::OtherClient);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Go(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Click(i, item, on) => {
                let n = s.clicks.len();
                s.clicks.push(Click { item, on });
                s.devices[i].clicks.push(n);
                s.devices[i].run = Run::Read(n);
            }
            Action::Go(i) => s.go(i),
            Action::OtherClient => {
                let mut fields = s.account.as_object().cloned().unwrap_or_default();
                fields.remove(WRITES_FIELD);
                fields.insert("theirs".into(), json!(true));
                s.account = fields.into();
                s.other_client_wrote = true;
                s.tell_everybody();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        (self.rules)()
    }

    fn describe(&self, s: &State, action: &Action) -> String {
        let Action::Go(i) = *action else {
            return format!("{action:?}");
        };
        match &s.devices[i].run {
            Run::Idle => format!("{i} looks for lost changes"),
            Run::Read(n) => format!("{i} reads the list, for {:?}", s.clicks[*n]),
            Run::Write(content, _) => format!("{i} writes {content}"),
        }
    }

    fn show(&self, s: &State) -> String {
        format!("{} after {:?}, {:?}", s.account, s.clicks, s.knew)
    }
}

/// `last(p)` are the clicks on `p` that no later one knew of: one, or several made at once.
fn nothing_is_lost() -> Rule<Lists> {
    Rule::settled(
        "the list is as the last click left it",
        "◇□ ∀ p: last(p) = ∅ ∨ on(p) ∈ {on(c) : c ∈ last(p)}",
        |_, s: &State| {
            ITEMS.into_iter().all(|item| {
                let clicks = s.clicks.iter().enumerate();
                let mut last = clicks
                    .filter(|(n, click)| {
                        click.item == item && !s.knew.iter().any(|(old, _)| old == n)
                    })
                    .peekable();
                last.peek().is_none() || last.any(|(_, click)| click.on == is_on(&s.account, item))
            })
        },
    )
}

/// `click(p)` is the click that the account shows for `p`, `click(p, w)` the one in a write `w`.
fn undone_stays_undone() -> Rule<Lists> {
    Rule::step(
        "making a change again undoes nothing that was meant",
        "□ (w′ = again(c) ∧ click(p, w′) = c ≠ click(p) ⇒ click(p) did not know of c)",
        |_, before: &State, action, after: &State| {
            let Action::Go(i) = *action else {
                return true;
            };
            let Run::Write(content, pending) = &after.devices[i].run else {
                return true;
            };
            let click = |content: &Value, item| content[item]["click"].as_u64().map(|n| n as usize);
            pending.again.is_empty()
                || ITEMS.into_iter().all(|item| {
                    match (click(content, item), click(&before.account, item)) {
                        (Some(again), Some(shown)) => !before.knew.contains(&(again, shown)),
                        _ => true,
                    }
                })
        },
    )
}

fn made_again() -> Rule<Lists> {
    Rule::possible(
        "a change gets lost and is made again",
        "∃◇ ∃ d: run_d = write(again(c))",
        |_, s: &State| {
            let mut runs = s.devices.iter().map(|device| &device.run);
            runs.any(|run| matches!(run, Run::Write(_, pending) if !pending.again.is_empty()))
        },
    )
}

#[test]
fn two_devices_change_a_list() {
    check(&Lists {
        devices: 2,
        clicks: 3,
        other_client: false,
        rules: || vec![nothing_is_lost(), undone_stays_undone(), made_again()],
    });
}

#[test]
fn three_devices_change_a_list() {
    check(&Lists {
        devices: 3,
        clicks: 2,
        other_client: false,
        rules: || vec![nothing_is_lost(), undone_stays_undone(), made_again()],
    });
}

#[test]
fn another_client_drops_the_ids() {
    check(&Lists {
        devices: 2,
        clicks: 2,
        other_client: true,
        rules: || vec![undone_stays_undone(), made_again()],
    });
}
