//! Gives memory that glibc keeps after a burst of work back to the system
//! (#532).
//!
//! glibc does not return freed memory in the middle of its heaps to the
//! system, only free space at a heap's end. After a sync or a scroll through
//! media, most of what was allocated is freed again, but the resident size
//! stays at its peak. Measured with the SDK's own SQLite stores and a
//! sync-like load on 24 runtime threads, about 15 to 40 MiB were in use while
//! glibc held 115 to 140 MiB of free memory: 188 MiB resident, 75 MiB after
//! one `malloc_trim(0)`, which took under 10 ms. Trim after startup, when the
//! last window closed, and periodically.
//!
//! Linux with glibc only. macOS (libmalloc) and Windows (the segment heap)
//! give freed memory back by themselves, and musl has no `malloc_trim`.

/// Set glibc policy before logging, GPUI or the account runtimes start
/// threads. Each arena can strand free pages after sync. Keep large
/// allocations eligible for individual mappings even after freeing big
/// buffers (glibc otherwise raises its threshold up to 32 MiB).
pub fn configure_allocator() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        if std::env::var_os("GLIBC_TUNABLES").is_some() {
            return;
        }
        for (variable, parameter, value) in [
            ("MALLOC_ARENA_MAX", libc::M_ARENA_MAX, 4),
            ("MALLOC_MMAP_THRESHOLD_", libc::M_MMAP_THRESHOLD, 128 * 1024),
        ] {
            if std::env::var_os(variable).is_none() {
                // SAFETY: documented glibc parameters, called once during
                // single-threaded startup before creating any workers.
                #[allow(unsafe_code)]
                unsafe {
                    libc::mallopt(parameter, value);
                }
            }
        }
    }
}

/// How often the heap is trimmed. A trim costs a few milliseconds.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const TRIM_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// How long after the last window closed: what it held is freed by then.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const AFTER_CLOSE: std::time::Duration = std::time::Duration::from_secs(2);

/// Wakes the thread that trims the heap.
static TRIM_NOW: std::sync::OnceLock<std::sync::mpsc::Sender<()>> = std::sync::OnceLock::new();

/// Starts the thread that trims the heap, on Linux with glibc.
pub fn start_trimming() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let (sender, wake) = std::sync::mpsc::channel();
        // Kept for the life of the process, so the thread never sees it closed.
        let _ = TRIM_NOW.set(sender);
        if let Err(err) = std::thread::Builder::new()
            .name("diddy-memory".into())
            .spawn(move || trim_forever(&wake))
        {
            tracing::warn!(%err, "could not start giving freed memory back");
        }
    }
}

/// Trims soon after the last window closed: that frees the views, their
/// pictures and the graphics driver, and Diddy may be in the tray for hours.
pub fn trim_after_last_window(cx: &gpui::App) {
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty()
            && let Some(trim) = TRIM_NOW.get()
        {
            let _ = trim.send(());
        }
    })
    .detach();
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_forever(wake: &std::sync::mpsc::Receiver<()>) {
    std::thread::sleep(std::time::Duration::from_secs(5));
    loop {
        let before = resident_kib();
        // SAFETY: `malloc_trim` only gives free pages of glibc's heaps back to
        // the system; it is safe to call from any thread at any time.
        #[allow(unsafe_code)]
        unsafe {
            libc::malloc_trim(0);
        }
        if let (Some(before), Some(after)) = (before, resident_kib()) {
            tracing::debug!(
                before_mib = before / 1024,
                released_mib = released_mib(before, after),
                "gave freed memory back"
            );
        }
        if wake.recv_timeout(TRIM_INTERVAL).is_ok() {
            std::thread::sleep(AFTER_CLOSE);
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn resident_kib() -> Option<u64> {
    vm_rss_kib(&std::fs::read_to_string("/proc/self/status").ok()?)
}

/// The `VmRSS` line of `/proc/self/status`, in KiB.
#[cfg_attr(not(all(target_os = "linux", target_env = "gnu")), allow(dead_code))]
fn vm_rss_kib(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// MiB that a trim gave back; a size that grew in between counts as none.
#[cfg_attr(not(all(target_os = "linux", target_env = "gnu")), allow(dead_code))]
fn released_mib(before_kib: u64, after_kib: u64) -> u64 {
    before_kib.saturating_sub(after_kib) / 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_resident_size() {
        let status = "Name:\tdiddy\nVmPeak:\t 2000000 kB\nVmRSS:\t 1193984 kB\nThreads:\t147\n";
        assert_eq!(vm_rss_kib(status), Some(1_193_984));
    }

    #[test]
    fn no_resident_size_without_the_line() {
        assert_eq!(vm_rss_kib("Name:\tdiddy\nThreads:\t147\n"), None);
        assert_eq!(vm_rss_kib("VmRSS:\t kB\n"), None);
    }

    #[test]
    fn counts_what_a_trim_gave_back() {
        assert_eq!(released_mib(188 * 1024, 75 * 1024), 113);
        assert_eq!(released_mib(75 * 1024, 80 * 1024), 0);
        assert_eq!(released_mib(1024, 1000), 0);
    }
}
