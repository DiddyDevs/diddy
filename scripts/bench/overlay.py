"""Adds the measuring commands to a checkout of Diddy (never committed)."""
import re, sys
root = sys.argv[1]
p = root + "/crates/diddy-ui/Cargo.toml"
s = open(p).read()
if "pprof" not in s:
    s = s.replace('test-control = ["diddy-core/test-control"]', 'test-control = ["diddy-core/test-control", "gpui/profiler"]')
    s = s.replace("[dependencies]\n", '[dependencies]\npprof = { version = "0.15", default-features = false, features = ["frame-pointer"] }\n', 1)
    open(p, "w").write(s)
p = root + "/crates/diddy-ui/src/test_control.rs"
s = open(p).read()
if "Command::Frames" not in s:
    s = s.replace("    OpenRoom {\n", "    Frames,\n    Profile { path: Option<String> },\n    OpenRoom {\n", 1)
    s = s.replace("        Command::OpenRoom {", "        Command::Frames => Ok(cx.update(|cx| frames(cx))),\n        Command::Profile { path } => profile(path),\n        Command::OpenRoom {", 1)
    s = s.replace("async fn wait_until(", r'''static GUARD: std::sync::Mutex<Option<pprof::ProfilerGuard<'static>>> = std::sync::Mutex::new(None);

fn profile(path: Option<String>) -> Result<Value, String> {
    let mut guard = GUARD.lock().map_err(|e| e.to_string())?;
    let Some(path) = path else {
        *guard = Some(
            pprof::ProfilerGuardBuilder::default()
                .frequency(999)
                .blocklist(&["libc", "libgcc", "pthread", "vdso", "lvp", "gallivm"])
                .build()
                .map_err(|e| e.to_string())?,
        );
        return Ok(json!({}));
    };
    let running = guard.take().ok_or("not profiling")?;
    let report = running.report().build().map_err(|e| e.to_string())?;
    let mut out = String::new();
    for (frames, count) in &report.data {
        let mut stack = vec![frames.thread_name.clone()];
        for frame in frames.frames.iter().rev() {
            for symbol in frame.iter().rev() {
                stack.push(symbol.name());
            }
        }
        out.push_str(&format!("{} {count}\n", stack.join(";")));
    }
    std::fs::write(path, out).map_err(|e| e.to_string())?;
    Ok(json!({}))
}

struct Frames(gpui::profiler::FrameTimingCollector, std::time::Instant);

impl gpui::Global for Frames {}

/// What was drawn and polled on the main thread since the last call.
fn frames(cx: &mut App) -> Value {
    let ms = |d: Duration| (d.as_secs_f64() * 100_000.).round() / 100.;
    if !cx.has_global::<Frames>() {
        gpui::profiler::set_trace_enabled(true);
        cx.set_global(Frames(gpui::profiler::FrameTimingCollector::new(), std::time::Instant::now()));
    }
    let started_in = crate::startup_stats::store(cx).and_then(|stats| stats.read(cx).started_in);
    let since = std::mem::replace(&mut cx.global_mut::<Frames>().1, std::time::Instant::now());
    let mut phases = [Duration::ZERO; 3];
    let mut presents = Vec::new();
    let mut late = Vec::new();
    let mut draws = Vec::new();
    for event in cx.global_mut::<Frames>().0.collect_unseen() {
        match event {
            gpui::profiler::FrameEvent::Draw(frame) => {
                phases[0] += frame.phases.request_layout;
                phases[1] += frame.phases.prepaint;
                phases[2] += frame.phases.paint;
                if let Some(d) = frame.dirty_to_draw_duration() {
                    late.push(d);
                }
                draws.push(frame.draw_duration());
            }
            gpui::profiler::FrameEvent::Present(p) => presents.push(p.present_duration()),
        }
    }
    let mut polls: std::collections::HashMap<String, (u64, Duration, Duration)> = Default::default();
    let (mut poll_total, mut poll_max) = (Duration::ZERO, Duration::ZERO);
    for timing in gpui::profiler::get_current_thread_timings(gpui::TasksIncluded::OnlyCompleted).timings {
        if timing.start < since {
            continue;
        }
        let took = timing.poll_duration();
        poll_total += took;
        poll_max = poll_max.max(took);
        let entry = polls
            .entry(format!("{}:{}", timing.location.file(), timing.location.line()))
            .or_default();
        entry.0 += 1;
        entry.1 += took;
        entry.2 = entry.2.max(took);
    }
    let mut polls: Vec<_> = polls.into_iter().collect();
    polls.sort_by_key(|(_, (_, total, _))| std::cmp::Reverse(*total));
    let mut summary = |mut all: Vec<Duration>| {
        all.sort_unstable();
        let at = |p: usize| all.get((all.len() * p / 100).min(all.len().saturating_sub(1))).copied().map(ms);
        json!({ "n": all.len(), "total": ms(all.iter().sum()), "p50": at(50), "p95": at(95), "max": at(100) })
    };
    json!({
        "draw": summary(draws),
        "present": summary(presents),
        "dirty_to_drawn": summary(late),
        "phases": phases.map(ms),
        "poll_total": ms(poll_total),
        "poll_max": ms(poll_max),
        "polls": polls.iter().take(8).map(|(at, (n, total, max))| json!([at, n, ms(*total), ms(*max)])).collect::<Vec<_>>(),
        "started_in_ms": started_in.map(ms),
    })
}

async fn wait_until(''', 1)
    open(p, "w").write(s)
s = open(p).read()
if "TimeCore" not in s:
    s = s.replace("    Frames,\n", "    Frames,\n    TimeCore { what: String, #[serde(default)] arg: String },\n    OpenEvent { room_id: String, event_id: String },\n", 1)
    s = s.replace("        Command::Frames =>", "        Command::TimeCore { what, arg } => time_core(what, arg, cx).await,\n        Command::OpenEvent { room_id, event_id } => { cx.update(|cx| AppState::global(cx).update(cx, |state, cx| state.open_event(room_id, event_id, cx))); Ok(json!({})) }\n        Command::Frames =>", 1)
    s = s.replace("struct Frames(", '''async fn time_core(what: String, arg: String, cx: &mut AsyncApp) -> Result<Value, String> {
    let core = cx.update(|cx| AppState::global(cx).read(cx).core().clone());
    let began = std::time::Instant::now();
    let text = |err: anyhow::Error| format!("{err:#}");
    let (n, more) = match what.as_str() {
        "search" => {
            let query = diddy_core::MessageSearchQuery { term: arg, ..Default::default() };
            let found = core.search_messages(query).await.map_err(text)?;
            let hits: Vec<_> = found.hits.iter().map(|hit| json!([hit.room_id, hit.event_id])).collect();
            (hits.len(), json!(hits))
        }
        "inbox" => (core.notifications_feed(None, false).await.map_err(text)?.notifications.len(), json!(null)),
        "media" => (core.room_media(arg, None, None).await.map_err(text)?.items.len(), json!(null)),
        "members" => (core.room_members(arg).await.map_err(text)?.members.len(), json!(null)),
        _ => return Err("what?".into()),
    };
    Ok(json!({ "ms": (began.elapsed().as_secs_f64() * 10_000.).round() / 10., "n": n, "more": more }))
}

struct Frames(''', 1)
    open(p, "w").write(s)
