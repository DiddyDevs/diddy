//! Rows of one height inside a scrolling `div`, of which only those in sight
//! are built. For a part of a page: GPUI's `uniform_list` and `list` scroll
//! themselves, so neither can stand between other content that scrolls along.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, Element, ElementId, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, ScrollHandle, Style, Window, point, px, relative, size,
};

/// Rows built beyond each edge of what is in sight, so that Tab finds the next
/// one.
const OVERDRAW: usize = 2;

type Build = Box<dyn Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement>>;

pub struct VirtualRows {
    count: usize,
    row: Pixels,
    gap: Pixels,
    scroll: ScrollHandle,
    build: Build,
}

/// `count` rows of height `row`, `gap` apart, drawn by `build` as they come
/// into sight.
pub fn virtual_rows<V: 'static>(
    count: usize,
    row: Pixels,
    gap: Pixels,
    scroll: &ScrollHandle,
    cx: &mut Context<V>,
    build: impl Fn(&mut V, Range<usize>, &mut Window, &mut Context<V>) -> Vec<AnyElement> + 'static,
) -> VirtualRows {
    VirtualRows {
        count,
        row,
        gap,
        scroll: scroll.clone(),
        build: Box::new(cx.processor(build)),
    }
}

/// The height of all rows together.
fn height(count: usize, row: f32, gap: f32) -> f32 {
    count as f32 * row + count.saturating_sub(1) as f32 * gap
}

/// The rows to build when `top..bottom` is in sight, measured from the top of
/// the first row.
fn rows_in_sight(count: usize, row: f32, gap: f32, top: f32, bottom: f32) -> Range<usize> {
    let step = row + gap;
    if count == 0 || step <= 0. || bottom <= top {
        return 0..0;
    }
    // Keep an entry point for Tab and Shift-Tab when the whole section
    // starts below or ends above the visible part of the page.
    if bottom <= 0. {
        return 0..1;
    }
    if top >= height(count, row, gap) {
        return count - 1..count;
    }
    let first = (top.max(0.) / step) as usize;
    let end = (bottom / step).ceil() as usize;
    first.saturating_sub(OVERDRAW)..end.saturating_add(OVERDRAW).min(count)
}

/// Move as little as possible to reveal the newly focused row. For a viewport
/// shorter than a row, reveal its top without bouncing between both edges.
fn reveal(top: f32, bottom: f32, viewport: f32) -> f32 {
    if viewport <= 0. {
        return 0.;
    }
    if top < 0. || bottom - top >= viewport {
        -top
    } else {
        (viewport - bottom).min(0.)
    }
}

impl IntoElement for VirtualRows {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for VirtualRows {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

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
        let row = f32::from(self.row);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = px(height(self.count, row, f32::from(self.gap))).into();
        style.flex_shrink = 0.;
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let row = self.row;
        // What the scrolling parents leave to be seen.
        let clip = window.content_mask().bounds;
        let range = rows_in_sight(
            self.count,
            f32::from(row),
            f32::from(self.gap),
            f32::from(clip.top() - bounds.top()),
            f32::from(clip.bottom() - bounds.top()),
        );
        let available = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::MinContent,
        );
        let mut rows = (self.build)(range.clone(), window, cx);
        for (index, element) in range.zip(&mut rows) {
            let top = (row + self.gap) * index as f32;
            let origin = bounds.origin + point(px(0.), top);
            let focused = element.prepaint_as_root(origin, available, window, cx);
            if focused.is_some() && window.last_input_was_keyboard() {
                let delta = reveal(
                    f32::from(origin.y - clip.top()),
                    f32::from(origin.y + row - clip.top()),
                    f32::from(clip.size.height),
                );
                if delta.abs() >= 1. {
                    let scroll = self.scroll.clone();
                    window.on_next_frame(move |window, _| {
                        let offset = scroll.offset();
                        let y = (offset.y + px(delta)).clamp(-scroll.max_offset().y, px(0.));
                        if y != offset.y {
                            scroll.set_offset(point(offset.x, y));
                            window.refresh();
                        }
                    });
                }
            }
        }
        rows
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        rows: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in rows {
            row.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_rows_in_sight_are_built() {
        // 1,000 rows of 56 in 600 of window.
        assert_eq!(rows_in_sight(1000, 56., 0., 0., 600.), 0..13);
        assert_eq!(rows_in_sight(1000, 56., 0., 5600., 6200.), 98..113);
        // The content above them, and the end of the list.
        assert_eq!(rows_in_sight(1000, 56., 0., -300., 300.), 0..8);
        assert_eq!(rows_in_sight(1000, 56., 0., 55_600., 56_200.), 990..1000);
        // A gap moves every row after the first.
        assert_eq!(rows_in_sight(100, 36., 2., 380., 620.), 8..19);
    }

    #[test]
    fn only_the_nearest_row_is_reachable_in_an_offscreen_section() {
        assert_eq!(rows_in_sight(10, 56., 0., -700., -100.), 0..1);
        assert_eq!(rows_in_sight(10, 56., 0., 560., 1160.), 9..10);
        assert_eq!(rows_in_sight(0, 56., 0., 0., 600.), 0..0);
        assert_eq!(rows_in_sight(10, 56., 0., 0., 0.), 0..0);
    }

    #[test]
    fn tab_reveals_only_as_much_as_needed() {
        assert_eq!(reveal(0., 56., 80.), 0.);
        assert_eq!(reveal(-10., 46., 80.), 10.);
        assert_eq!(reveal(40., 96., 80.), -16.);
        assert_eq!(reveal(0., 56., 32.), 0.);
        assert_eq!(reveal(40., 96., 32.), -40.);
    }

    #[test]
    fn the_gaps_lie_between_the_rows() {
        assert_eq!(height(0, 36., 2.), 0.);
        assert_eq!(height(1, 36., 2.), 36.);
        assert_eq!(height(3, 36., 2.), 112.);
    }
}
