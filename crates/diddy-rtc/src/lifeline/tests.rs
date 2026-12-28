use super::*;

fn at(seconds: u64) -> Now {
    Now {
        running: Duration::from_secs(seconds),
        wall_ms: 1_000_000 + seconds * 1000,
    }
}

fn unreachable() -> Failure {
    Failure::Unreachable(String::new())
}

fn sent(event_id: &str) -> Result<Reply, Failure> {
    Ok(Reply::Sent {
        event_id: event_id.to_owned(),
    })
}

fn scheduled(delay_id: &str) -> Result<Reply, Failure> {
    Ok(Reply::Scheduled {
        delay_id: delay_id.to_owned(),
    })
}

/// The only step there is.
fn only(steps: Vec<(Ask, LifelineStep)>) -> (Ask, LifelineStep) {
    let [step] = steps.try_into().expect("one step");
    step
}

fn schedule(after: u64) -> LifelineStep {
    LifelineStep::Schedule {
        after: Duration::from_secs(after),
    }
}

fn restart() -> LifelineStep {
    LifelineStep::Restart {
        delay_id: "delay".to_owned(),
    }
}

fn member(event_id: &str, joined_at_ms: u64) -> Member {
    Member {
        id: "me".to_owned(),
        user_id: "@me:example.org".to_owned(),
        device_id: Some("PHONE".to_owned()),
        format: Format::State,
        event_id: event_id.to_owned(),
        slot_id: String::new(),
        joined_at_ms,
        expires_at_ms: None,
        transports: Vec::new(),
        intent: None,
        key_type: "",
    }
}

/// In the call since second 0, and seen there.
fn in_call(format: Format) -> Lifeline {
    let mut lifeline = Lifeline::new(format, at(0));
    let (ask, _) = only(lifeline.time(at(0)));
    let (ask, step) = only(lifeline.answer(ask, scheduled("delay"), at(0)));
    assert!(matches!(step, LifelineStep::Join { .. }));
    let (ask, step) = only(lifeline.answer(ask, sent("$join"), at(0)));
    assert_eq!(step, restart());
    assert_eq!(lifeline.answer(ask, Ok(Reply::Done), at(0)), []);
    let ours = member("$join", at(0).wall_ms);
    assert_eq!(lifeline.room(Some(&ours), at(0)), []);
    lifeline
}

/// Lets time pass until `until`, with every restart answered. All other steps, and when.
fn run(lifeline: &mut Lifeline, until: u64) -> Vec<(u64, LifelineStep)> {
    let mut others = Vec::new();
    while let Some(next) = lifeline.next_change().map(|next| next.as_secs())
        && next <= until
    {
        let mut steps = lifeline.time(at(next));
        while let Some((ask, step)) = steps.pop() {
            let answer = match &step {
                LifelineStep::Join { .. } => sent("$again"),
                _ => Ok(Reply::Done),
            };
            steps.extend(lifeline.answer(ask, answer, at(next)));
            if step != restart() {
                others.push((next, step));
            }
        }
        if lifeline.event_id() == Some("$again") {
            let ours = member("$again", at(0).wall_ms);
            steps.extend(lifeline.room(Some(&ours), at(next)));
        }
    }
    others
}

fn join(created_at_ms: Option<u64>, lasts: u64) -> LifelineStep {
    LifelineStep::Join {
        created_at_ms,
        lasts: Duration::from_secs(lasts),
    }
}

#[test]
fn a_state_membership_is_refreshed_hourly_and_ends_later_each_time() {
    let mut lifeline = in_call(Format::State);
    const HOUR: u64 = 3600;
    let created = Some(at(0).wall_ms);
    assert_eq!(
        run(&mut lifeline, 2 * HOUR + 60),
        [
            (HOUR, join(created, 5 * HOUR)),
            (2 * HOUR, join(created, 6 * HOUR)),
        ]
    );
}

#[test]
fn a_sticky_membership_is_refreshed_long_before_it_ends() {
    let mut lifeline = in_call(Format::Sticky);
    assert_eq!(
        run(&mut lifeline, 50 * 60),
        [(45 * 60, join(None, 60 * 60))]
    );
}

#[test]
fn without_delayed_events_a_membership_is_short_and_refreshed_often() {
    for failure in [
        Failure::Unsupported,
        Failure::Forbidden(String::new()),
        Failure::Refused(String::new()),
    ] {
        let mut lifeline = Lifeline::new(Format::State, at(0));
        let (ask, _) = only(lifeline.time(at(0)));
        let (ask, step) = only(lifeline.answer(ask, Err(failure), at(0)));
        assert_eq!(step, join(None, 300));
        assert_eq!(lifeline.answer(ask, sent("$join"), at(0)), []);
        lifeline.room(Some(&member("$join", at(0).wall_ms)), at(0));
        let created = Some(at(0).wall_ms);
        assert_eq!(run(&mut lifeline, 130), [(120, join(created, 420))]);
    }
}

#[test]
fn we_join_although_the_leave_cannot_be_scheduled_for_now() {
    let mut lifeline = Lifeline::new(Format::Sticky, at(0));
    let (ask, _) = only(lifeline.time(at(0)));
    let (_, step) = only(lifeline.answer(ask, Err(unreachable()), at(0)));
    assert_eq!(step, join(None, 300));
    assert_eq!(only(lifeline.time(at(1))).1, schedule(30));
}

#[test]
fn a_delay_that_is_too_long_becomes_shorter() {
    let mut lifeline = Lifeline::new(Format::State, at(0));
    let (ask, step) = only(lifeline.time(at(0)));
    assert_eq!(step, schedule(30));
    let most = Some(Duration::from_secs(20));
    let (ask, step) = only(lifeline.answer(ask, Err(Failure::TooLong { most }), at(0)));
    assert_eq!(step, schedule(20));
    let too_long = || Err(Failure::TooLong { most: None });
    let (ask, step) = only(lifeline.answer(ask, too_long(), at(0)));
    assert_eq!(step, schedule(10));
    // Five seconds would be over before we report again.
    let (_, step) = only(lifeline.answer(ask, too_long(), at(0)));
    assert_eq!(step, join(None, 300));
}

#[test]
fn a_lost_leave_is_replaced_and_a_sent_one_makes_us_join_again() {
    let mut lifeline = in_call(Format::State);
    let (ask, step) = only(lifeline.time(at(5)));
    assert_eq!(step, restart());
    assert_eq!(
        only(lifeline.answer(ask, Err(Failure::Gone), at(5))).1,
        schedule(30)
    );

    let mut lifeline = in_call(Format::State);
    let (ask, _) = only(lifeline.time(at(5)));
    let (ask, step) = only(lifeline.answer(ask, Err(Failure::Gone), at(40)));
    assert_eq!(step, schedule(30));
    let (_, step) = only(lifeline.answer(ask, scheduled("new"), at(40)));
    assert_eq!(step, join(None, 4 * 3600));
}

#[test]
fn sleep_is_noticed_by_the_wall_clock() {
    let mut lifeline = in_call(Format::State);
    let (ask, _) = only(lifeline.time(at(5)));
    let woken = Now {
        running: Duration::from_secs(6),
        wall_ms: at(3600).wall_ms,
    };
    let (ask, _) = only(lifeline.answer(ask, Err(Failure::Gone), woken));
    let (_, step) = only(lifeline.answer(ask, scheduled("new"), woken));
    assert_eq!(step, join(None, 4 * 3600));
}

#[test]
fn a_membership_that_vanished_is_sent_again() {
    let mut lifeline = in_call(Format::State);
    let (ask, step) = only(lifeline.room(None, at(20)));
    assert_eq!(step, restart());
    let (_, step) = only(lifeline.answer(ask, Ok(Reply::Done), at(20)));
    assert_eq!(step, join(None, 4 * 3600));
}

#[test]
fn a_membership_left_over_from_a_crash_is_not_ours() {
    let mut lifeline = Lifeline::new(Format::State, at(0));
    let (ask, _) = only(lifeline.room(Some(&member("$old", 5)), at(0)));
    let (ask, _) = only(lifeline.answer(ask, scheduled("delay"), at(0)));
    lifeline.room(Some(&member("$old", 5)), at(0));
    let (ask, _) = only(lifeline.answer(ask, sent("$join"), at(0)));
    lifeline.answer(ask, Ok(Reply::Done), at(0));
    // The end of the old one is not the end of ours.
    assert_eq!(lifeline.room(None, at(1)), []);
}

#[test]
fn changes_shortly_after_one_another_become_one_event() {
    let mut lifeline = in_call(Format::Sticky);
    assert_eq!(lifeline.changed(at(1)), []);
    assert_eq!(lifeline.changed(at(2)), []);
    assert_eq!(run(&mut lifeline, 60), [(3, join(None, 60 * 60))]);
}

#[test]
fn a_leave_that_newcomers_can_read_replaces_the_old_one() {
    let mut lifeline = in_call(Format::Sticky);
    assert_eq!(lifeline.renew(at(1)), []);
    let (ask, step) = only(lifeline.time(at(3)));
    assert_eq!(step, schedule(30));
    let (_, step) = only(lifeline.answer(ask, scheduled("new"), at(3)));
    let delay_id = "delay".to_owned();
    assert_eq!(step, LifelineStep::Cancel { delay_id });
}

#[test]
fn leaving_sends_the_delayed_leave_or_else_the_event_itself() {
    let mut lifeline = in_call(Format::State);
    let (ask, step) = only(lifeline.leave(at(7)));
    let delay_id = "delay".to_owned();
    assert_eq!(
        step,
        LifelineStep::SendNow {
            delay_id: delay_id.clone()
        }
    );
    let mut works = lifeline.clone();
    assert_eq!(works.answer(ask, Ok(Reply::Done), at(7)), []);
    assert!(works.is_over());

    let (ask, step) = only(lifeline.answer(ask, Err(unreachable()), at(7)));
    assert_eq!(step, LifelineStep::Leave);
    let (ask, step) = only(lifeline.answer(ask, sent("$leave"), at(7)));
    assert_eq!(step, LifelineStep::Cancel { delay_id });
    lifeline.answer(ask, Err(Failure::Gone), at(7));
    assert!(lifeline.is_over());
}

#[test]
fn leaving_waits_for_the_join_but_not_forever() {
    let mut lifeline = Lifeline::new(Format::State, at(0));
    let (ask, _) = only(lifeline.time(at(0)));
    let (ask, _) = only(lifeline.answer(ask, scheduled("delay"), at(0)));
    assert_eq!(lifeline.leave(at(1)), []);
    assert!(!lifeline.is_over());
    let mut hangs = lifeline.clone();
    let (_, step) = only(lifeline.answer(ask, Err(unreachable()), at(2)));
    assert!(matches!(step, LifelineStep::SendNow { .. }));
    assert_eq!(hangs.next_change(), Some(Duration::from_secs(46)));
    assert_eq!(hangs.time(at(46)), []);
    assert!(hangs.is_over());
}

#[test]
fn leaving_before_we_joined_sends_no_leave() {
    let mut lifeline = Lifeline::new(Format::State, at(0));
    let (ask, _) = only(lifeline.time(at(0)));
    assert_eq!(lifeline.leave(at(0)), []);
    let (ask, step) = only(lifeline.answer(ask, scheduled("delay"), at(1)));
    let delay_id = "delay".to_owned();
    assert_eq!(step, LifelineStep::Cancel { delay_id });
    lifeline.answer(ask, Ok(Reply::Done), at(1));
    assert!(lifeline.is_over());
}

#[test]
fn a_room_that_does_not_let_us_in_is_reported() {
    let mut lifeline = Lifeline::new(Format::State, at(0));
    let (ask, _) = only(lifeline.time(at(0)));
    let (ask, _) = only(lifeline.answer(ask, scheduled("delay"), at(0)));
    let refused = Err(Failure::Forbidden(String::new()));
    let (_, step) = only(lifeline.answer(ask, refused, at(0)));
    assert!(lifeline.is_refused());
    assert!(matches!(step, LifelineStep::Cancel { .. }));
}

#[test]
fn tries_come_further_and_further_apart() {
    let seconds = |failures| pause(failures, None).as_secs();
    assert_eq!(
        [1, 2, 3, 4, 5, 6, 60].map(seconds),
        [1, 2, 4, 8, 16, 30, 30]
    );
    let limited = Failure::Limited(Some(Duration::from_secs(7)));
    assert_eq!(pause(1, Some(&limited)).as_secs(), 7);
    let absurd = Failure::Limited(Some(Duration::MAX));
    assert_eq!(pause(1, Some(&absurd)).as_secs(), 600);
}
