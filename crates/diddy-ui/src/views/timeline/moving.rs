//! Moving pictures and playing videos, drawn under the messages in a view of
//! their own.
//!
//! Each of their frames would otherwise draw every visible message again: the
//! timeline is drawn as a whole. A row leaves the place of its picture empty
//! and notes it (`moving_layer_model`); [`MovingLayer`] paints the frames
//! there, and only it is drawn again for them. What a row draws over its
//! picture, the controls of a video, the time, a button, stays over it.
//!
//! The places are noted while the messages are prepared for painting and read
//! while the layer is painted, which comes later: a frame that moves the
//! messages moves the pictures with them.

use std::cell::RefCell;
use std::rc::Rc;

use diddy_core::MediaSourceRef;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ContentMask, Context, Corners, Hsla, ObjectFit, Pixels, RenderImage,
    WeakEntity, Window, canvas, fill, px,
};

use super::TimelineView;
use super::layers::over_the_messages;
use crate::animations::{self, Moving, Reel};
use crate::components::sheet;
use crate::media_model::PICTURE_RADIUS;
use crate::moving_layer_model::{Beneath, Depth};
use crate::theme::{monochrome_pictures, pictures_rest};
use crate::video_player::{self, VideoPlayback};

/// What of a message changes by itself.
#[derive(Clone)]
pub(in crate::views) enum Moves {
    /// A film that is loaded, its frames at most this many pixels long.
    Film(Reel, u32),
    /// The video that plays.
    Video(MediaSourceRef),
}

#[derive(Clone)]
enum Paint {
    Fill(Hsla, Corners<Pixels>),
    Picture(Moves),
}

#[derive(Clone)]
struct Placed {
    bounds: Bounds<Pixels>,
    /// What cuts it off in its row.
    mask: ContentMask<Pixels>,
    paint: Paint,
}

/// What the rows of the last frame noted, shared with the elements that note it.
#[derive(Clone, Default)]
pub(super) struct MovingRows(Rc<RefCell<Beneath<Placed>>>);

impl MovingRows {
    pub fn begin_frame(&self) {
        self.0.borrow_mut().begin_frame();
    }

    /// The way under the messages for what `moves` in row `row`.
    pub fn lift(&self, row: usize, moves: Moves) -> Lift {
        Lift {
            rows: self.clone(),
            row,
            moves,
        }
    }
}

/// What a row with something that moves hands to the layer.
#[derive(Clone)]
pub(in crate::views) struct Lift {
    rows: MovingRows,
    row: usize,
    moves: Moves,
}

impl Lift {
    pub fn moves(&self) -> &Moves {
        &self.moves
    }

    /// The colour of its parent, a `relative` or `absolute` one with a border
    /// of `border`, painted under the messages.
    pub fn fill(
        &self,
        depth: Depth,
        color: Hsla,
        corners: Corners<Pixels>,
        border: Pixels,
    ) -> AnyElement {
        self.note(depth, Paint::Fill(color, corners), border)
    }

    /// The frames, over all of its parent, cut to its round corners of
    /// [`PICTURE_RADIUS`] and to its shape.
    pub fn picture(&self) -> AnyElement {
        let paint = Paint::Picture(self.moves.clone());
        self.note(Depth::Picture, paint, px(0.))
    }

    fn note(&self, depth: Depth, paint: Paint, border: Pixels) -> AnyElement {
        let (rows, row) = (self.rows.clone(), self.row);
        canvas(
            move |bounds, window, _| {
                let placed = Placed {
                    bounds,
                    mask: window.content_mask(),
                    paint,
                };
                rows.0.borrow_mut().place(row, depth, placed);
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top(-border)
        .left(-border)
        .right(-border)
        .bottom(-border)
        .into_any_element()
    }
}

/// Paints what the rows noted. It comes before the messages.
pub(super) struct MovingLayer {
    pub rows: MovingRows,
    pub timeline: WeakEntity<TimelineView>,
}

impl Render for MovingLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows.clone();
        let timeline = self.timeline.clone();
        // Known while the view is laid out, not while it is painted.
        let covered = sheet::covers_this();
        over_the_messages().child(
            canvas(
                |_, _, _| {},
                move |_, (), window, cx| {
                    let placed: Vec<Placed> = rows.0.borrow().painted().cloned().collect();
                    let mut gone = false;
                    for placed in placed {
                        // One beside the screen is not decoded.
                        if !placed.bounds.intersects(&placed.mask.bounds) {
                            continue;
                        }
                        window.with_content_mask(Some(placed.mask), |window| {
                            gone |= !paint(placed.bounds, placed.paint, covered, window, cx);
                        });
                    }
                    // Put away or stopped since its row was drawn: the row says so.
                    if gone {
                        let timeline = timeline.clone();
                        cx.defer(move |cx| {
                            timeline.update(cx, |_, cx| cx.notify()).ok();
                        });
                    }
                },
            )
            .size_full(),
        )
    }
}

/// Returns whether there was something to paint.
fn paint(
    bounds: Bounds<Pixels>,
    paint: Paint,
    covered: bool,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let frame = match paint {
        Paint::Fill(color, corners) => {
            let corners = corners.clamp_radii_for_quad_size(bounds.size);
            window.paint_quad(fill(bounds, color).corner_radii(corners));
            return true;
        }
        Paint::Picture(Moves::Film(reel, side)) => {
            let view = Some(window.current_view());
            match animations::moving_under(&reel, side, view, covered, cx) {
                Moving::Ready(frame) => Some(frame),
                Moving::Loading | Moving::Failed => None,
            }
        }
        Paint::Picture(Moves::Video(source)) => {
            let scale = window.scale_factor();
            let size = (
                f32::from(bounds.size.width) * scale,
                f32::from(bounds.size.height) * scale,
            );
            video_player::painted(&source, size, window, cx);
            match video_player::playback(&source, cx) {
                VideoPlayback::Active { frame, .. } => frame,
                _ => None,
            }
        }
    };
    let Some(frame) = frame else {
        return false;
    };
    paint_frame(bounds, frame, window);
    true
}

/// As `theme::img` draws a picture that is to be seen whole.
fn paint_frame(bounds: Bounds<Pixels>, frame: std::sync::Arc<RenderImage>, window: &mut Window) {
    if pictures_rest() {
        return;
    }
    let drawn = ObjectFit::Contain.get_bounds(bounds, frame.size(0));
    let corners = Corners::all(px(PICTURE_RADIUS));
    window
        .paint_image(bounds, drawn, corners, frame, 0, monochrome_pictures())
        .ok();
}
