//! The small "Started in 412 ms · 187 MB RAM" line in the bottom-right corner
//! of the main window (#484), switched in Settings → Developer Tools.
//! `diddy --debug-line` shows it for one run, whatever the settings say.
//!
//! The startup time runs from [`record_process_start`], the first line of
//! `main()`, to the first frame the main window has rendered; it is taken
//! once. The memory is the process's own resident set, read again every
//! [`MEMORY_REFRESH`].

use std::sync::OnceLock;
use web_time::{Duration, Instant};

use diddy_core::settings::Settings;
use gpui::{App, AppContext as _, Entity, Global, SharedString, Task};

use crate::settings as prefs;

/// How often the memory figure is read again.
pub const MEMORY_REFRESH: Duration = Duration::from_secs(3);

/// From this long on the startup time is shown in seconds.
const SECONDS_FROM: Duration = Duration::from_secs(10);

const MIB: u64 = 1024 * 1024;

static PROCESS_START: OnceLock<Instant> = OnceLock::new();

/// What the command line says about the line, if anything.
static FORCED: OnceLock<Option<bool>> = OnceLock::new();

/// Takes `--debug-line` from the arguments the app was started with.
pub fn read_arguments(args: &[String]) {
    FORCED.get_or_init(|| debug_line_argument(args));
}

/// `--debug-line` and `--debug-line=true` show the line, `--debug-line=false`
/// hides it; the last one counts. Anything else leaves it to the settings.
fn debug_line_argument(args: &[String]) -> Option<bool> {
    args.iter().rev().find_map(|arg| match arg.as_str() {
        "--debug-line" | "--debug-line=true" => Some(true),
        "--debug-line=false" => Some(false),
        _ => None,
    })
}

/// Call first thing in `main()`: the startup time is measured from here.
pub fn record_process_start() {
    PROCESS_START.get_or_init(Instant::now);
}

/// What the times of a profile are counted from.
#[cfg(feature = "profiling")]
pub(crate) fn process_start() -> Instant {
    *PROCESS_START.get_or_init(Instant::now)
}

/// The figures on screen; `None` until known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartupStats {
    pub started_in: Option<Duration>,
    pub resident_bytes: Option<u64>,
}

struct GlobalStartupStats(Entity<StartupStats>);

impl Global for GlobalStartupStats {}

/// Whether the line is on. Its switch is one of the developer tools, so it goes
/// with them, whatever was stored for it when it was on by default; the command
/// line (`forced`) goes before both.
fn switched_on(settings: &Settings, forced: Option<bool>) -> bool {
    forced.unwrap_or(settings.developer_tools && settings.show_startup_stats)
}

/// [`switched_on`] for this run.
fn is_on(cx: &App) -> bool {
    switched_on(prefs::get(cx), FORCED.get().copied().flatten())
}

/// The indicator's text, or `None` while there is nothing to show yet: the
/// line appears with the first frame.
pub fn indicator_text(stats: StartupStats) -> Option<String> {
    let started = diddy_i18n::t!(
        "Started in {{duration}}",
        duration = duration_text(stats.started_in?)
    );
    Some(match stats.resident_bytes {
        Some(bytes) => diddy_i18n::t!(
            "{{started}} · {{mb}} MB RAM",
            started = started,
            mb = megabytes(bytes)
        ),
        None => started,
    })
}

/// `412 ms` below ten seconds, `12.3 s` from then on.
fn duration_text(duration: Duration) -> String {
    if duration < SECONDS_FROM {
        format!("{} ms", duration.as_millis())
    } else {
        format!("{:.1} s", duration.as_secs_f64())
    }
}

/// Whole mebibytes, rounded to the nearest, as task managers show them.
fn megabytes(bytes: u64) -> u64 {
    bytes.saturating_add(MIB / 2) / MIB
}

/// Keep the current sampling interval across unrelated settings changes.
/// Dropping the GPUI task cancels its pending timer.
fn sync_sampler<T>(task: &mut Option<T>, enabled: bool, start: impl FnOnce() -> T) {
    if enabled {
        task.get_or_insert_with(start);
    } else {
        *task = None;
    }
}

/// Makes the figures a global and follows the developer switch. Call once.
pub fn init(cx: &mut App) {
    record_process_start();
    let stats = cx.new(|_| StartupStats::default());
    cx.set_global(GlobalStartupStats(stats.clone()));
    // The browser has no resident memory reading. It still shows startup time.
    if cfg!(target_family = "wasm") {
        return;
    }
    let mut task = None;
    let mut sync = move |cx: &mut App| {
        sync_sampler(&mut task, is_on(cx), || sample_memory(stats.clone(), cx));
    };
    sync(cx);
    let settings = prefs::store(cx);
    cx.observe(&settings, move |_, cx| sync(cx)).detach();
}

fn sample_memory(stats: Entity<StartupStats>, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        loop {
            let bytes = cx
                .background_executor()
                .spawn(async { resident_memory() })
                .await;
            stats.update(cx, |stats, cx| {
                // Redraw only when the shown figure changes.
                if stats.resident_bytes.map(megabytes) != bytes.map(megabytes) {
                    stats.resident_bytes = bytes;
                    cx.notify();
                }
            });
            cx.background_executor().timer(MEMORY_REFRESH).await;
        }
    })
}

/// Records the startup time when the main window has drawn its first frame;
/// later windows (macOS reopens it) leave it as it is.
pub fn first_frame_drawn(cx: &mut App) {
    let Some(start) = PROCESS_START.get().copied() else {
        return;
    };
    let elapsed = start.elapsed();
    let Some(stats) = store(cx) else {
        return;
    };
    stats.update(cx, |stats, cx| {
        if stats.started_in.is_none() {
            tracing::info!(ms = elapsed.as_millis(), "first frame drawn");
            stats.started_in = Some(elapsed);
            cx.notify();
        }
    });
}

/// The figures, for views that observe them; `None` before [`init`].
pub fn store(cx: &App) -> Option<Entity<StartupStats>> {
    cx.try_global::<GlobalStartupStats>().map(|g| g.0.clone())
}

/// The text drawn last and what it was made from: it is asked for in every
/// frame of the window and changes every few seconds at most.
#[derive(Default)]
struct ShownText {
    stats: StartupStats,
    /// A text of the language it is in.
    language: &'static str,
    text: Option<SharedString>,
}

impl Global for ShownText {}

/// The indicator's text while it is switched on and has something to show.
pub fn shown_text(cx: &mut App) -> Option<SharedString> {
    if !is_on(cx) {
        return None;
    }
    let stats = *store(cx)?.read(cx);
    let language = diddy_i18n::t!("Started in {{duration}}");
    let shown = cx.default_global::<ShownText>();
    if shown.stats != stats || shown.language != language {
        *shown = ShownText {
            stats,
            language,
            text: indicator_text(stats).map(Into::into),
        };
    }
    shown.text.clone()
}

/// This process's resident memory in bytes, on Linux, macOS and Windows.
#[cfg(target_family = "wasm")]
pub(crate) fn resident_memory() -> Option<u64> {
    None
}
#[cfg(not(target_family = "wasm"))]
pub(crate) fn resident_memory() -> Option<u64> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = sysinfo::get_current_pid().ok()?;
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    system.process(pid).map(|process| process.memory())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(ms: Option<u64>, bytes: Option<u64>) -> StartupStats {
        StartupStats {
            started_in: ms.map(Duration::from_millis),
            resident_bytes: bytes,
        }
    }

    #[test]
    fn sampler_runs_only_while_enabled_and_keeps_its_deadline() {
        let mut task = None;
        for (step, (enabled, expected)) in [
            (false, None),
            (true, Some(1)),
            (true, Some(1)),
            (false, None),
            (false, None),
            (true, Some(5)),
        ]
        .into_iter()
        .enumerate()
        {
            sync_sampler(&mut task, enabled, || step);
            assert_eq!(task, expected);
        }
    }

    #[test]
    fn on_only_with_the_developer_tools() {
        assert!(!switched_on(&Settings::default(), None));
        for (developer_tools, show_startup_stats, on) in [
            (false, false, false),
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            let settings = Settings {
                developer_tools,
                show_startup_stats,
                ..Settings::default()
            };
            assert_eq!(switched_on(&settings, None), on);
            // The command line goes before the settings, both ways.
            assert!(switched_on(&settings, Some(true)));
            assert!(!switched_on(&settings, Some(false)));
        }
    }

    #[test]
    fn the_debug_line_argument() {
        let read = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            debug_line_argument(&args)
        };
        assert_eq!(read(&[]), None);
        assert_eq!(read(&["--debug-line"]), Some(true));
        assert_eq!(read(&["--debug-line=true"]), Some(true));
        assert_eq!(read(&["--debug-line=false"]), Some(false));
        assert_eq!(read(&["--debug-line=maybe", "--agent-voice"]), None);
        assert_eq!(read(&["--debug-line", "--debug-line=false"]), Some(false));
    }

    #[test]
    fn nothing_before_the_first_frame() {
        assert_eq!(indicator_text(stats(None, None)), None);
        assert_eq!(indicator_text(stats(None, Some(200 * MIB))), None);
    }

    #[test]
    fn startup_time_and_memory() {
        assert_eq!(
            indicator_text(stats(Some(412), Some(187 * MIB))).as_deref(),
            Some("Started in 412 ms · 187 MB RAM")
        );
    }

    #[test]
    fn startup_time_alone_while_the_memory_is_unknown() {
        assert_eq!(
            indicator_text(stats(Some(412), None)).as_deref(),
            Some("Started in 412 ms")
        );
    }

    #[test]
    fn long_starts_are_shown_in_seconds() {
        assert_eq!(duration_text(Duration::from_millis(9_999)), "9999 ms");
        assert_eq!(duration_text(Duration::from_millis(10_000)), "10.0 s");
        assert_eq!(duration_text(Duration::from_millis(12_345)), "12.3 s");
    }

    #[test]
    fn megabytes_are_rounded_to_the_nearest() {
        assert_eq!(megabytes(0), 0);
        assert_eq!(megabytes(MIB / 2 - 1), 0);
        assert_eq!(megabytes(MIB / 2), 1);
        assert_eq!(megabytes(187 * MIB + 100), 187);
        assert_eq!(megabytes(187 * MIB + MIB / 2), 188);
    }
}
