//! Dragging a message aside answers it, see [`crate::phone_model::swipe`].
//!
//! GPUI sends a finger that moves as a pan locked to one axis. A sideways one over a message is
//! taken before the list hears of it; everything else, taps and long presses included, goes its
//! usual way. A finger that drags something of its own, such as the bar of a voice message, never
//! becomes a pan at all.

use std::cell::{Cell, RefCell};

use gpui::prelude::*;
use gpui::{
    App, Context, DispatchPhase, Div, ElementId, Entity, HitboxBehavior, PinchEvent, Pixels, Point,
    ScrollEvent, ScrollHandle, ScrollSource, Stateful, TouchPhase, WeakEntity, Window, canvas, div,
    px,
};

use super::layers;
use crate::components::icon;
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_model::swipe::{Pose, Swipe, Toward};
use crate::theme::Theme;

/// How large the circle around the reply arrow is.
const ARROW: f32 = 34.;
/// The space between the arrow and the row it came out from under.
const GAP: f32 = 4.;

thread_local! {
    /// The message a finger has just come down on, and where.
    static UNDER: RefCell<Option<(Point<Pixels>, String)>> = const { RefCell::new(None) };
    /// Where a finger came down on something that scrolls sideways.
    static SIDEWAYS: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
}

/// A list of messages whose rows can be swiped.
pub trait Swipes: Sized + 'static {
    fn swipe(&mut self) -> &mut Swipe;
    /// Whether the message can be answered now, by the same rule as its menu.
    fn may_swipe(&self, id: &str) -> bool;
    /// Starts the reply, as the menu does.
    fn swiped_reply(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>);
}

fn starts(event: &ScrollEvent, phase: DispatchPhase) -> bool {
    phase == DispatchPhase::Capture
        && event.source == ScrollSource::Touch
        && event.touch_phase == TouchPhase::Started
}

/// Hears the fingers on the rows of `view`. Has to be drawn after them: capture listeners run in
/// the order they were painted, and this one has to know what the finger is on.
pub fn hear_swipes<V: Swipes>(view: WeakEntity<V>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let pinched = view.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && event.source == ScrollSource::Touch {
                    step(&view, event, window, cx);
                }
            });
            window.on_mouse_event(move |event: &PinchEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.phase == TouchPhase::Started {
                    pinched
                        .update(cx, |this, cx| {
                            this.swipe().stop();
                            cx.notify();
                        })
                        .ok();
                }
            });
        },
    )
    .absolute()
    .size_0()
}

fn step<V: Swipes>(view: &WeakEntity<V>, event: &ScrollEvent, window: &mut Window, cx: &mut App) {
    let at = event.position;
    let by = event.delta.pixel_delta(px(20.));
    let by = (f32::from(by.x), f32::from(by.y));
    let under = (event.touch_phase == TouchPhase::Started)
        .then(|| {
            let sideways = SIDEWAYS.get() == Some(at);
            UNDER
                .take()
                .filter(|(on, _)| *on == at && !sideways)
                .map(|(_, id)| id)
        })
        .flatten();
    let Ok(step) = view.update(cx, |this, cx| {
        let layers = layers();
        let step = match event.touch_phase {
            TouchPhase::Started => {
                let under = under.filter(|id| this.may_swipe(id));
                let settings = crate::settings::get(cx);
                let toward = Toward::of(settings.reply_swipe, settings.message_layout);
                this.swipe().start(under, f32::from(at.x), toward, layers);
                this.swipe().moved(by, layers)
            }
            TouchPhase::Moved => this.swipe().moved(by, layers),
            TouchPhase::Ended => {
                let mut swipe = std::mem::take(this.swipe());
                let step = swipe.lift(by, layers, |id| this.may_swipe(id));
                *this.swipe() = swipe;
                step
            }
            TouchPhase::Cancelled => this.swipe().cancel(),
        };
        if step.taken {
            cx.notify();
        }
        step
    }) else {
        return;
    };
    if step.tick {
        haptic(Haptic::Lift, cx);
    }
    if step.taken {
        cx.stop_propagation();
    }
    if let Some(id) = step.reply {
        view.update(cx, |this, cx| this.swiped_reply(id, window, cx))
            .ok();
    }
}

/// The row of a message that can be answered: it moves under the finger, and the reply arrow
/// comes out beside it.
pub fn swipeable(id: String, pose: Option<Pose>, theme: &Theme, row: Stateful<Div>) -> Div {
    let right = pose.map_or(0., |pose| match pose.toward {
        Toward::Left => -pose.offset,
        Toward::Right => pose.offset,
    });
    div()
        .relative()
        .w_full()
        .child(row.left(px(right)))
        .children(pose.map(|pose| arrow(pose, theme)))
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |_, hitbox, window, _| {
                    window.on_mouse_event(move |event: &ScrollEvent, phase, window, _| {
                        if starts(event, phase) && hitbox.should_handle_scroll(window) {
                            UNDER.set(Some((event.position, id.clone())));
                        }
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}

fn arrow(pose: Pose, theme: &Theme) -> Div {
    let size = ARROW * (0.5 + 0.5 * pose.progress);
    // With less motion the row stays, and the arrow lies on it.
    let aside = px(if pose.offset > 0. {
        pose.offset - ARROW - GAP
    } else {
        GAP
    });
    let (fill, ink) = if pose.armed {
        (theme.primary, theme.primary_foreground)
    } else {
        (theme.popover, theme.muted_foreground)
    };
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .map(|el| match pose.toward {
            Toward::Left => el.right(aside),
            Toward::Right => el.left(aside),
        })
        .w(px(ARROW))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(size))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(fill)
                .opacity(pose.progress)
                .child(icon(Icon::ReplyArrow, px(size / 2.)).color(ink)),
        )
}

/// `scroller` scrolls sideways, such as a code block: while it has more to show, a drag across it
/// is its own and not a reply.
pub fn scrolls_sideways(id: impl Into<ElementId>, scroller: Stateful<Div>) -> impl IntoElement {
    Sideways {
        id: id.into(),
        scroller,
    }
}

#[derive(IntoElement)]
struct Sideways {
    id: ElementId,
    scroller: Stateful<Div>,
}

impl RenderOnce for Sideways {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle: Entity<ScrollHandle> =
            window.use_keyed_state(self.id, cx, |_, _| ScrollHandle::new());
        let handle = handle.read(cx).clone();
        div()
            .relative()
            .w_full()
            .child(self.scroller.track_scroll(&handle))
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |_, hitbox, window, _| {
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, _| {
                            if starts(event, phase)
                                && handle.max_offset().x > px(0.)
                                && hitbox.should_handle_scroll(window)
                            {
                                SIDEWAYS.set(Some(event.position));
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}
