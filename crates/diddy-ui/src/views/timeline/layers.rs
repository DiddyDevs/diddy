//! What is drawn under and over the messages, in views of their own.
//!
//! The timeline is drawn again as a whole, so the background and the action bar
//! of the message under the pointer are not in its row: going from one message
//! to the next would draw all of them. The rows only note where these things
//! belong (`message_hover_model`). From the bottom to the top there are:
//!
//! 1. the background of the row under the pointer,
//! 2. moving pictures and videos (`moving`),
//! 3. the messages, which are reused while nothing in them changes,
//! 4. the time, "Add Reaction" and the action bar of that row,
//! 5. the chips, notices and placeholders.
//!
//! Who is typing comes over all of it, where the workspace puts it.

use std::cell::RefCell;
use std::rc::Rc;

use diddy_core::EventItem;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, Div, ElementId, Entity, Hsla, Pixels,
    SharedString, Size, StyleRefinement, WeakEntity, Window, canvas, div, fill, px,
};

use super::{TimelineView, actions, full_time_tooltip};
use crate::components::v_flex;
use crate::message_hover_model::{self as hover, Spot};
use crate::message_model::Available;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::timeline_model as model;

/// How strong the tint of a message for us is, and under the pointer.
pub(super) const TINT: f32 = 0.10;
const HOVERED_TINT: f32 = 0.15;
/// How much of a message shows while it is sent.
pub(super) const SENDING: f32 = 0.6;

/// The timeline with all that lies under and over it, but for who is typing.
/// Fills its parent, a row or a column.
pub fn with_layers(timeline: &Entity<TimelineView>, cx: &App) -> Div {
    let view = timeline.read(cx);
    v_flex()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(hover_ground(timeline.downgrade()))
        .child(view.moving_layer.clone())
        // Cached: the composer's blinking cursor and typing redraw
        // the workspace, but not the messages unless the timeline
        // itself changed (#533).
        .child(
            timeline
                .clone()
                .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
        )
        .child(view.hover_layer.clone())
        .child(view.floats.clone())
}

/// What shows at a row while the pointer is on it.
#[derive(Clone)]
pub(super) struct HoverRow {
    pub event: Rc<EventItem>,
    pub available: Available,
    /// Drawn under the row.
    pub ground: Option<Hsla>,
    pub opacity: f32,
    /// Of a message that does not show it all the time.
    pub time: Option<SharedString>,
    pub bar: BarSide,
    /// Whether the bar offers the most used reactions.
    pub reactions: bool,
}

/// Which upper corner of the action bar its row notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BarSide {
    Left,
    Right,
}

/// The background under a row while the pointer is on it. One that is `tinted`
/// shows [`TINT`] already, and one that is highlighted a colour of its own.
pub(super) fn ground(theme: &Theme, tinted: bool, highlighted: bool, opacity: f32) -> Option<Hsla> {
    if highlighted {
        return None;
    }
    Some(if tinted {
        let (shown, wanted) = (TINT * opacity, HOVERED_TINT * opacity);
        theme.primary.opacity(hover::deepen(shown, wanted))
    } else {
        theme.list_hover.opacity(opacity)
    })
}

/// The rows of the last frame, shared with the elements that note their places.
#[derive(Clone, Default)]
pub(super) struct HoverRows(Rc<RefCell<hover::HoverRows<HoverRow>>>);

impl HoverRows {
    pub fn begin_frame(&self) {
        self.0.borrow_mut().begin_frame();
    }

    pub fn built(&self, row: usize, what: HoverRow) {
        self.0.borrow_mut().built(row, what);
    }

    /// Notes where its parent, a `relative` or `absolute` one without a border,
    /// is drawn. Takes no room.
    pub fn place(&self, row: usize, spot: Spot) -> AnyElement {
        let rows = self.0.clone();
        canvas(
            move |bounds, _, _| rows.borrow_mut().placed(row, spot, bounds),
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    fn get(&self, row: usize) -> Option<(HoverRow, hover::Places)> {
        let rows = self.0.borrow();
        let (what, places) = rows.get(row)?;
        Some((what.clone(), places))
    }
}

/// Fills the timeline and cuts off what hangs over its edge, as the list does.
pub(super) fn over_the_messages() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .overflow_hidden()
}

/// The background of the row under the pointer. It comes before the messages,
/// so it asks for the place while painting: all of them have theirs by then.
fn hover_ground(timeline: WeakEntity<TimelineView>) -> impl IntoElement {
    over_the_messages().child(
        canvas(
            |_, _, _| {},
            move |_, (), window, cx| {
                let ground = timeline.read_with(cx, |this, _| this.hover_ground());
                if let Some((bounds, color)) = ground.ok().flatten() {
                    // As round as a low row can be.
                    let round = radius::ROW.min(bounds.size.height / 2.);
                    window.paint_quad(fill(bounds, color).corner_radii(round));
                }
            },
        )
        .size_full(),
    )
}

/// The time, "Add Reaction" and the action bar of the row under the pointer.
pub(super) struct HoverLayer(pub WeakEntity<TimelineView>);

impl Render for HoverLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let timeline = self.0.clone();
        over_the_messages().child(
            canvas(
                // Built only here, after the rows have noted their places in this frame.
                move |bounds, window, cx| {
                    let drawn = timeline.update(cx, |this, cx| this.render_hover(bounds, cx));
                    let mut drawn = drawn.ok().flatten()?;
                    let room = Size::<AvailableSpace>::from(bounds.size);
                    drawn.prepaint_as_root(bounds.origin, room, window, cx);
                    Some(drawn)
                },
                |_, drawn: Option<AnyElement>, window, cx| {
                    if let Some(mut drawn) = drawn {
                        drawn.paint(window, cx);
                    }
                },
            )
            .size_full(),
        )
    }
}

/// The chips, notices and placeholders. Over the action bar, so not in the
/// timeline.
pub(super) struct Floats(pub WeakEntity<TimelineView>);

impl Render for Floats {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(cx, |this, cx| this.render_floats(window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl TimelineView {
    /// Where the action bar of row `ix` has its upper right corner.
    pub(super) fn bar_corner(&self, ix: usize, group_start: bool) -> AnyElement {
        div()
            .absolute()
            .top(px(model::action_bar_top(
                group_start,
                model::row_layout(self.layout, group_start).header_above,
            )))
            .right(px(12.))
            .child(self.hover_rows.place(ix, Spot::Bar))
            .into_any_element()
    }

    fn hover_ground(&self) -> Option<(Bounds<Pixels>, Hsla)> {
        let (what, places) = self.hover_rows.get(self.hover.row()?)?;
        places.row.zip(what.ground)
    }

    /// The row whose action bar shows: the pointer is on it, or its menu is open.
    fn bar_row(&self) -> Option<usize> {
        let menu = self.menu.as_ref().map(|(_, of)| {
            let id = of.event_id.as_deref()?;
            self.index.event_at(id)
        });
        self.hover.bar_row(menu)
    }

    /// What shows over the messages because of the pointer. `layer` is where
    /// they are drawn.
    fn render_hover(&self, layer: Bounds<Pixels>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let at = |place: Bounds<Pixels>| {
            div()
                .absolute()
                .left(place.left() - layer.left())
                .top(place.top() - layer.top())
                .w(place.size.width)
                .h(place.size.height)
        };
        let hovered = self.hover.row().and_then(|ix| {
            let (what, places) = self.hover_rows.get(ix)?;
            let time = places.time.zip(what.time).map(|(place, label)| {
                let timestamp_ms = what.event.timestamp_ms;
                at(place)
                    .id(ElementId::named_usize("hover-time", ix))
                    .line_height(place.size.height)
                    .whitespace_nowrap()
                    .text_size(fs(font_size::CAPTION2))
                    .text_color(theme.muted_foreground)
                    .tooltip(move |_, cx| full_time_tooltip(timestamp_ms, cx))
                    .child(label)
            });
            let add = places.add_reaction.map(|place| {
                let handler = self.action_handler(what.event.clone(), cx);
                at(place).child(actions::add_reaction(ix, &handler, &theme))
            });
            Some(
                over_the_messages()
                    .opacity(what.opacity)
                    .children(time)
                    .children(add),
            )
        });
        let bar = self.bar_row().and_then(|ix| {
            let (what, places) = self.hover_rows.get(ix)?;
            let corner = places.bar?.origin;
            let bar = self.action_bar(ix, &what.event, what.available, what.reactions, cx);
            let place = div()
                .absolute()
                .top(corner.y - layer.top())
                .opacity(what.opacity);
            Some(match what.bar {
                BarSide::Left => place.left(corner.x - layer.left()).child(bar),
                BarSide::Right => place.right(layer.right() - corner.x).child(bar),
            })
        });
        if hovered.is_none() && bar.is_none() {
            return None;
        }
        Some(
            div()
                .relative()
                .size_full()
                .children(hovered)
                .children(bar)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_under_the_pointer_gets_the_background_of_its_kind() {
        let theme = Theme::dark(None);
        assert_eq!(ground(&theme, false, false, 1.), Some(theme.list_hover));
        assert_eq!(ground(&theme, false, true, 1.), None);
        assert_eq!(ground(&theme, true, true, 1.), None);
        let tint = ground(&theme, true, false, 1.).expect("it is tinted");
        // With the tint of the row itself it is as deep as it should be.
        let both = tint.a + TINT * (1. - tint.a);
        assert!((both - HOVERED_TINT).abs() < 1e-3);
    }

    #[test]
    fn the_background_is_as_faint_as_a_message_on_its_way() {
        let theme = Theme::dark(None);
        let whole = ground(&theme, false, false, 1.).expect("it has one");
        let faint = ground(&theme, false, false, SENDING).expect("it has one");
        assert!((faint.a - whole.a * SENDING).abs() < 1e-6);
    }
}
