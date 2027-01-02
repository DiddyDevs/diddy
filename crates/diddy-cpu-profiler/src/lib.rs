//! A sampling CPU profiler inside the process, for machines where `perf` may not run.
//!
//! The kernel sends `SIGPROF` to a thread whenever it has used another millisecond of processor
//! time. The handler follows the frame pointers of that thread and notes the addresses; nothing is
//! looked up here. `scripts/perf/flame.py` turns the file into stacks with
//! names and a flame graph. Time spent waiting is not in it, only work.
//!
//! The program needs frame pointers (`-C force-frame-pointers=yes`) and, for names, its symbols.
//! See "Profiling" in `crates/diddy/TEST_CONTROL.md`.

#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

mod linux;

pub use linux::{Summary, monotonic_us, start, stop};
