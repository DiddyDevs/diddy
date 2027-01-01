//! The order in which `vendor/gpui_platform_web` runs GPUI's tasks in the browser. That crate is not
//! part of the workspace, so its own tests do not run.
#![cfg(not(target_family = "wasm"))]

use gpui_platform_web::task_queue::{Level, PATIENCE, TaskQueue};

fn drain<T>(queue: &mut TaskQueue<T>) -> Vec<T> {
    std::iter::from_fn(|| queue.pop()).collect()
}

#[test]
fn tasks_of_one_priority_run_in_their_order() {
    let mut queue = TaskQueue::new();
    for task in 0..5 {
        queue.push(Level::Medium, task);
    }
    assert_eq!(drain(&mut queue), [0, 1, 2, 3, 4]);
    assert_eq!(queue.pop(), None);
}

#[test]
fn higher_priorities_run_first() {
    let mut queue = TaskQueue::new();
    queue.push(Level::Low, "low");
    queue.push(Level::Medium, "medium");
    queue.push(Level::High, "high");
    assert_eq!(drain(&mut queue), ["high", "medium", "low"]);
}

/// Runs `tasks` tasks while each level in `endless` gets a new one as soon as one of it ran.
fn run(endless: &[Level], tasks: usize) -> Vec<Level> {
    let mut queue = TaskQueue::new();
    for &level in endless {
        queue.push(level, level);
    }
    (0..tasks)
        .map(|_| {
            let level = queue.pop().expect("there is always one");
            queue.push(level, level);
            level
        })
        .collect()
}

#[test]
fn a_low_task_gets_its_turn_among_endless_high_ones() {
    let ran = run(&[Level::High, Level::Low], 3 * (PATIENCE + 1));
    for turn in ran.chunks(PATIENCE + 1) {
        assert_eq!(turn[..PATIENCE], [Level::High; PATIENCE]);
        assert_eq!(turn[PATIENCE], Level::Low);
    }
}

#[test]
fn no_priority_waits_for_ever_between_two_others() {
    let ran = run(&[Level::High, Level::Medium, Level::Low], 100);
    for level in [Level::Medium, Level::Low] {
        let turns: Vec<usize> = (0..ran.len()).filter(|&at| ran[at] == level).collect();
        assert!(turns.len() > 5, "{level:?}: {turns:?}");
        // At most its patience in higher tasks, and two of the low level beside them.
        assert!(
            turns.windows(2).all(|two| two[1] - two[0] <= PATIENCE + 3),
            "{level:?}: {turns:?}"
        );
    }
}

#[test]
fn tasks_that_did_not_wait_do_not_count() {
    let mut queue = TaskQueue::new();
    for task in 0..PATIENCE {
        queue.push(Level::High, task);
    }
    assert_eq!(drain(&mut queue).len(), PATIENCE);
    // The low task came after them, so the next high one still goes first.
    queue.push(Level::Low, 100);
    queue.push(Level::High, 101);
    assert_eq!(drain(&mut queue), [101, 100]);
}
