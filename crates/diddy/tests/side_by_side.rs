//! How the renderer makes its pipelines at once: what `vendor/gpui_renderer_wgpu` adds to GPUI.
//! That crate is not part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

#[path = "../../../vendor/gpui_renderer_wgpu/src/side_by_side.rs"]
mod side_by_side;

use std::sync::Barrier;

use side_by_side::{Job, run_all};

#[test]
fn the_results_are_in_the_order_of_the_jobs() {
    let first = || {
        // The others are done before.
        std::thread::sleep(std::time::Duration::from_millis(20));
        1
    };
    let (second, third) = (|| 2, || 3);
    let jobs: [Job<'_, i32>; 3] = [&first, &second, &third];
    for threads in [false, true] {
        assert_eq!(run_all(threads, &jobs), [1, 2, 3]);
        assert!(run_all(threads, &jobs[..0]).is_empty());
    }
}

#[test]
fn the_jobs_run_at_the_same_time() {
    // None gets past it before the other is there.
    let both = Barrier::new(2);
    let job = || {
        both.wait();
    };
    assert_eq!(run_all(true, &[&job, &job]).len(), 2);
}
