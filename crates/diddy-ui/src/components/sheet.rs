//! The sheet of a phone: comes up from the bottom edge, follows a finger that pulls it down and
//! slides out before its owner closes it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

#[cfg(target_family = "wasm")]
use gpui::WeakEntity;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, Div, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, ScrollEvent, ScrollHandle, Stateful, Window, anchored,
    canvas, deferred, div, point, px,
};
use web_time::Instant;

use super::shifted::Shifted;
use super::v_flex;
use crate::phone_model::pull::{Pull, Step};
use crate::theme::{ActiveTheme as _, Theme};
use crate::views::phone;

/// The corners at the top.
pub(crate) const CORNER: f32 = 30.;
/// A sheet gets no wider than this, and stands in the middle of a phone on its side.
pub(crate) const WIDEST: f32 = 480.;
/// As wide as the lifted message and its actions are when they stand side by side.
const WIDEST_BESIDE: f32 = 360.;

/// How high the grabber and the bar under it are.
const BAR: f32 = 64.;

/// How dark it is behind the sheet.
const DIM_LIGHT: f32 = 0.35;
const DIM_DARK: f32 = 0.55;

pub(crate) type Close = Rc<dyn Fn(&mut Window, &mut App)>;

thread_local! {
    /// Live sheets in opening order. A lower one may close first.
    static OPEN: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// The one that is being laid out, counted from the bottom; 0 for the screen under them and
    /// `None` for what is hidden behind a whole screen.
    static LAID_OUT: Cell<Option<usize>> = const { Cell::new(Some(0)) };
}

#[cfg(test)]
mod spec;

// The sheets that are up, to close the topmost from outside.
#[cfg(target_family = "wasm")]
thread_local! {
    static LIVE: RefCell<Vec<(usize, WeakEntity<SheetState>)>> = const { RefCell::new(Vec::new()) };
}

/// Closes the topmost sheet as a tap beside it or a pull does. Whether there was one to close.
#[cfg(target_family = "wasm")]
pub(crate) fn close_top(cx: &mut App) -> bool {
    let top = OPEN.with_borrow(|open| open.last().copied());
    let state = LIVE.with_borrow(|live| {
        live.iter()
            .find(|(id, _)| Some(*id) == top)
            .and_then(|(_, state)| state.upgrade())
    });
    let Some(state) = state else {
        return false;
    };
    let Some(close) = state.read(cx).close.clone() else {
        return false;
    };
    SheetHandle(state).close(close, cx);
    true
}

fn open_sheet(open: &mut Vec<usize>) -> usize {
    let id = open.last().copied().unwrap_or_default() + 1;
    open.push(id);
    id
}

fn sheet_level(open: &[usize], id: usize) -> usize {
    open.iter()
        .position(|sheet| *sheet == id)
        .expect("a live sheet")
        + 1
}

/// Whether something lies over what is being laid out now, with `open` sheets.
fn is_covered(laid_out: Option<usize>, open: usize) -> bool {
    laid_out.is_none_or(|level| level < open)
}

/// Whether a sheet or a whole screen lies over what is being laid out now.
pub(crate) fn covers_this() -> bool {
    is_covered(LAID_OUT.get(), open())
}

/// `child` with a whole screen over it if `covered`: it is drawn, but nothing on it moves. `was`
/// is what it was in the last frame.
pub(crate) fn behind_screen(
    child: impl IntoElement,
    covered: bool,
    was: &mut bool,
    cx: &mut App,
) -> AnyElement {
    if std::mem::replace(was, covered) && !covered {
        cx.defer(crate::animations::uncovered);
    }
    if covered {
        Layer::new(None, child).into_any_element()
    } else {
        child.into_any_element()
    }
}

/// How many sheets wait for an answer.
pub(crate) fn open() -> usize {
    OPEN.with_borrow(Vec::len)
}

/// Kept as the sheet's element state, so it goes with it.
struct SheetState {
    id: usize,
    pull: Pull,
    /// What closing it by a button does, once it has slid out.
    then: Option<Close>,
    /// The finger began on the bar at the top.
    on_bar: Rc<Cell<bool>>,
    /// What a tap beside it does, as drawn last.
    #[cfg(target_family = "wasm")]
    close: Option<Close>,
}

impl SheetState {
    fn new(cx: &mut Context<Self>) -> Self {
        let id = OPEN.with_borrow_mut(open_sheet);
        phone::layers_changed();
        #[cfg(target_family = "wasm")]
        {
            let this = cx.weak_entity();
            LIVE.with_borrow_mut(|live| live.push((id, this)));
        }
        cx.on_release(|sheet, cx| {
            OPEN.with_borrow_mut(|open| open.retain(|id| *id != sheet.id));
            #[cfg(target_family = "wasm")]
            LIVE.with_borrow_mut(|live| live.retain(|(id, _)| *id != sheet.id));
            phone::layers_changed();
            crate::animations::uncovered(cx);
        })
        .detach();
        Self {
            id,
            pull: Pull::default(),
            then: None,
            on_bar: Rc::default(),
            #[cfg(target_family = "wasm")]
            close: None,
        }
    }
}

/// Lets an open sheet slide out and runs something afterwards.
#[derive(Clone)]
pub(crate) struct SheetHandle(Entity<SheetState>);

impl SheetHandle {
    /// The sheet `id` of this window.
    pub fn new(id: &ElementId, window: &mut Window, cx: &mut App) -> Self {
        let key = ElementId::NamedChild(Arc::new(id.clone()), "sheet".into());
        Self(window.use_keyed_state(key, cx, |_, cx| SheetState::new(cx)))
    }

    pub fn close(&self, then: Close, cx: &mut App) {
        self.0.update(cx, |state, cx| {
            // The first press counts.
            if !state.pull.is_closing() {
                state.then = Some(then);
                state.pull.close();
                cx.notify();
            }
        });
    }
}

/// Where a finger that goes down pulls the sheet and does not scroll. At its top it always does.
#[derive(Clone)]
pub(crate) enum Pulled {
    /// Nothing on it scrolls.
    Anywhere,
    /// Wherever what scrolls is at its start.
    AtStart(ScrollHandle),
    /// Something on it scrolls by itself.
    AtTheTop,
}

pub(crate) struct SheetParts {
    pub handle: SheetHandle,
    pub pulled: Pulled,
    /// Closes it: a pull does, and with `outside` a tap beside it.
    pub close: Option<Close>,
    pub outside: bool,
    /// As high as the screen allows, whatever is on it.
    pub full: bool,
    /// Lies over the dimmed window, above the sheet.
    pub above: Option<AnyElement>,
    pub background: gpui::Hsla,
    /// The grabber lies on the content, such as a picture up to the sheet's edge.
    pub grabber_on_top: bool,
    /// Short action lists float clear of the home indicator. Forms and profiles dock to the bottom.
    pub floating: bool,
    pub children: Vec<AnyElement>,
}

/// What a finger pulls a sheet by.
pub(crate) fn grabber(theme: &Theme) -> Div {
    div()
        .flex_none()
        .self_center()
        .my(px(8.))
        .w(px(36.))
        .h(px(5.))
        .rounded_full()
        .bg(theme.foreground.opacity(0.2))
}

/// The dimmed window with the sheet at its bottom edge, to fill the window with.
pub(crate) fn sheet(
    backdrop: Stateful<Div>,
    parts: SheetParts,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let theme = cx.theme().clone();
    let insets = phone::insets();
    let still = cx.reduce_motion();
    let SheetParts {
        handle,
        pulled,
        close,
        outside,
        full,
        above,
        background,
        grabber_on_top,
        floating,
        children,
    } = parts;
    let has_preview = above.is_some();
    // On its side a phone has no height for both, but room beside each other.
    let beside = has_preview && phone::on_its_side(window);
    let state = handle.0.clone();
    let level = OPEN.with_borrow(|open| sheet_level(open, state.read(cx).id));
    let (down, moving, closed) = state.update(cx, |state, _| {
        #[cfg(target_family = "wasm")]
        {
            state.close.clone_from(&close);
        }
        let (down, moving) = state.pull.frame(Instant::now(), still);
        let closed = state
            .pull
            .take_closed()
            .then(|| state.then.take().or_else(|| close.clone()));
        (down, moving, closed.flatten())
    });
    if moving {
        window.request_animation_frame();
    }
    if let Some(closed) = closed {
        // Not while everything is being drawn.
        window.defer(cx, move |window, cx| closed(window, cx));
    }

    // Give stacked menus separate views. Reusing the same native view twice in a frame
    // would leave the upper menu transparent. Deep stacks keep an opaque surface.
    let glass = if floating {
        let id = match level {
            1 => Some("actions"),
            2 => Some("actions-above"),
            3 => Some("actions-top"),
            _ => None,
        };
        id.and_then(|id| phone::glass::pane(id, Some(CORNER), window, cx))
    } else {
        None
    };
    let grabber = grabber(&theme);
    let card = v_flex()
        .relative()
        .w_full()
        .max_h_full()
        .when(full, |el| el.h_full())
        .when(!floating, |el| el.rounded_t(px(CORNER)).bg(background))
        .when(floating, |el| {
            let el = el.rounded(px(CORNER));
            match glass {
                Some(pane) => el.child(div().absolute().inset_0().child(pane)),
                None => el.bg(background),
            }
        })
        .text_color(theme.foreground)
        .occlude()
        // Its colour goes on behind the round corners of the keyboard. What fills the screen
        // scrolls on to its edge instead.
        .when(!floating && (!full || insets.keyboard), |el| {
            el.pb(insets.bottom)
        })
        .map(|el| {
            if grabber_on_top {
                let above = div().absolute().top_0().left_0().w_full();
                el.children(children)
                    .child(above.flex().flex_col().child(grabber))
            } else {
                el.child(grabber).children(children)
            }
        })
        .child(pulls(state, pulled, close.is_some()));
    let on_outside = close.filter(|_| outside).map(|close| {
        let handle = handle.clone();
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            handle.close(close.clone(), cx);
        }
    });
    backdrop
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .map(|el| {
            if beside {
                el.flex_row().justify_center().gap(px(16.))
            } else {
                el.flex_col().justify_end()
            }
        })
        .occlude()
        // Beside the notch of a phone on its side as well.
        .child(phone::dim(dim(&theme, 1. - down)))
        .when_some(on_outside, |el, close| el.on_click(close))
        // Some of what is behind it stays in view, so one sees where one is.
        .pt(insets.top + px(10.))
        .when(floating, |el| {
            el.px(px(12.)).pb(if insets.keyboard {
                insets.bottom + px(8.)
            } else {
                insets.bottom.max(px(12.))
            })
        })
        .children(above.map(|above| {
            let shown = 1. - down;
            div()
                .flex_1()
                .min_h_0()
                .map(|el| {
                    if beside {
                        el.min_w_0().max_w(px(WIDEST_BESIDE)).max_h_full()
                    } else {
                        el.w_full().max_w(px(WIDEST))
                    }
                })
                .flex()
                .flex_col()
                .justify_center()
                .overflow_hidden()
                .py(px(12.))
                .opacity(shown)
                .child(Layer::new(Some(level), above))
        }))
        .child(
            div()
                .map(|el| {
                    if beside {
                        el.flex_1()
                            .min_w_0()
                            .max_w(px(WIDEST_BESIDE))
                            .h_full()
                            .justify_center()
                    } else {
                        el.w_full().max_w(px(WIDEST))
                    }
                })
                .max_h_full()
                // Reserve room for the lifted message and the reaction strip. The list
                // of actions can scroll, and the strip must stay reachable.
                .when(has_preview && !beside, |el| el.max_h(gpui::relative(0.66)))
                .when(full, |el| el.h_full())
                .flex()
                .flex_col()
                .child(Layer::new(Some(level), Shifted::down(card, down))),
        )
}

/// Lets what is on a sheet know that this one does not cover it, and what is behind a screen that
/// it is.
struct Layer {
    level: Option<usize>,
    child: AnyElement,
}

impl Layer {
    fn new(level: Option<usize>, child: impl IntoElement) -> Self {
        Self {
            level,
            child: child.into_any_element(),
        }
    }

    fn lay_out<R>(&mut self, step: impl FnOnce(&mut AnyElement) -> R) -> R {
        let under = LAID_OUT.get();
        // Behind a screen everything is.
        LAID_OUT.set(under.and(self.level));
        let result = step(&mut self.child);
        LAID_OUT.set(under);
        result
    }
}

impl Element for Layer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.lay_out(|child| child.request_layout(window, cx)), ())
    }

    /// The rows of a list are made here.
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.lay_out(|child| child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

fn dim(theme: &Theme, share: f32) -> gpui::Hsla {
    gpui::black().opacity(if theme.dark { DIM_DARK } else { DIM_LIGHT } * share)
}

/// Listens to fingers on the sheet, before what scrolls on it does.
fn pulls(state: Entity<SheetState>, pulled: Pulled, closes: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let on_bar = state.read(cx).on_bar.clone();
            state.update(cx, |state, _| {
                state.pull.set_height(bounds.size.height.into())
            });
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Capture
                    || event.source != gpui::ScrollSource::Touch
                {
                    return;
                }
                // GPUI reports where the finger began, and the sheet moves away from there.
                let started = event.touch_phase == gpui::TouchPhase::Started;
                if started {
                    // The bar at its top is never what scrolls.
                    let bar = event.position.y < bounds.top() + px(BAR);
                    on_bar.set(bar);
                }
                let ours = if started {
                    bounds.contains(&event.position)
                } else {
                    state.read(cx).pull.is_touched()
                };
                if !ours {
                    return;
                }
                let down = event.delta.pixel_delta(px(20.)).y;
                let step = Step {
                    phase: event.touch_phase,
                    down: down.into(),
                    at_start: on_bar.get()
                        || match &pulled {
                            Pulled::Anywhere => true,
                            Pulled::AtStart(scroll) => scroll.offset().y >= px(-0.5),
                            Pulled::AtTheTop => false,
                        },
                    closes,
                };
                let taken = state.update(cx, |state, cx| {
                    let taken = state.pull.step(step, Instant::now());
                    if taken {
                        cx.notify();
                    }
                    taken
                });
                if taken {
                    window.refresh();
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// What floats beside its button on a computer, as a sheet of its own on a phone.
#[derive(IntoElement)]
pub(crate) struct PopoverSheet {
    id: ElementId,
    close: Close,
    pulled: Pulled,
    content: AnyElement,
}

impl PopoverSheet {
    pub fn new(
        id: impl Into<ElementId>,
        content: impl IntoElement,
        close: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            close: Rc::new(close),
            pulled: Pulled::AtTheTop,
            content: content.into_any_element(),
        }
    }

    pub fn pulled(mut self, pulled: Pulled) -> Self {
        self.pulled = pulled;
        self
    }
}

impl RenderOnce for PopoverSheet {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = SheetHandle::new(&self.id, window, cx);
        let size = window.viewport_size();
        let background = cx.theme().surface_variant;
        let sheet = sheet(
            div().id(self.id),
            SheetParts {
                handle,
                floating: matches!(self.pulled, Pulled::Anywhere),
                pulled: self.pulled,
                close: Some(self.close),
                outside: true,
                full: false,
                above: None,
                background,
                grabber_on_top: false,
                children: vec![self.content],
            },
            window,
            cx,
        );
        // Out of whatever it was opened in, which may be cut off or slide.
        deferred(
            anchored()
                .position(point(px(0.), px(0.)))
                .child(div().w(size.width).h(size.height).relative().child(sheet)),
        )
        .with_priority(3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_after_a_lower_sheet_closed_keeps_distinct_levels() {
        let open = [2, 3];
        assert_eq!(sheet_level(&open, 2), 1);
        assert_eq!(sheet_level(&open, 3), 2);
    }

    #[test]
    fn only_the_topmost_sheet_is_not_covered() {
        assert!(!is_covered(Some(0), 0));
        assert!(is_covered(Some(0), 1));
        assert!(!is_covered(Some(1), 1));
        assert!(is_covered(Some(1), 2));
        assert!(!is_covered(Some(2), 2));
        // The one below closed first.
        assert!(!is_covered(Some(2), 1));
        // Behind a whole screen nothing is seen, with or without sheets.
        assert!(is_covered(None, 0) && is_covered(None, 1));
    }
}
