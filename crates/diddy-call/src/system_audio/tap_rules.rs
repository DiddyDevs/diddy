//! The decisions around the macOS audio tap, without Core Audio: which
//! processes are Diddy's, when the tap has to be rebuilt and what its buffers
//! hold.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// `root` and everything below it; `children_of` answers one level.
pub(super) fn descendants(root: i32, children_of: impl Fn(i32) -> Vec<i32>) -> BTreeSet<i32> {
    let mut seen = BTreeSet::new();
    let mut queue = vec![root];
    while let Some(pid) = queue.pop() {
        if !seen.insert(pid) {
            continue;
        }
        queue.extend(children_of(pid).into_iter().filter(|&child| child > 0));
    }
    seen
}

/// Whether a process belongs to Diddy: in its tree, or one macOS holds it
/// `responsible` for (helpers started through LaunchServices are only
/// reachable that way).
pub(super) fn is_ours(pid: i32, responsible: i32, diddy: i32, tree: &BTreeSet<i32>) -> bool {
    pid == diddy || responsible == diddy || tree.contains(&pid)
}

/// The output device the tap was built for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OutputState {
    pub device: u32,
    pub device_rate: f64,
    pub tap_rate: f64,
}

/// The tap must be rebuilt when the default output moved or a rate changed
/// (or cannot be read any more).
pub(super) fn output_moved(built_for: OutputState, now: Option<OutputState>) -> bool {
    now.is_none_or(|now| {
        now.device != built_for.device
            || (now.device_rate - built_for.device_rate).abs() > 0.5
            || (now.tap_rate - built_for.tap_rate).abs() > 0.5
    })
}

/// Fires once things have been quiet for `delay` after a change: Core Audio
/// reports one event (headphones connecting) as a burst. With a cap, changes
/// that never stop do not put it off for ever.
pub(super) struct Settle {
    delay: Duration,
    cap: Option<Duration>,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Settle {
    pub(super) fn new(delay: Duration) -> Self {
        Self {
            delay,
            cap: None,
            first: None,
            last: None,
        }
    }

    pub(super) fn capped(delay: Duration, cap: Duration) -> Self {
        Self {
            cap: Some(cap),
            ..Self::new(delay)
        }
    }

    pub(super) fn note(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    pub(super) fn is_pending(&self) -> bool {
        self.last.is_some()
    }

    pub(super) fn clear(&mut self) {
        self.first = None;
        self.last = None;
    }

    /// True once per burst of changes.
    pub(super) fn due(&mut self, now: Instant) -> bool {
        let passed = |since: Option<Instant>, wait: Duration| {
            since.is_some_and(|since| now.duration_since(since) >= wait)
        };
        let due =
            passed(self.last, self.delay) || self.cap.is_some_and(|cap| passed(self.first, cap));
        if due {
            self.clear();
        }
        due
    }
}

/// What a tap delivers, as interleaved stereo: one buffer with any number of
/// channels, or one buffer per channel. Each entry is a buffer's channel count
/// and samples.
pub(super) fn to_stereo(buffers: &[(u32, &[f32])]) -> Vec<f32> {
    match buffers {
        [] => Vec::new(),
        [(0, _)] => Vec::new(),
        // Mono is played on both sides.
        [(1, samples)] => samples.iter().flat_map(|&s| [s, s]).collect(),
        // The first two of the interleaved channels.
        [(channels, samples)] => samples
            .chunks_exact(*channels as usize)
            .flat_map(|frame| [frame[0], frame[1]])
            .collect(),
        [(_, left), (_, right), ..] => left
            .iter()
            .zip(right.iter())
            .flat_map(|(&l, &r)| [l, r])
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diddys_processes_are_its_tree_and_what_it_is_responsible_for() {
        let tree = descendants(10, |pid| match pid {
            10 => vec![11, 12],
            11 => vec![13, -1, 10],
            _ => Vec::new(),
        });
        assert_eq!(tree.into_iter().collect::<Vec<_>>(), [10, 11, 12, 13]);
        let tree = BTreeSet::from([10, 11]);
        assert!(is_ours(10, 0, 10, &tree));
        assert!(is_ours(11, 1, 10, &tree));
        assert!(is_ours(99, 10, 10, &tree), "Diddy is responsible for it");
        assert!(!is_ours(99, 99, 10, &tree));
    }

    #[test]
    fn the_tap_is_rebuilt_only_when_the_output_really_moved() {
        let built = OutputState {
            device: 50,
            device_rate: 48_000.,
            tap_rate: 48_000.,
        };
        assert!(!output_moved(built, Some(built)));
        for now in [
            OutputState {
                device: 60,
                ..built
            },
            OutputState {
                device_rate: 44_100.,
                ..built
            },
            OutputState {
                tap_rate: 24_000.,
                ..built
            },
        ] {
            assert!(output_moved(built, Some(now)));
        }
        assert!(output_moved(built, None));
    }

    #[test]
    fn a_burst_of_changes_fires_once_after_the_last() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut settle = Settle::new(Duration::from_millis(400));
        assert!(!settle.due(at(1000)));
        settle.note(at(0));
        settle.note(at(300));
        assert!(settle.is_pending());
        assert!(!settle.due(at(500)));
        assert!(settle.due(at(700)));
        assert!(!settle.due(at(800)));
        settle.note(at(900));
        settle.clear();
        assert!(!settle.due(at(2000)));
    }

    #[test]
    fn changes_that_never_stop_do_not_put_a_capped_settle_off_for_ever() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut settle = Settle::capped(Duration::from_millis(200), Duration::from_millis(500));
        for ms in (0..500).step_by(100) {
            settle.note(at(ms));
            assert!(!settle.due(at(ms)));
        }
        settle.note(at(500));
        assert!(settle.due(at(500)));
    }

    #[test]
    fn every_buffer_layout_becomes_interleaved_stereo() {
        assert_eq!(to_stereo(&[(2, &[1., 2., 3., 4.])]), [1., 2., 3., 4.]);
        assert_eq!(to_stereo(&[(1, &[1., 2.])]), [1., 1., 2., 2.]);
        assert_eq!(
            to_stereo(&[(3, &[1., 2., 3., 4., 5., 6.])]),
            [1., 2., 4., 5.]
        );
        assert_eq!(
            to_stereo(&[(1, &[1., 2.]), (1, &[3., 4.])]),
            [1., 3., 2., 4.]
        );
        assert!(to_stereo(&[]).is_empty());
        assert!(to_stereo(&[(0, &[1.])]).is_empty());
    }
}
