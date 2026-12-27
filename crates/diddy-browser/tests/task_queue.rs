//! In which order the browser runs GPUI's tasks: the rules `vendor/gpui_platform_web` adds to
//! GPUI's. That crate is not part of the workspace, so its own tests do not run.
#![cfg(not(target_family = "wasm"))]

use std::time::Duration;

use gpui_platform_web::task_queue::{Lane, TURN, TaskQueue};

/// One turn in which every task takes `cost`; `run` may queue more.
fn turn<T>(queue: &mut TaskQueue<T>, cost: Duration, mut run: impl FnMut(&mut TaskQueue<T>, T)) {
    queue.begin_turn();
    let mut elapsed = Duration::ZERO;
    while let Some(task) = queue.next_task(elapsed) {
        run(queue, task);
        elapsed += cost;
    }
}

#[test]
fn a_higher_lane_goes_first_and_a_lane_keeps_its_order() {
    let mut queue = TaskQueue::new();
    for (lane, task) in [
        (Lane::Low, "low 1"),
        (Lane::Medium, "medium 1"),
        (Lane::High, "high 1"),
        (Lane::Low, "low 2"),
        (Lane::High, "high 2"),
        (Lane::Medium, "medium 2"),
    ] {
        queue.push(lane, task);
    }
    let mut ran = Vec::new();
    turn(&mut queue, Duration::ZERO, |_, task| ran.push(task));
    assert_eq!(
        ran,
        ["high 1", "high 2", "medium 1", "medium 2", "low 1", "low 2"]
    );
}

#[test]
fn busy_lanes_never_stop_a_lower_one() {
    let mut queue = TaskQueue::new();
    for lane in [Lane::High, Lane::Medium, Lane::Low] {
        queue.push(lane, lane);
    }
    let mut ran = Vec::new();
    // Every task queues its successor, so no lane ever runs dry.
    while ran.len() < 100 {
        turn(&mut queue, TURN / 4, |queue, lane| {
            queue.push(lane, lane);
            ran.push(lane);
        });
    }
    for ten in ran.as_chunks::<10>().0 {
        let count = |lane: Lane| ten.iter().filter(|ran| **ran == lane).count();
        assert_eq!(
            [Lane::High, Lane::Medium, Lane::Low].map(count),
            [6, 3, 1],
            "{ten:?}"
        );
    }
}

#[test]
fn a_chain_of_short_tasks_runs_in_one_turn() {
    let mut queue = TaskQueue::new();
    queue.push(Lane::Medium, 50);
    assert!(queue.claim_turn());
    let mut ran = 0;
    turn(&mut queue, TURN / 100, |queue, left| {
        ran += 1;
        if left > 1 {
            queue.push(Lane::Medium, left - 1);
        }
    });
    assert_eq!(ran, 50);
    assert!(!queue.claim_turn());
}

#[test]
fn a_turn_ends_on_time_and_the_rest_gets_another() {
    let mut queue = TaskQueue::new();
    for task in 0..5 {
        queue.push(Lane::Medium, task);
    }
    let mut ran = Vec::new();
    turn(&mut queue, TURN / 2, |_, task| ran.push(task));
    assert_eq!(ran, [0, 1]);
    assert!(queue.claim_turn());
    // One long task uses up the turn but is not kept from running.
    turn(&mut queue, TURN * 20, |_, task| ran.push(task));
    assert_eq!(ran, [0, 1, 2]);
    assert!(queue.claim_turn());
    turn(&mut queue, Duration::ZERO, |_, task| ran.push(task));
    assert_eq!(ran, [0, 1, 2, 3, 4]);
    assert!(!queue.claim_turn());
}

#[test]
fn one_turn_at_a_time_is_on_its_way() {
    let mut queue = TaskQueue::new();
    assert!(!queue.claim_turn(), "nothing to run");
    queue.push(Lane::Low, ());
    assert!(queue.claim_turn());
    queue.push(Lane::High, ());
    assert!(!queue.claim_turn());

    // A task that queues another and then panics never reaches the end of its turn. The other one
    // still gets its own.
    queue.begin_turn();
    assert!(queue.next_task(Duration::ZERO).is_some());
    queue.push(Lane::High, ());
    assert!(queue.claim_turn());
    assert!(!queue.claim_turn());
}
