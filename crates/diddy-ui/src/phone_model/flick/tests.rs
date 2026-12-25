use super::*;

const BOTH: Beside = Beside {
    previous: true,
    next: true,
};
const SCREEN_SIZE: Pair = (400., 800.);

fn flick() -> Flick {
    let mut flick = Flick::default();
    flick.set_stage(Stage {
        screen: SCREEN_SIZE,
        picture: (400., 300.),
        zooms: true,
    });
    flick.frame(Instant::now(), true);
    flick
}

/// A finger that goes by `by` in ten steps of 10 ms, and whether it rests before it lifts.
fn finger(flick: &mut Flick, by: Pair, rests: bool, beside: Beside) -> Option<Did> {
    let mut now = Instant::now();
    flick.touch(TouchPhase::Started, (0., 0.), beside, now);
    for step in 1..=10_u8 {
        now += Duration::from_millis(10);
        let share = f32::from(step) / 10.;
        flick.touch(TouchPhase::Moved, (by.0 * share, by.1 * share), beside, now);
    }
    if rests {
        now += Duration::from_millis(200);
    }
    flick.touch(TouchPhase::Ended, by, beside, now)
}

fn at_rest(flick: &mut Flick) -> Place {
    flick.frame(Instant::now(), true)
}

fn close(left: Pair, right: Pair) -> bool {
    (left.0 - right.0).abs() < 0.01 && (left.1 - right.1).abs() < 0.01
}

#[test]
fn a_throw_or_a_long_way_aside_shows_the_picture_there() {
    let did = |by, rests| finger(&mut flick(), by, rests, BOTH);
    assert_eq!(did((-90., 5.), false), Some(Did::Next));
    assert_eq!(did((90., 5.), false), Some(Did::Previous));
    assert_eq!(did((-190., 5.), true), Some(Did::Next));
    assert_eq!(did((-90., 5.), true), None);
}

#[test]
fn the_next_picture_goes_on_from_where_the_finger_let_it_in() {
    let mut flick = flick();
    finger(&mut flick, (-220., 0.), true, BOTH);
    let place = flick.frame(Instant::now(), false);
    // The finger moved ten steps of 22, of which the first only decided the way.
    assert!(
        (place.aside - (1. - 198. / 420.)).abs() < 0.001,
        "{place:?}"
    );
    assert!(place.moving);
    // The one that leaves is beside it, a gap away.
    let (forward, before) = beside(&place).expect("two pictures");
    assert!(!forward);
    assert!((before.aside + 198. / 420.).abs() < 0.001);
    assert_eq!(at_rest(&mut flick).aside, 0.);
}

#[test]
fn a_second_swipe_need_not_wait_for_the_first_picture() {
    let mut flick = flick();
    assert_eq!(finger(&mut flick, (-90., 0.), false, BOTH), Some(Did::Next));
    flick.frame(Instant::now(), false);
    assert_eq!(
        finger(&mut flick, (-390., 0.), false, BOTH),
        Some(Did::Next)
    );
}

#[test]
fn at_the_last_picture_it_gives_way_a_little_and_comes_back() {
    let last = Beside {
        next: false,
        ..BOTH
    };
    let mut flick = flick();
    let now = Instant::now();
    flick.touch(TouchPhase::Started, (0., 0.), last, now);
    flick.touch(TouchPhase::Moved, (-20., 0.), last, now);
    flick.touch(TouchPhase::Moved, (-220., 0.), last, now);
    let place = flick.frame(now, false);
    assert!((place.aside + 200. * STUBBORN / 420.).abs() < 0.001);
    assert_eq!(flick.touch(TouchPhase::Ended, (-220., 0.), last, now), None);
    assert_eq!(at_rest(&mut flick).aside, 0.);
}

#[test]
fn down_it_is_put_away_and_up_it_stays() {
    let leaves = |by, rests| {
        let mut flick = flick();
        finger(&mut flick, by, rests, BOTH);
        at_rest(&mut flick);
        let left = flick.has_left();
        // It says so once.
        assert!(!flick.has_left());
        left
    };
    assert!(leaves((5., 200.), true));
    assert!(leaves((5., 90.), false));
    assert!(!leaves((5., 90.), true));
    assert!(!leaves((5., -300.), false));
}

#[test]
fn the_first_step_decides_the_way() {
    let mut flick = flick();
    let now = Instant::now();
    flick.touch(TouchPhase::Started, (0., 0.), BOTH, now);
    flick.touch(TouchPhase::Moved, (-10., 2.), BOTH, now);
    flick.touch(TouchPhase::Moved, (-31., 300.), BOTH, now);
    let place = flick.frame(now, false);
    assert_eq!(place.pulled, (0., 0.));
    assert!((place.aside + 21. / 420.).abs() < 0.001);
}

#[test]
fn what_is_pulled_down_follows_the_finger_both_ways() {
    let mut flick = flick();
    let now = Instant::now();
    flick.touch(TouchPhase::Started, (0., 0.), BOTH, now);
    flick.touch(TouchPhase::Moved, (0., 10.), BOTH, now);
    flick.touch(TouchPhase::Moved, (60., 110.), BOTH, now);
    assert!(close(flick.frame(now, false).pulled, (60., 100.)));
}

#[test]
fn a_finger_that_hardly_moves_taps() {
    let mut flick = flick();
    let did = finger(&mut flick, (4., -5.), false, BOTH);
    assert_eq!(did, Some(Did::Tap));
    let tap = flick.tapped((0., 0.)).expect("it waits");
    assert!(flick.bars_show());
    flick.tap_over(tap);
    assert!(!flick.bars_show());
    // Once.
    flick.tap_over(tap);
    assert!(!flick.bars_show());
}

#[test]
fn two_taps_zoom_to_where_they_were_and_back_and_leave_the_bars_alone() {
    let mut flick = flick();
    let first = flick.tapped((-50., 30.)).expect("it waits");
    assert_eq!(flick.tapped((-48., 30.)), None);
    flick.tap_over(first);
    assert!(flick.bars_show());
    let place = at_rest(&mut flick);
    // The picture is 400x300 on 400x800: it fills the height.
    assert!((place.zoom - 8. / 3.).abs() < 0.001);
    assert!(close(place.pan, (80., 0.)), "{place:?}");
    flick.tapped((0., 0.));
    flick.tapped((0., 0.));
    let place = at_rest(&mut flick);
    assert_eq!((place.zoom, place.pan), (1., (0., 0.)));
}

#[test]
fn two_taps_far_apart_are_two_taps() {
    let mut flick = flick();
    let first = flick.tapped((-150., 0.)).expect("it waits");
    let second = flick.tapped((150., 0.)).expect("it waits");
    assert!(!flick.bars_show());
    flick.tap_over(first);
    assert!(!flick.bars_show());
    flick.tap_over(second);
    assert!(flick.bars_show());
    assert_eq!(flick.zoom(), 1.);
}

#[test]
fn a_video_does_not_zoom_and_its_taps_do_not_wait() {
    let mut flick = Flick::default();
    flick.set_stage(Stage {
        screen: SCREEN_SIZE,
        picture: (400., 300.),
        zooms: false,
    });
    assert_eq!(flick.tapped((0., 0.)), None);
    assert!(!flick.bars_show());
    flick.pinch(TouchPhase::Started, 2., (0., 0.));
    assert_eq!(flick.zoom(), 1.);
}

#[test]
fn what_is_between_two_fingers_stays_there() {
    let mut flick = flick();
    let at = (50., -20.);
    flick.pinch(TouchPhase::Started, 1., at);
    flick.pinch(TouchPhase::Moved, 2., at);
    let place = flick.frame(Instant::now(), false);
    assert_eq!(place.zoom, 2.);
    // The point that was at `at` still is: at = pan + point * zoom.
    assert!(close(place.pan, (-50., 20.)), "{place:?}");
    // Both fingers move on: so does the picture.
    flick.pinch(TouchPhase::Moved, 1., (70., -20.));
    assert!(close(flick.frame(Instant::now(), false).pan, (-30., 20.)));
    // One finger was lifted, so the middle jumps to the other: the picture does not.
    flick.pinch(TouchPhase::Moved, 1., (190., 100.));
    assert!(close(flick.frame(Instant::now(), false).pan, (-30., 20.)));
}

#[test]
fn a_picture_that_is_pinched_too_far_gives_way_and_comes_back() {
    let mut flick = flick();
    flick.pinch(TouchPhase::Started, 1., (0., 0.));
    flick.pinch(TouchPhase::Moved, 0.5, (0., 0.));
    let small = flick.frame(Instant::now(), false).zoom;
    assert!((0.7..1.).contains(&small), "{small}");
    flick.pinch(TouchPhase::Ended, 1., (0., 0.));
    assert_eq!(at_rest(&mut flick).zoom, 1.);
    flick.pinch(TouchPhase::Started, 1., (0., 0.));
    flick.pinch(TouchPhase::Moved, 10., (0., 0.));
    let large = flick.frame(Instant::now(), false).zoom;
    assert!(large > ZOOM_MAX && large < 10., "{large}");
    flick.pinch(TouchPhase::Ended, 1., (0., 0.));
    assert_eq!(at_rest(&mut flick).zoom, ZOOM_MAX);
}

#[test]
fn a_second_pinch_begins_where_the_first_one_was_caught() {
    let mut flick = flick();
    flick.pinch(TouchPhase::Started, 0.5, (0., 0.));
    let before = flick.frame(Instant::now(), false).zoom;
    flick.pinch(TouchPhase::Ended, 1., (0., 0.));
    flick.pinch(TouchPhase::Started, 1., (0., 0.));
    let after = flick.frame(Instant::now(), false).zoom;
    assert!((before - after).abs() < 0.001, "{before} {after}");
}

fn zoomed(zoom: f32) -> Flick {
    let mut flick = flick();
    flick.pinch(TouchPhase::Started, zoom, (0., 0.));
    flick.pinch(TouchPhase::Ended, 1., (0., 0.));
    at_rest(&mut flick);
    flick
}

#[test]
fn a_zoomed_picture_is_moved_in_both_directions_and_not_put_away() {
    let mut flick = zoomed(4.);
    // 1600x1200 on 400x800: 600 to each side, 200 up and down.
    finger(&mut flick, (-110., 110.), true, BOTH);
    let place = at_rest(&mut flick);
    assert!(close(place.pan, (-99., 99.)), "{place:?}");
    finger(&mut flick, (0., 440.), true, BOTH);
    let place = at_rest(&mut flick);
    assert!(close(place.pan, (-99., 200.)), "{place:?}");
    assert!(!flick.is_leaving());
}

#[test]
fn a_zoomed_picture_that_is_thrown_goes_on_and_stops_at_its_edge() {
    let rest = |by: f32| {
        let mut flick = zoomed(4.);
        finger(&mut flick, (by, 0.), false, BOTH);
        at_rest(&mut flick).pan.0
    };
    // 100 in 100 ms: 1000 a second, which is worth half of that.
    let far = rest(100.);
    assert!((500. ..600.).contains(&far), "{far}");
    assert_eq!(rest(300.).round(), 600.);
}

#[test]
fn a_finger_that_catches_a_zoom_does_not_leave_it_half_way() {
    for by in [(0., 0.), (-60., 20.)] {
        let mut flick = flick();
        flick.tapped((0., 0.));
        flick.tapped((0., 0.));
        let mut now = Instant::now();
        for _ in 0..4 {
            flick.frame(now, false);
            now += Duration::from_millis(16);
        }
        let caught = flick.frame(now, false).zoom;
        assert!(caught > 1.1 && caught < 2.5, "{caught}");
        finger(&mut flick, by, true, BOTH);
        let place = at_rest(&mut flick);
        assert!((place.zoom - 8. / 3.).abs() < 0.001, "{place:?}");
    }
}

#[test]
fn a_thrown_picture_slows_down_evenly() {
    // With room it is the plain decay of a list on iOS.
    assert_eq!(coasts(0., 0., 1000., 5000.), (500., COAST));
    // Less room: harder, so that it is still at the edge when it gets there.
    assert_eq!(coasts(0., 0., 1000., 100.), (100., 10.));
    // Past the edge the spring brings it back.
    assert_eq!(coasts(120., 100., 0., 100.), (100., SCREEN));
    assert_eq!(coasts(100., 100., 1000., 100.), (100., SCREEN));
}

#[test]
fn a_picture_without_a_thumbnail_fades_and_one_with_flies() {
    let place = Place {
        open: 0.,
        aside: 0.,
        pulled: (0., 0.),
        zoom: 1.,
        pan: (0., 0.),
        bars: 1.,
        moving: true,
    };
    let size = (400., 300.);
    let thumbnail = Frame {
        left: 60.,
        top: 500.,
        width: 200.,
        height: 150.,
    };
    let from = drawn(&place, size, SCREEN_SIZE, Some((thumbnail, 12.)));
    assert_eq!(
        (from.frame, from.radius, from.opacity),
        (thumbnail, 12., 1.)
    );
    assert_eq!(drawn(&place, size, SCREEN_SIZE, None).opacity, 0.);
    assert_eq!(backdrop(&place, SCREEN_SIZE), 0.);
    assert_eq!(bars_opacity(&place, SCREEN_SIZE), 0.);
    let open = Place { open: 1., ..place };
    let there = Frame {
        left: 0.,
        top: 250.,
        width: 400.,
        height: 300.,
    };
    // The header covers the upper third of the thumbnail.
    let seen = Frame {
        top: 550.,
        height: 100.,
        ..thumbnail
    };
    assert_eq!(showing(&place, Some(seen), SCREEN_SIZE), seen);
    let whole = showing(&open, Some(seen), SCREEN_SIZE);
    assert_eq!((whole.left, whole.top), (0., 0.));
    assert_eq!((whole.width, whole.height), SCREEN_SIZE);
    assert_eq!(showing(&place, None, SCREEN_SIZE), whole);
    for from in [None, Some((thumbnail, 12.))] {
        let there_now = drawn(&open, size, SCREEN_SIZE, from);
        assert_eq!(
            (there_now.frame, there_now.radius, there_now.opacity),
            (there, 0., 1.)
        );
    }
    assert_eq!(backdrop(&open, SCREEN_SIZE), 1.);
    assert_eq!(bars_opacity(&open, SCREEN_SIZE), 1.);
    // Pulled down it gets smaller, and the room shows behind it.
    let pulled = Place {
        pulled: (0., 200.),
        ..open
    };
    assert!(drawn(&pulled, size, SCREEN_SIZE, None).frame.width < 400.);
    assert!(backdrop(&pulled, SCREEN_SIZE) < 0.6);
    assert_eq!(bars_opacity(&pulled, SCREEN_SIZE), 0.);
}

#[test]
fn a_double_tap_fills_the_screen() {
    let screen = (393., 852.);
    assert!((double_tap_zoom((393., 295.), screen) - 852. / 295.).abs() < 0.001);
    // One that nearly does already gets twice as large, a panorama not without end.
    assert_eq!(double_tap_zoom((393., 852.), screen), 2.);
    assert_eq!(double_tap_zoom((393., 44.), screen), ZOOM_MAX);
}
