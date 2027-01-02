//! What the main thread does, for `scripts/perf` (feature `profiling`): every frame with its
//! times, which tasks and views took long, when something first showed, and CPU samples of all
//! threads. "Profiling" in `crates/diddy/TEST_CONTROL.md` explains the numbers.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard};

use gpui::App;
use gpui::profiler::journal::{
    ForegroundEvent, ForegroundJournalCollector, ForegroundJournalEntry as Entry, IntervalBoundary,
};
use serde_json::{Value, json};
use web_time::{Duration, Instant};

use crate::startup_stats::process_start;

/// Samples the processor from the start of the program on.
const FROM_START_VARIABLE: &str = "DIDDY_TEST_CPU_PROFILE";

/// The journal is a ring, which a busy main thread fills in some seconds.
const COLLECT_EVERY: Duration = Duration::from_millis(50);

/// Calls of one kind: how many, how long together, the longest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Calls {
    count: u64,
    total: Duration,
    longest: Duration,
}

impl Calls {
    fn add(&mut self, took: Duration) {
        self.count += 1;
        self.total += took;
        self.longest = self.longest.max(took);
    }

    fn json(&self, name: &str) -> Value {
        json!({
            "name": name,
            "count": self.count,
            "total_us": micros(self.total),
            "longest_us": micros(self.longest),
        })
    }
}

#[derive(Default)]
struct Recording {
    collector: Option<ForegroundJournalCollector>,
    frames: Vec<Value>,
    marks: Vec<Value>,
    /// The last mark of each name, which is not repeated.
    marked: HashMap<&'static str, (String, usize)>,
    /// Foreground tasks by where they were spawned, without the short ones.
    tasks: BTreeMap<String, Calls>,
    short_tasks: (u64, Duration),
    inputs: BTreeMap<String, Calls>,
    actions: BTreeMap<String, Calls>,
    views: BTreeMap<String, Calls>,
    /// Frames the display asked for that needed no drawing.
    skipped: u64,
    /// Shown again without being drawn.
    presented_only: u64,
    lost: u64,
}

static RECORDING: LazyLock<Mutex<Recording>> = LazyLock::new(Mutex::default);

fn recording() -> MutexGuard<'static, Recording> {
    RECORDING.lock().unwrap_or_else(|err| err.into_inner())
}

fn micros(time: Duration) -> u64 {
    u64::try_from(time.as_micros()).unwrap_or(u64::MAX)
}

/// Microseconds since the program started.
fn at(time: Instant) -> u64 {
    micros(time.saturating_duration_since(process_start()))
}

/// Call early in `main`.
pub fn from_start() {
    if std::env::var_os(FROM_START_VARIABLE).is_some_and(|value| !value.is_empty())
        && let Err(err) = start_samples()
    {
        // The log is not there yet.
        eprintln!("{FROM_START_VARIABLE}: {err}");
    }
}

/// Keeps what the main thread does from now on.
pub(crate) fn init(cx: &mut App) {
    recording().collector = Some(cx.foreground_journal().collector());
    let collecting = std::thread::Builder::new().name("diddy-profiling".into());
    let collecting = collecting.spawn(|| {
        loop {
            std::thread::sleep(COLLECT_EVERY);
            recording().collect();
        }
    });
    if let Err(err) = collecting {
        tracing::error!(target: "diddy::test_control", "cannot collect frame times: {err}");
    }
    let state = crate::AppState::global(cx);
    cx.observe(&state, |state, cx| {
        let rooms = state.read(cx).rooms.len();
        if rooms > 0 {
            mark("rooms", "", rooms);
        }
    })
    .detach();
}

/// `count` things of `name` are in the frame being drawn. Said in every frame, noted when it
/// changes.
pub(crate) fn mark(name: &'static str, key: &str, count: usize) {
    let now = at(Instant::now());
    let mut recording = recording();
    let last = recording.marked.get(name);
    if last.is_some_and(|(last_key, last)| last_key == key && *last == count) {
        return;
    }
    recording.marked.insert(name, (key.to_owned(), count));
    let mark = json!({ "name": name, "key": key, "count": count, "at": now });
    recording.marks.push(mark);
}

/// Something the test did, which took from `since` until now. What shows after it is noted even if
/// it is the same as before.
pub(crate) fn did(name: &'static str, key: &str, since: Instant) {
    let took = micros(since.elapsed());
    let mark = json!({ "name": name, "key": key, "at": at(since), "took_us": took });
    let mut recording = recording();
    recording.marked.remove(name);
    recording.marks.push(mark);
}

/// Everything recorded since the last call.
pub(crate) fn take() -> Value {
    let mut recording = recording();
    recording.collect();
    let collector = recording.collector.take();
    let marked = std::mem::take(&mut recording.marked);
    let taken = std::mem::take(&mut *recording);
    recording.collector = collector;
    recording.marked = marked;
    drop(recording);
    let list = |calls: BTreeMap<String, Calls>| -> Vec<Value> {
        let mut calls: Vec<_> = calls.into_iter().collect();
        calls.sort_by_key(|(_, calls)| std::cmp::Reverse(calls.total));
        calls.iter().map(|(name, calls)| calls.json(name)).collect()
    };
    json!({
        "now": at(Instant::now()),
        "frames": taken.frames,
        "marks": taken.marks,
        "tasks": list(taken.tasks),
        "short_tasks": { "count": taken.short_tasks.0, "total_us": micros(taken.short_tasks.1) },
        "inputs": list(taken.inputs),
        "actions": list(taken.actions),
        "views": list(taken.views),
        "skipped": taken.skipped,
        "presented_only": taken.presented_only,
        "lost": taken.lost,
    })
}

impl Recording {
    fn collect(&mut self) {
        let Some(collector) = &mut self.collector else {
            return;
        };
        let new = collector.collect_unseen();
        self.lost += new.lost;
        for entry in new.entries {
            match entry {
                Entry::Event(event) => self.add(&event),
                Entry::Boundary(IntervalBoundary::FrameSkipped(_)) => self.skipped += 1,
                Entry::Boundary(IntervalBoundary::Presented(shown)) => {
                    // The draw came just before, unless it was before the last `take`.
                    let drawn = at(shown.frame.draw_start);
                    if let Some(frame) = self.frames.last_mut()
                        && frame["at"] == drawn
                    {
                        let present = shown.presentation;
                        frame["present_us"] = micros(present.present_duration()).into();
                        frame["shown"] = at(present.present_end).into();
                    }
                }
                _ => {}
            }
        }
    }

    fn add(&mut self, event: &ForegroundEvent) {
        let took = event.duration();
        match event {
            ForegroundEvent::Draw(frame) => self.frames.push(json!({
                "at": at(frame.draw_start),
                "waited_us": frame.dirty_at.map(|dirty| {
                    micros(frame.draw_start.saturating_duration_since(dirty))
                }),
                "draw_us": micros(took),
                "layout_us": micros(frame.phases.request_layout),
                "prepaint_us": micros(frame.phases.prepaint),
                "paint_us": micros(frame.phases.paint),
            })),
            ForegroundEvent::Present(_) => self.presented_only += 1,
            ForegroundEvent::TaskPoll(task) => {
                let place = format!("{}:{}", task.location.file(), task.location.line());
                self.tasks.entry(place).or_default().add(took);
            }
            ForegroundEvent::SmallPolls(polls) => {
                self.short_tasks.0 += polls.summary.count;
                self.short_tasks.1 += polls.summary.total;
            }
            ForegroundEvent::Input(input) => {
                self.inputs.entry(input.kind.into()).or_default().add(took);
            }
            ForegroundEvent::Action(action) => {
                let action_name = action.name.to_owned();
                self.actions.entry(action_name).or_default().add(took);
            }
            ForegroundEvent::View(view) => {
                let name = format!("{} {}", view.name, view.phase.as_str());
                self.views.entry(name).or_default().add(view.self_duration);
            }
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod samples {
    use super::*;

    pub(crate) fn start_samples() -> std::io::Result<()> {
        diddy_cpu_profiler::start()
    }

    /// Writes the samples to `path`, with their times counted from `started_us` of the same clock.
    pub(crate) fn stop_samples(path: &Path) -> std::io::Result<Value> {
        let started = diddy_cpu_profiler::monotonic_us() - micros(process_start().elapsed());
        let summary = diddy_cpu_profiler::stop(path)?;
        Ok(json!({
            "samples": summary.samples,
            "dropped": summary.dropped,
            "duration_us": micros(summary.duration),
            "started_us": started,
        }))
    }
}

/// Frame times work everywhere, the sampler only here.
#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
mod samples {
    use super::*;

    pub(crate) fn start_samples() -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn stop_samples(_: &Path) -> std::io::Result<Value> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

pub(crate) use samples::{start_samples, stop_samples};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_keep_the_longest() {
        let mut calls = Calls::default();
        calls.add(Duration::from_micros(300));
        calls.add(Duration::from_micros(100));
        assert_eq!(
            calls.json("x"),
            json!({ "name": "x", "count": 2, "total_us": 400, "longest_us": 300 })
        );
    }
}
