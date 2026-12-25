//! A picture that fills the screen of a phone, under the fingers: aside it makes room for the
//! next one, down it is put away, two fingers or a double tap zoom it, and a zoomed one is moved
//! about. It comes from its thumbnail and goes back there.
//!
//! Whichever way a finger takes first is the way of the whole touch. A second finger ends it.

use gpui::TouchPhase;
use web_time::{Duration, Instant};

use super::glide::{Glide, SCREEN, Speed};
use crate::media_model::{ZOOM_MAX, is_fitted, within_edges};

/// The black between two pictures.
pub const GAP: f32 = 20.;

/// How long a tap waits for a second one, which would make it a double tap.
pub const SECOND_TAP: Duration = Duration::from_millis(250);

/// How far apart the two taps can be.
const SAME_PLACE: f32 = 40.;

/// A finger that moved less than this is still a tap.
const SLOP: f32 = 8.;

/// Faster than this, in pixels per second, it goes where it was thrown.
const THROWN: f32 = 500.;

/// Let go of further than these shares of the screen it goes on as well.
const FAR_ASIDE: f32 = 0.4;
const FAR_DOWN: f32 = 0.18;

/// Further from its place than this share of the screen it is on its way.
const BETWEEN: f32 = 0.02;

/// How much it gives way where it has to come back from.
const STUBBORN: f32 = 0.3;

/// How fast a zoomed picture that was thrown slows down, per second: as whatever scrolls on iOS.
const COAST: f32 = 2.;

/// Two fingers do not move further between two events; one of them was lifted.
const JUMP: f32 = 60.;

pub type Pair = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    /// The next picture is the one on screen now; it is still coming in.
    Next,
    Previous,
    /// It was a tap: [`Flick::tapped`].
    Tap,
}

/// Which pictures there are beside this one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Beside {
    pub previous: bool,
    pub next: bool,
}

/// What the fingers work on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stage {
    pub screen: Pair,
    /// The size of the picture as it fits the screen.
    pub picture: Pair,
    /// Whether it can be zoomed, unlike a video.
    pub zooms: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Aside,
    Down,
    /// Moves a zoomed picture about.
    Pan,
}

#[derive(Clone, Debug)]
struct Touch {
    way: Option<Way>,
    /// Where the finger was when the way was decided, from where it began.
    since: Pair,
    /// Where what it moves was then, in pixels, as if nothing had held it back.
    from: Pair,
    speed: (Speed, Speed),
    /// It stopped something that was still moving, so it is no tap.
    caught: bool,
    /// The zoom the picture was on its way to, where it goes on once the finger is gone.
    zoom: f32,
}

#[derive(Clone, Debug)]
struct Pinch {
    /// The zoom the fingers ask for.
    zoom: f32,
    /// Between the fingers, from the middle of the screen.
    at: Pair,
}

#[derive(Clone, Debug)]
pub struct Flick {
    stage: Stage,
    /// 0 at the thumbnail, 1 on the screen.
    open: Glide,
    /// In shares of the way from one picture to the next.
    aside: Glide,
    /// In shares of the screen's width and height.
    pulled: (Glide, Glide),
    zoom: Glide,
    pan: (Glide, Glide),
    /// Whether the bars show.
    bars: Glide,
    touch: Option<Touch>,
    pinch: Option<Pinch>,
    /// A tap that waits for a second one, and where it was.
    tapped: Option<(u32, Pair)>,
    taps: u32,
    leaving: bool,
    left: bool,
}

/// Where the picture is in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub open: f32,
    pub aside: f32,
    /// How far it is pulled away, in pixels.
    pub pulled: Pair,
    pub zoom: f32,
    /// In pixels.
    pub pan: Pair,
    pub bars: f32,
    /// The next frame looks different.
    pub moving: bool,
}

impl Default for Flick {
    fn default() -> Self {
        let mut open = Glide::new(0., SCREEN);
        open.go(1.);
        let at = |at| Glide::new(at, SCREEN);
        Self {
            stage: Stage {
                screen: (1., 1.),
                picture: (1., 1.),
                zooms: true,
            },
            open,
            aside: at(0.),
            pulled: (at(0.), at(0.)),
            zoom: at(1.),
            pan: (at(0.), at(0.)),
            bars: at(1.),
            touch: None,
            pinch: None,
            tapped: None,
            taps: 0,
            leaving: false,
            left: false,
        }
    }
}

impl Flick {
    pub fn set_stage(&mut self, stage: Stage) {
        let stage = Stage {
            screen: (stage.screen.0.max(1.), stage.screen.1.max(1.)),
            ..stage
        };
        if self.stage == stage {
            return;
        }
        self.stage = stage;
        // The screen was turned, or the picture has another shape than its sender said.
        if self.touch.is_none() && self.pinch.is_none() && !self.leaving {
            self.settle();
        }
    }

    /// One finger, `moved` from where it began. What lifting it did.
    pub fn touch(
        &mut self,
        phase: TouchPhase,
        moved: Pair,
        beside: Beside,
        now: Instant,
    ) -> Option<Did> {
        match phase {
            TouchPhase::Started => {
                if !self.leaving && self.pinch.is_none() {
                    let zoom = self.zoom.goal();
                    self.touch = Some(Touch {
                        way: None,
                        since: (0., 0.),
                        from: (0., 0.),
                        speed: Default::default(),
                        caught: self.catch(),
                        zoom,
                    });
                }
                None
            }
            TouchPhase::Moved => {
                self.follow(moved, beside, now);
                None
            }
            TouchPhase::Cancelled => {
                if let Some(touch) = self.touch.take() {
                    self.stay(touch.zoom);
                }
                None
            }
            TouchPhase::Ended => {
                let touch = self.touch.take()?;
                self.zoom_on(touch.zoom);
                let speed = (touch.speed.0.at_release(now), touch.speed.1.at_release(now));
                match touch.way {
                    Some(Way::Aside) => self.let_go_aside(speed.0, beside),
                    Some(Way::Down) => {
                        let far = self.pulled.1.at() > FAR_DOWN;
                        let away = speed.1 > THROWN || (far && speed.1 >= 0.);
                        if away {
                            self.leave_with(speed);
                        } else {
                            self.settle();
                        }
                        None
                    }
                    Some(Way::Pan) => {
                        self.coast(speed);
                        None
                    }
                    None if touch.caught => {
                        self.settle();
                        None
                    }
                    None => Some(Did::Tap),
                }
            }
        }
    }

    /// A tap `at`, from the middle of the screen. One that may become a double tap waits: its
    /// number is for [`Flick::tap_over`] after [`SECOND_TAP`].
    pub fn tapped(&mut self, at: Pair) -> Option<u32> {
        if !self.stage.zooms {
            self.toggle_bars();
            return None;
        }
        match self.tapped.take() {
            Some((_, before)) if (at.0 - before.0).hypot(at.1 - before.1) < SAME_PLACE => {
                self.double_tap(at);
                None
            }
            // Two taps far apart are two taps.
            before => {
                if before.is_some() {
                    self.toggle_bars();
                }
                self.taps = self.taps.wrapping_add(1);
                self.tapped = Some((self.taps, at));
                Some(self.taps)
            }
        }
    }

    /// No second tap came after `tap`: it shows or hides the bars.
    pub fn tap_over(&mut self, tap: u32) {
        if self.tapped.take_if(|(waits, _)| *waits == tap).is_some() {
            self.toggle_bars();
        }
    }

    pub fn show_bars(&mut self, show: bool) {
        self.bars.go(if show { 1. } else { 0. });
    }

    /// Whether they show or are about to.
    pub fn bars_show(&self) -> bool {
        self.bars.goal() > 0.
    }

    fn toggle_bars(&mut self) {
        self.show_bars(!self.bars_show());
    }

    /// In to where the taps were, or back out.
    fn double_tap(&mut self, at: Pair) {
        if self.leaving {
            return;
        }
        if is_fitted(self.zoom.goal()) {
            let zoom = double_tap_zoom(self.stage.picture, self.stage.screen);
            let pan = around(1., (0., 0.), zoom, at);
            self.zoom_to(zoom, pan);
        } else {
            self.zoom_to(1., (0., 0.));
        }
    }

    /// Two fingers `at` from the middle of the screen, spread by `factor` since the last event.
    pub fn pinch(&mut self, phase: TouchPhase, factor: f32, at: Pair) {
        if self.leaving || !self.stage.zooms {
            return;
        }
        match phase {
            TouchPhase::Started => {
                self.touch = None;
                self.catch();
                self.aside.go(0.);
                self.pulled.0.go(0.);
                self.pulled.1.go(0.);
                let zoom = asked_zoom(self.zoom.at());
                self.pinch = Some(Pinch { zoom, at });
                self.spread(factor, at);
            }
            TouchPhase::Moved => self.spread(factor, at),
            // Where the fingers are now says nothing: one of them is already gone.
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if self.pinch.is_some() {
                    self.settle();
                    self.pinch = None;
                }
            }
        }
    }

    fn spread(&mut self, factor: f32, at: Pair) {
        let Some(pinch) = &mut self.pinch else {
            return;
        };
        pinch.zoom = (pinch.zoom * factor.max(0.)).clamp(0.05, ZOOM_MAX * 4.);
        let was = if (at.0 - pinch.at.0).hypot(at.1 - pinch.at.1) < JUMP {
            pinch.at
        } else {
            at
        };
        pinch.at = at;
        let zoom = shown_zoom(pinch.zoom);
        let pan = around(self.zoom.at(), self.pan_at(), zoom, was);
        self.zoom.put(zoom);
        self.put_pan((pan.0 + at.0 - was.0, pan.1 + at.1 - was.1));
    }

    /// Stops what moves under a finger. Whether anything did.
    fn catch(&mut self) -> bool {
        let glides = [
            &mut self.aside,
            &mut self.pulled.0,
            &mut self.pulled.1,
            &mut self.zoom,
            &mut self.pan.0,
            &mut self.pan.1,
        ];
        let mut caught = false;
        for glide in glides {
            caught |= glide.is_moving();
            glide.put(glide.at());
        }
        caught
    }

    fn follow(&mut self, moved: Pair, beside: Beside, now: Instant) {
        let Some(mut touch) = self.touch.take() else {
            return;
        };
        if touch.way.is_none() && (touch.caught || moved.0.hypot(moved.1) > SLOP) {
            touch.way = self.way(moved);
            touch.since = moved;
            touch.from = match touch.way {
                Some(Way::Aside) => (free(self.aside.at(), aside_room(beside)), 0.),
                Some(Way::Down) => {
                    let (x, y) = &self.pulled;
                    (x.at(), free(y.at(), DOWN_ROOM))
                }
                Some(Way::Pan) => {
                    let (at, most) = (self.pan_at(), self.most_pan(self.zoom.at()));
                    (free(at.0, sides(most.0)), free(at.1, sides(most.1)))
                }
                None => (0., 0.),
            };
        }
        if let Some(way) = touch.way {
            touch.speed.0.track(moved.0, now);
            touch.speed.1.track(moved.1, now);
            let by = (moved.0 - touch.since.0, moved.1 - touch.since.1);
            let screen = self.stage.screen;
            match way {
                Way::Aside => {
                    let at = touch.from.0 + by.0 / self.stride();
                    self.aside.put(held(at, aside_room(beside)));
                }
                Way::Down => {
                    self.pulled.0.put(touch.from.0 + by.0 / screen.0);
                    let down = touch.from.1 + by.1 / screen.1;
                    self.pulled.1.put(held(down, DOWN_ROOM));
                }
                Way::Pan => {
                    let most = self.most_pan(self.zoom.at());
                    self.put_pan((
                        held(touch.from.0 + by.0, sides(most.0)),
                        held(touch.from.1 + by.1, sides(most.1)),
                    ));
                }
            }
        }
        self.touch = Some(touch);
    }

    /// Where a finger that begins like this takes the picture. One that is between two places
    /// stays on its way.
    fn way(&self, (x, y): Pair) -> Option<Way> {
        if x == 0. && y == 0. {
            None
        } else if self.aside.at().abs() > BETWEEN {
            Some(Way::Aside)
        } else if self.pulled.1.at().abs() > BETWEEN {
            Some(Way::Down)
        } else if !is_fitted(self.zoom.at()) {
            Some(Way::Pan)
        } else if x.abs() > y.abs() {
            Some(Way::Aside)
        } else {
            Some(Way::Down)
        }
    }

    fn let_go_aside(&mut self, speed: f32, beside: Beside) -> Option<Did> {
        let at = self.aside.at();
        let did = aside_ends(at, speed, beside);
        self.settle();
        // The one that is let in is the one on screen from here on.
        let at = match did {
            Some(Did::Next) => at + 1.,
            Some(Did::Previous) => at - 1.,
            _ => at,
        };
        if did.is_some() {
            self.fit();
        }
        self.aside.throw(at, speed / self.stride(), 0.);
        did
    }

    /// Another picture is not zoomed as the one before was.
    fn fit(&mut self) {
        self.zoom.put(1.);
        self.put_pan((0., 0.));
    }

    /// Slides on to a picture without a finger; it is the one on screen from here on.
    pub fn turn(&mut self, forward: bool) {
        self.settle();
        self.fit();
        self.aside.throw(if forward { 1. } else { -1. }, 0., 0.);
    }

    /// As if the finger that stopped it on its way to `zoom` had never been there.
    fn stay(&mut self, zoom: f32) {
        self.zoom_on(zoom);
        self.settle();
    }

    /// Goes on to `zoom` after a finger stopped the picture on its way there.
    fn zoom_on(&mut self, zoom: f32) {
        if self.zoom.at() != zoom {
            let pan = around(self.zoom.at(), self.pan_at(), zoom, (0., 0.));
            self.zoom_to(zoom, pan);
        }
    }

    /// A zoomed picture goes on as it was thrown and slows down, at the latest at its edges.
    fn coast(&mut self, speed: Pair) {
        self.settle();
        let (at, most) = (self.pan_at(), self.most_pan(self.zoom.goal()));
        let screen = self.stage.screen;
        for (glide, at, speed, most, screen) in [
            (&mut self.pan.0, at.0, speed.0, most.0, screen.0),
            (&mut self.pan.1, at.1, speed.1, most.1, screen.1),
        ] {
            let rest = glide.goal() * screen;
            let (goal, pull) = coasts(at, rest, speed, most);
            glide.throw_with(at / screen, speed / screen, goal / screen, pull);
        }
    }

    /// Everything goes where it can stay: one picture on the screen, without a gap at the edges
    /// it could fill.
    fn settle(&mut self) {
        self.aside.go(0.);
        self.pulled.0.go(0.);
        self.pulled.1.go(0.);
        let screen = self.stage.screen;
        let pan = (self.pan.0.goal() * screen.0, self.pan.1.goal() * screen.1);
        let zoom = self.zoom.goal().clamp(1., ZOOM_MAX);
        let at = self.pinch.as_ref().map_or((0., 0.), |pinch| pinch.at);
        self.zoom_to(zoom, around(self.zoom.goal(), pan, zoom, at));
    }

    fn zoom_to(&mut self, zoom: f32, pan: Pair) {
        let screen = self.stage.screen;
        let picture = self.stage.picture;
        let pan = within_edges(pan, (picture.0 * zoom, picture.1 * zoom), screen);
        // The same spring for all three keeps what is under the fingers there.
        self.zoom.throw(self.zoom.at(), 0., zoom);
        for (glide, goal) in [
            (&mut self.pan.0, pan.0 / screen.0),
            (&mut self.pan.1, pan.1 / screen.1),
        ] {
            glide.throw_with(glide.at(), 0., goal, SCREEN);
        }
    }

    /// Goes back to where it came from.
    pub fn leave(&mut self) {
        self.leave_with((0., 0.));
    }

    /// As fast as the finger that let go of it, so that the way there begins without a jerk.
    fn leave_with(&mut self, speed: Pair) {
        if self.leaving {
            return;
        }
        self.leaving = true;
        self.touch = None;
        self.pinch = None;
        self.open.go(0.);
        let screen = self.stage.screen;
        for (glide, speed) in [
            (&mut self.pulled.0, speed.0 / screen.0),
            (&mut self.pulled.1, speed.1 / screen.1),
        ] {
            glide.throw(glide.at(), speed, glide.at());
        }
    }

    pub fn is_leaving(&self) -> bool {
        self.leaving
    }

    /// Whether it is gone for good. Says so once.
    pub fn has_left(&mut self) -> bool {
        self.leaving && !self.open.is_moving() && !std::mem::replace(&mut self.left, true)
    }

    /// The zoom it has or goes to.
    pub fn zoom(&self) -> f32 {
        self.zoom.goal()
    }

    pub fn frame(&mut self, now: Instant, still: bool) -> Place {
        let mut moving = false;
        for glide in [
            &mut self.open,
            &mut self.aside,
            &mut self.pulled.0,
            &mut self.pulled.1,
            &mut self.zoom,
            &mut self.pan.0,
            &mut self.pan.1,
            &mut self.bars,
        ] {
            if still {
                glide.put(glide.goal());
            }
            moving |= glide.frame(now);
        }
        let screen = self.stage.screen;
        Place {
            open: self.open.at(),
            aside: self.aside.at(),
            pulled: (self.pulled.0.at() * screen.0, self.pulled.1.at() * screen.1),
            zoom: self.zoom.at(),
            pan: self.pan_at(),
            bars: self.bars.at(),
            moving,
        }
    }

    /// From one picture to the next.
    fn stride(&self) -> f32 {
        self.stage.screen.0 + GAP
    }

    fn pan_at(&self) -> Pair {
        let screen = self.stage.screen;
        (self.pan.0.at() * screen.0, self.pan.1.at() * screen.1)
    }

    fn put_pan(&mut self, pan: Pair) {
        self.pan.0.put(pan.0 / self.stage.screen.0);
        self.pan.1.put(pan.1 / self.stage.screen.1);
    }

    /// How far the picture can be moved to each side.
    fn most_pan(&self, zoom: f32) -> Pair {
        let size = (self.stage.picture.0 * zoom, self.stage.picture.1 * zoom);
        within_edges((f32::MAX, f32::MAX), size, self.stage.screen)
    }
}

/// How far something can go, down to and up to.
type Room = (f32, f32);

/// Nothing waits above.
const DOWN_ROOM: Room = (0., f32::MAX);

fn aside_room(beside: Beside) -> Room {
    let there = |there: bool| if there { 1. } else { 0. };
    (-there(beside.next), there(beside.previous))
}

fn sides(most: f32) -> Room {
    (-most, most)
}

/// Where a finger that asks for `at` has something: past its room it only gives way a little.
fn held(at: f32, (least, most): Room) -> f32 {
    let inside = at.clamp(least, most);
    inside + (at - inside) * STUBBORN
}

/// What a finger asked for that has something at `at`, the way back from [`held`].
fn free(at: f32, (least, most): Room) -> f32 {
    let inside = at.clamp(least, most);
    inside + (at - inside) / STUBBORN
}

/// The zoom one sees when two fingers ask for `zoom`: past the smallest and the largest it gives
/// way less and less.
fn shown_zoom(zoom: f32) -> f32 {
    let inside = zoom.clamp(1., ZOOM_MAX);
    inside * (zoom / inside).powf(STUBBORN)
}

/// The way back from [`shown_zoom`].
fn asked_zoom(zoom: f32) -> f32 {
    let inside = zoom.clamp(1., ZOOM_MAX);
    inside * (zoom / inside).powf(1. / STUBBORN)
}

/// How far a picture has to be moved so that what is `at` stays there while the zoom changes.
fn around(zoom: f32, pan: Pair, to: f32, at: Pair) -> Pair {
    let grown = to / zoom;
    let keep = |pan: f32, at: f32| at + (pan - at) * grown;
    (keep(pan.0, at.0), keep(pan.1, at.1))
}

/// How large a double tap makes a picture that is `size` on `screen`: it fills it, and is at
/// least twice as large as before.
pub fn double_tap_zoom(size: Pair, screen: Pair) -> f32 {
    let fill = (screen.0 / size.0.max(1.)).max(screen.1 / size.1.max(1.));
    fill.clamp(2., ZOOM_MAX)
}

/// Where a picture that is `at` and would `rest` somewhere goes when it is thrown at `speed`, at
/// most `most` from the middle, and how hard it has to be pulled there to slow down evenly all
/// the way.
fn coasts(at: f32, rest: f32, speed: f32, most: f32) -> (f32, f32) {
    let goal = (rest + speed / COAST).clamp(-most, most);
    let way = goal - at;
    // At rest, past its edge or thrown away from it: the spring brings it back.
    if way * speed <= 0. {
        return (goal, SCREEN);
    }
    (goal, (speed / way).clamp(COAST, SCREEN))
}

/// What lifting the finger does with a picture that is `at` and goes on with `speed`.
fn aside_ends(at: f32, speed: f32, beside: Beside) -> Option<Did> {
    let on = |to: f32| {
        // Thrown back it stays, however far it was.
        let thrown = speed * to > THROWN && at * to > 0.;
        thrown || (at * to > FAR_ASIDE && speed * to > -THROWN)
    };
    if beside.next && on(-1.) {
        Some(Did::Next)
    } else if beside.previous && on(1.) {
        Some(Did::Previous)
    } else {
        None
    }
}

/// A place on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl Frame {
    /// `share` of the way from here to `to`.
    fn towards(&self, to: &Self, share: f32) -> Self {
        let on = |from: f32, to: f32| from + (to - from) * share;
        Self {
            left: on(self.left, to.left),
            top: on(self.top, to.top),
            width: on(self.width, to.width),
            height: on(self.height, to.height),
        }
    }
}

/// A picture as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drawn {
    pub frame: Frame,
    /// Of its corners.
    pub radius: f32,
    pub opacity: f32,
}

/// How small a picture gets that is pulled down half of the screen.
const PULLED_SIZE: f32 = 0.6;

/// How small one is that comes from nowhere.
const NOWHERE_SIZE: f32 = 0.9;

/// Where the picture is drawn that is `size` when it fits `screen`. It comes from `thumbnail`,
/// whose corners have `radius`; without one it fades in.
pub fn drawn(place: &Place, size: Pair, screen: Pair, thumbnail: Option<(Frame, f32)>) -> Drawn {
    let pulled = (place.pulled.1 / screen.1 * 2.).clamp(0., 1.);
    let nowhere = if thumbnail.is_none() {
        NOWHERE_SIZE + (1. - NOWHERE_SIZE) * place.open
    } else {
        1.
    };
    let scale = place.zoom * (1. - (1. - PULLED_SIZE) * pulled) * nowhere;
    let (width, height) = (size.0 * scale, size.1 * scale);
    let aside = place.aside * (screen.0 + GAP);
    let there = Frame {
        left: (screen.0 - width) / 2. + place.pan.0 + place.pulled.0 + aside,
        top: (screen.1 - height) / 2. + place.pan.1 + place.pulled.1,
        width,
        height,
    };
    match thumbnail {
        None => Drawn {
            frame: there,
            radius: 0.,
            opacity: place.open.clamp(0., 1.),
        },
        Some((from, radius)) => Drawn {
            frame: from.towards(&there, place.open),
            radius: (radius * (1. - place.open)).max(0.),
            opacity: 1.,
        },
    }
}

/// The part of the screen the picture shows in: it comes out from under the bars that cover its
/// thumbnail but for what is `seen` of it.
pub fn showing(place: &Place, seen: Option<Frame>, (width, height): Pair) -> Frame {
    let screen = Frame {
        left: 0.,
        top: 0.,
        width,
        height,
    };
    seen.map_or(screen, |seen| seen.towards(&screen, place.open))
}

/// The picture that shows beside this one while it is on its way: whether it is the next one, and
/// its place.
pub fn beside(place: &Place) -> Option<(bool, Place)> {
    let forward = place.aside < 0.;
    (place.aside != 0.).then(|| {
        let beside = Place {
            aside: place.aside + if forward { 1. } else { -1. },
            pulled: (0., 0.),
            zoom: 1.,
            pan: (0., 0.),
            ..*place
        };
        (forward, beside)
    })
}

/// How black it is behind the picture.
pub fn backdrop(place: &Place, screen: Pair) -> f32 {
    let pulled = (place.pulled.1 / screen.1 * 2.).clamp(0., 1.);
    (place.open * (1. - 0.9 * pulled)).clamp(0., 1.)
}

/// How much one sees of the bars: they go before the picture does.
pub fn bars_opacity(place: &Place, screen: Pair) -> f32 {
    let pulled = (place.pulled.1 / screen.1 * 8.).clamp(0., 1.);
    let open = ((place.open - 0.5) * 2.).clamp(0., 1.);
    (place.bars * open * (1. - pulled)).clamp(0., 1.)
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests;
