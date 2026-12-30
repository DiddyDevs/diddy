//! Two sizes, a changed avatar and another account can overlap in any order.
use std::cell::Cell;
use std::task::{Context, Waker};

use diddy_spec::{Model, Rule, check};

use super::*;

struct Pictures;

const REQUESTS: [(&str, &str); 4] = [
    ("a", "mxc://s/one"),
    ("a", "mxc://s/one"),
    ("a", "mxc://s/two"),
    ("b", "mxc://s/one"),
];

impl Model for Pictures {
    type State = Vec<usize>;
    type Action = usize;

    fn start(&self) -> Self::State {
        Vec::new()
    }

    fn actions(&self, active: &Self::State) -> Vec<usize> {
        (0..REQUESTS.len())
            .filter(|i| !active.contains(i))
            .collect()
    }

    fn must_happen(&self, _: &usize) -> bool {
        false
    }

    fn apply(&self, active: &mut Self::State, request: &usize) {
        active.push(*request);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only overlapping requests for the same account and avatar share a download",
            "□ (starts(i) ⇔ ¬∃ j < i : account(j) = account(i) ∧ uri(j) = uri(i))",
            |_, active: &Vec<usize>| {
                let originals = Originals::new();
                let starts = Cell::new(0);
                let mut pending = Vec::new();
                for (i, &request) in active.iter().enumerate() {
                    let (account, uri) = REQUESTS[request];
                    let before = starts.get();
                    let mut task =
                        Box::pin(shared_original(&originals, account.into(), uri, async {
                            starts.set(starts.get() + 1);
                            std::future::pending().await
                        }));
                    let mut cx = Context::from_waker(Waker::noop());
                    assert!(task.as_mut().poll(&mut cx).is_pending());
                    pending.push(task);
                    let duplicate = active[..i].iter().any(|&j| REQUESTS[j] == (account, uri));
                    if (starts.get() == before) != duplicate {
                        return false;
                    }
                }
                true
            },
        )]
    }
}

#[test]
fn original_downloads_in_every_request_order() {
    check(&Pictures);
}
