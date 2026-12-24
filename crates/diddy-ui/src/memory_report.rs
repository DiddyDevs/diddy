//! One line in the log for where Diddy's memory goes, whenever it changed
//! noticeably: what the process takes next to what each cache holds. A report
//! of "Diddy uses 500 MB" comes with the log, and there the line tells which
//! of them grew, or that it is none of them.
//!
//! ```text
//! memory: 212 MB (heap 148, shared 61, swapped 3), +34 | rooms: 3 live with
//! 410 messages, 8 left with 520, 96 texts | pictures: previews 24 in 18 MB,
//! … | textures 9 MB | files 31 in 4 MB | plugins off, dictionaries on
//! ```

use std::fmt::Write as _;

use gpui::{App, AppContext as _, Context, EntityId, Global};
use web_time::Duration;

use crate::media_budget::{self, Usage};
use crate::plugins::Plugins;
use crate::state::AppState;
use crate::{spelling, startup_stats};

const EVERY: Duration = Duration::from_secs(60);
/// A change worth a line. Smaller ones come and go with every room.
const NOTICEABLE: u64 = 32 * MB;
const MB: u64 = 1024 * 1024;

/// The process's own memory, without the pages of the program and its
/// libraries where the system tells them apart (Linux).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Process {
    total: u64,
    /// Heap, shared (textures of an integrated or software GPU) and swapped.
    parts: Option<(u64, u64, u64)>,
}

/// What the message list holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Messages {
    pub left_rooms: usize,
    pub left_messages: usize,
    /// Parsed texts, of the open room and those left.
    pub texts: usize,
}

#[derive(Default)]
struct Caches {
    /// Live timelines and their items, of all accounts.
    timelines: (usize, usize),
    messages: Messages,
    pictures: Vec<Usage>,
    texture_bytes: usize,
    files: (usize, usize),
    plugins: bool,
    dictionaries: bool,
}

type Count = Box<dyn Fn(&App) -> Option<Messages>>;

/// The message lists of the windows.
#[derive(Default)]
struct Lists(Vec<(EntityId, Count)>);

impl Global for Lists {}

/// Counts what `cx`'s view holds for as long as it lives.
pub(crate) fn count_messages<V: 'static>(cx: &mut Context<V>, count: fn(&V) -> Messages) {
    let (id, view) = (cx.entity_id(), cx.weak_entity());
    let count: Count = Box::new(move |cx| Some(count(view.upgrade()?.read(cx))));
    cx.default_global::<Lists>().0.push((id, count));
    cx.on_release(move |_, cx| {
        cx.default_global::<Lists>()
            .0
            .retain(|(list, _)| *list != id);
    })
    .detach();
}

/// Call once, after [`AppState`] exists.
pub(crate) fn init(cx: &mut App) {
    if cfg!(target_family = "wasm") {
        return;
    }
    cx.spawn(async move |cx| {
        let mut logged = None;
        loop {
            cx.background_executor().timer(EVERY).await;
            let read = cx.background_spawn(async { process_memory() });
            let Some(process) = read.await else { return };
            if worth_a_line(logged, process.total) {
                let caches = cx.update(caches);
                tracing::info!("{}", line(process, logged, &caches));
                logged = Some(process.total);
            }
        }
    })
    .detach();
}

fn worth_a_line(logged: Option<u64>, now: u64) -> bool {
    logged.is_none_or(|before| now.abs_diff(before) >= NOTICEABLE)
}

fn process_memory() -> Option<Process> {
    #[cfg(target_os = "linux")]
    if let Some(process) = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| own_pages(&status))
    {
        return Some(process);
    }
    startup_stats::resident_memory().map(|total| Process { total, parts: None })
}

/// Everything but the pages that are backed by files, from
/// `/proc/self/status`.
#[cfg(any(target_os = "linux", test))]
fn own_pages(status: &str) -> Option<Process> {
    let bytes = |field: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(field))?;
        let kib: u64 = line.split_whitespace().next()?.parse().ok()?;
        Some(kib * 1024)
    };
    let (heap, shared) = (bytes("RssAnon:")?, bytes("RssShmem:")?);
    let swapped = bytes("VmSwap:").unwrap_or(0);
    Some(Process {
        total: heap + shared + swapped,
        parts: Some((heap, shared, swapped)),
    })
}

fn caches(cx: &mut App) -> Caches {
    let mut caches = Caches {
        pictures: media_budget::usage(cx),
        texture_bytes: media_budget::texture_bytes(cx),
        plugins: Plugins::try_global(cx)
            .is_some_and(|plugins| plugins.read(cx).manager().engine_started()),
        dictionaries: spelling::loaded(cx),
        ..Caches::default()
    };
    for core in AppState::global(cx).read(cx).cores() {
        let sizes = core.cache_sizes();
        caches.timelines.0 += sizes.timelines;
        caches.timelines.1 += sizes.timeline_items;
        // One cache for all accounts.
        caches.files = (sizes.media_files, sizes.media_bytes);
    }
    let lists = cx.try_global::<Lists>().into_iter().flat_map(|l| &l.0);
    for list in lists.filter_map(|(_, count)| count(cx)) {
        caches.messages.left_rooms += list.left_rooms;
        caches.messages.left_messages += list.left_messages;
        caches.messages.texts += list.texts;
    }
    caches
}

/// Megabytes, rounded to the nearest.
fn mb(bytes: u64) -> u64 {
    (bytes + MB / 2) / MB
}

fn line(process: Process, logged: Option<u64>, caches: &Caches) -> String {
    let mut line = format!("memory: {} MB", mb(process.total));
    // Writing to a string cannot fail.
    if let Some((heap, shared, swapped)) = process.parts {
        let _ = write!(
            line,
            " (heap {}, shared {}, swapped {})",
            mb(heap),
            mb(shared),
            mb(swapped)
        );
    }
    if let Some(before) = logged {
        let sign = if process.total < before { '-' } else { '+' };
        let _ = write!(line, ", {sign}{}", mb(process.total.abs_diff(before)));
    }
    let Messages {
        left_rooms,
        left_messages,
        texts,
    } = caches.messages;
    let (live, items) = caches.timelines;
    let _ = write!(
        line,
        " | rooms: {live} live with {items} messages, {left_rooms} left with {left_messages}, {texts} texts"
    );
    let mut pictures: Vec<_> = caches.pictures.iter().filter(|u| u.entries > 0).collect();
    pictures.sort_by_key(|usage| std::cmp::Reverse(usage.bytes));
    let pictures: Vec<String> = pictures
        .iter()
        .map(|u| format!("{} {} in {} MB", u.kind, u.entries, mb(u.bytes as u64)))
        .collect();
    let pictures = if pictures.is_empty() {
        "none".to_owned()
    } else {
        pictures.join(", ")
    };
    let on = |on: bool| if on { "on" } else { "off" };
    let _ = write!(
        line,
        " | pictures: {pictures} | textures {} MB | files {} in {} MB | plugins {}, dictionaries {}",
        mb(caches.texture_bytes as u64),
        caches.files.0,
        mb(caches.files.1 as u64),
        on(caches.plugins),
        on(caches.dictionaries),
    );
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_for_the_first_look_and_for_noticeable_changes() {
        assert!(worth_a_line(None, 90 * MB));
        assert!(!worth_a_line(Some(90 * MB), 90 * MB));
        assert!(!worth_a_line(Some(90 * MB), 90 * MB + NOTICEABLE - 1));
        assert!(worth_a_line(Some(90 * MB), 90 * MB + NOTICEABLE));
        assert!(worth_a_line(Some(200 * MB), 200 * MB - NOTICEABLE));
    }

    #[test]
    fn pages_of_files_do_not_count() {
        let status = "Name:\tdiddy\nVmRSS:\t  300000 kB\nRssAnon:\t  102400 kB\n\
                      RssFile:\t  170000 kB\nRssShmem:\t   20480 kB\nVmSwap:\t    1024 kB\n";
        assert_eq!(
            own_pages(status),
            Some(Process {
                total: 121 * MB,
                parts: Some((100 * MB, 20 * MB, MB)),
            })
        );
        assert_eq!(own_pages("VmRSS:\t 300000 kB\n"), None, "an old kernel");
    }

    #[test]
    fn the_line_names_every_cache_the_largest_pictures_first() {
        let usage = |kind, entries, mb: u64| Usage {
            kind,
            entries,
            bytes: (mb * MB) as usize,
        };
        let caches = Caches {
            timelines: (3, 410),
            messages: Messages {
                left_rooms: 8,
                left_messages: 520,
                texts: 96,
            },
            pictures: vec![
                usage("avatars and emoji", 40, 2),
                usage("videos", 0, 0),
                usage("previews", 24, 18),
            ],
            texture_bytes: (9 * MB) as usize,
            files: (31, (4 * MB) as usize),
            plugins: false,
            dictionaries: true,
        };
        let process = Process {
            total: 212 * MB,
            parts: Some((148 * MB, 61 * MB, 3 * MB)),
        };
        assert_eq!(
            line(process, Some(178 * MB), &caches),
            "memory: 212 MB (heap 148, shared 61, swapped 3), +34 \
             | rooms: 3 live with 410 messages, 8 left with 520, 96 texts \
             | pictures: previews 24 in 18 MB, avatars and emoji 40 in 2 MB \
             | textures 9 MB | files 31 in 4 MB | plugins off, dictionaries on"
        );
    }

    #[test]
    fn a_line_without_details_and_with_less_memory() {
        let process = Process {
            total: 90 * MB,
            parts: None,
        };
        let line = line(process, Some(150 * MB), &Caches::default());
        assert!(line.starts_with("memory: 90 MB, -60 | rooms: 0 live"));
        assert!(line.contains("| pictures: none |"));
    }
}
