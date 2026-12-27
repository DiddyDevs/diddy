//! Draws emoji before a picker shows them. The first time one is drawn at a size, its picture is
//! decoded and scaled in the middle of the frame, a quarter of a millisecond each; a picker shows
//! about 80. So the first ones are drawn a few at a time while nobody uses the window, and those
//! below the rows on screen between two turns of the wheel.

use std::collections::VecDeque;

use emojis::{Emoji, SkinTone};
use gpui::prelude::*;
use gpui::{
    App, Bounds, ContentMask, Context, Entity, Global, Pixels, Point, Task, WeakEntity, Window,
    canvas, div,
};
use web_time::{Duration, Instant};

use super::picker::{self, EmojiPicker};
use super::{cached_recents, drawn};
use crate::state::AppState;
use crate::theme::fs;

/// How long after the rooms are on screen: the start has more urgent things to draw.
const SETTLED: Duration = Duration::from_secs(3);
/// How long nobody may have used the window.
const QUIET: Duration = Duration::from_millis(500);
/// Between two slices, so that whatever the user does comes first.
const PAUSE: Duration = Duration::from_millis(25);
/// How long one frame may spend on it. The browser has one thread for everything.
const SLICE: Duration = Duration::from_millis(if cfg!(target_family = "wasm") { 2 } else { 4 });

/// What is still to be drawn.
#[derive(Default)]
struct Plan {
    /// What a picker shows when it opens; `None` until that is known.
    first: Option<VecDeque<&'static Emoji>>,
    /// The next rows of the picker that is open.
    next: VecDeque<&'static Emoji>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Wait(Duration),
    /// Find out what a picker shows first.
    Choose,
    Draw,
    Done,
}

impl Plan {
    /// What to do now that nobody has used the window for `quiet`. An open picker does not wait
    /// for that: it is being used.
    fn step(&self, quiet: Duration) -> Step {
        if !self.next.is_empty() {
            return Step::Draw;
        }
        if self.is_done() {
            return Step::Done;
        }
        if quiet < QUIET {
            return Step::Wait(QUIET - quiet);
        }
        match self.first {
            None => Step::Choose,
            Some(_) => Step::Draw,
        }
    }

    fn is_done(&self) -> bool {
        self.next.is_empty() && self.first.as_ref().is_some_and(VecDeque::is_empty)
    }

    /// Draws one emoji after the other until they took `budget`; `draw` says how long one took.
    fn draw(&mut self, budget: Duration, mut draw: impl FnMut(&'static Emoji) -> Duration) {
        let queue = match &mut self.first {
            Some(first) if self.next.is_empty() => first,
            _ => &mut self.next,
        };
        let mut spent = Duration::ZERO;
        while spent < budget {
            let Some(emoji) = queue.pop_front() else {
                break;
            };
            spent += draw(emoji);
        }
    }
}

/// What the picture of an emoji depends on, besides the emoji.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    size: Pixels,
    scale: f32,
    tone: SkinTone,
}

/// An invisible element of the window that draws the emoji.
pub struct EmojiWarmUp {
    state: Entity<AppState>,
    look: Option<Look>,
    plan: Plan,
    timer: Option<Task<()>>,
    /// Whether the next frame draws a slice.
    due: bool,
}

/// That of the window that is open.
struct Current(WeakEntity<EmojiWarmUp>);

impl Global for Current {}

/// An open picker shows the first of `emoji` and has the others below them.
pub(super) fn draw_next(emoji: VecDeque<&'static Emoji>, window: &Window, cx: &mut App) {
    let current = cx.try_global::<Current>();
    let Some(this) = current.and_then(|current| current.0.upgrade()) else {
        return;
    };
    this.update(cx, |this, cx| {
        this.plan.next = emoji;
        // Afresh with every row that goes by: a frame that scrolls has enough to draw.
        this.wait(PAUSE, window, cx);
    });
}

impl EmojiWarmUp {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.set_global(Current(cx.weak_entity()));
        Self {
            state,
            look: None,
            plan: Plan::default(),
            timer: None,
            due: false,
        }
    }

    fn wait(&mut self, wait: Duration, window: &Window, cx: &mut Context<Self>) {
        self.timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            cx.update(|window, cx| {
                this.update(cx, |this, cx| this.step(window, cx)).ok();
            })
            .ok();
        }));
    }

    fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.timer = None;
        let state = self.state.read(cx);
        match self.plan.step(state.quiet_for()) {
            Step::Wait(left) => self.wait(left, window, cx),
            Step::Choose => {
                let recents = state.core().data_dir().join("emoji-recents.json");
                drawn::look_at_fonts(window);
                let recents = cached_recents(recents, cx);
                let first = picker::first_emoji(&recents, EmojiPicker::tone(cx));
                self.plan.first = Some(first);
                self.wait(PAUSE, window, cx);
            }
            Step::Draw => {
                self.due = true;
                cx.notify();
            }
            Step::Done => {}
        }
    }

    fn draw_slice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = glyph_size(window);
        let nothing = ContentMask {
            bounds: Bounds::default(),
        };
        window.with_content_mask(Some(nothing), |window| {
            self.plan.draw(SLICE, |emoji| {
                let started = Instant::now();
                draw_unseen(emoji, size, window);
                started.elapsed()
            });
        });
        if !self.plan.is_done() {
            self.wait(PAUSE, window, cx);
        }
    }
}

/// As big as in the grid of a picker.
fn glyph_size(window: &Window) -> Pixels {
    fs(picker::GLYPH).to_pixels(window.rem_size())
}

/// Has the picture of `emoji` made, and nothing drawn: the mask is empty. [`Window::paint_emoji`]
/// makes the picture all the same, while the text elements leave out what a mask hides.
fn draw_unseen(emoji: &'static Emoji, size: Pixels, window: &mut Window) {
    let text = emoji.as_str();
    let run = window.text_style().to_run(text.len());
    let line = window.text_system().layout_line(text, size, &[run], None);
    for run in &line.runs {
        // A font without colour draws letters, and those are quick.
        for glyph in run.glyphs.iter().filter(|glyph| glyph.is_emoji) {
            window
                .paint_emoji(Point::default(), run.font_id, glyph.id, size)
                .ok();
        }
    }
}

impl Render for EmojiWarmUp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look {
            size: glyph_size(window),
            scale: window.scale_factor(),
            tone: EmojiPicker::tone(cx),
        };
        if self.look != Some(look) {
            self.look = Some(look);
            self.plan = Plan::default();
            self.due = false;
            self.wait(SETTLED, window, cx);
        }
        let due = std::mem::take(&mut self.due);
        let this = cx.entity();
        div().absolute().when(due, |el| {
            el.child(canvas(
                |_, _, _| {},
                move |_, _, window, cx| this.update(cx, |this, cx| this.draw_slice(window, cx)),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn some(count: usize) -> VecDeque<&'static Emoji> {
        emojis::iter().take(count).collect()
    }

    fn slice(plan: &mut Plan, each: Duration) -> Vec<&'static Emoji> {
        let mut drawn = Vec::new();
        plan.draw(4 * MS, |emoji| {
            drawn.push(emoji);
            each
        });
        drawn
    }

    #[test]
    fn a_slice_ends_when_its_time_is_used_up() {
        let mut plan = Plan {
            first: Some(some(10)),
            ..Plan::default()
        };
        let all: Vec<_> = some(10).into();
        assert_eq!(slice(&mut plan, MS), all[..4]);
        // Three of 1.5 ms: the last one starts in time.
        assert_eq!(slice(&mut plan, MS * 3 / 2), all[4..7]);
        // One that takes longer than a slice does not hold up the others.
        assert_eq!(slice(&mut plan, 20 * MS), all[7..8]);
        // Those that are there already take no time.
        assert_eq!(slice(&mut plan, Duration::ZERO), all[8..]);
        assert!(plan.is_done());
        assert!(slice(&mut plan, MS).is_empty());
    }

    #[test]
    fn the_open_picker_goes_first() {
        let mut plan = Plan {
            first: Some(some(2)),
            next: emojis::iter().skip(5).take(3).collect(),
        };
        let next: Vec<_> = plan.next.clone().into();
        assert_eq!(slice(&mut plan, MS), next);
        assert!(!plan.is_done());
        assert_eq!(slice(&mut plan, MS), Vec::from(some(2)));
        assert!(plan.is_done());
    }

    #[test]
    fn only_an_open_picker_does_not_wait_for_quiet() {
        let unknown = None;
        let left = Some(some(1));
        let drawn = Some(some(0));
        let cases = [
            // Of the first ones, of the open picker, quiet for: what to do.
            (&unknown, 0, 100 * MS, Step::Wait(400 * MS)),
            (&unknown, 0, QUIET, Step::Choose),
            (&unknown, 1, Duration::ZERO, Step::Draw),
            (&left, 0, Duration::ZERO, Step::Wait(QUIET)),
            (&left, 0, QUIET, Step::Draw),
            (&left, 1, Duration::ZERO, Step::Draw),
            (&drawn, 0, Duration::ZERO, Step::Done),
            (&drawn, 0, QUIET, Step::Done),
            (&drawn, 1, Duration::ZERO, Step::Draw),
        ];
        for (case, (first, next, quiet, step)) in cases.into_iter().enumerate() {
            let plan = Plan {
                first: first.clone(),
                next: some(next),
            };
            assert_eq!(plan.step(quiet), step, "case {case}");
        }
    }
}
