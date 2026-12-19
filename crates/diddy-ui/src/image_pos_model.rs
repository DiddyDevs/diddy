//! Where a picture with a focal point and zoom (`imagePos` of nameplates
//! and banners) is drawn in its box, as the previous client's
//! `positionedImgStyle` does it: the picture covers the box, the focal
//! point decides how the overflow is split between the sides, and a zoom
//! above 1 scales the picture around that point. The box always stays
//! covered. Plain functions, drawn by `views/positioned_image.rs`.

use diddy_core::profile::ImagePos;

/// A rectangle relative to the box's top left corner, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The focal point (0..=1 on each axis) and zoom (1..=3); no position is the
/// middle without zoom.
pub fn focus(pos: Option<ImagePos>) -> (f32, f32, f32) {
    match pos {
        Some(pos) => (
            (pos.x.clamp(0., 100.) / 100.) as f32,
            (pos.y.clamp(0., 100.) / 100.) as f32,
            pos.zoom.clamp(1., 3.) as f32,
        ),
        None => (0.5, 0.5, 1.),
    }
}

/// Where a picture of `natural` size (any unit, only the ratio counts) is
/// drawn in a box of `size` pixels.
pub fn placement(size: (f32, f32), natural: (f32, f32), pos: Option<ImagePos>) -> Placement {
    let (width, height) = (size.0.max(0.), size.1.max(0.));
    let (natural_width, natural_height) = (natural.0.max(1.), natural.1.max(1.));
    let (fx, fy, zoom) = focus(pos);
    // object-fit: cover
    let scale = (width / natural_width).max(height / natural_height);
    let (drawn_width, drawn_height) = (natural_width * scale, natural_height * scale);
    // object-position: the focal point's share of the overflow
    let left = (width - drawn_width) * fx;
    let top = (height - drawn_height) * fy;
    // transform: scale(zoom) around the same point of the box
    let (origin_x, origin_y) = (width * fx, height * fy);
    Placement {
        x: origin_x + (left - origin_x) * zoom,
        y: origin_y + (top - origin_y) * zoom,
        width: drawn_width * zoom,
        height: drawn_height * zoom,
    }
}

/// The corner radius a box of `width` × `height` pixels can show: never more
/// than half its shorter side, so the corners of a thin row do not overlap.
pub fn clamped_radius(radius: f32, width: f32, height: f32) -> f32 {
    radius.clamp(0., width.min(height).max(0.) / 2.)
}

/// The middle of the picture, without zoom.
pub const DEFAULT_POS: ImagePos = ImagePos {
    x: 50.,
    y: 50.,
    zoom: 1.,
};

/// Zoom steps of the "Visible part" editor's minus and plus buttons.
pub const ZOOM_STEP: f64 = 0.25;

/// The position after dragging the picture by `delta` pixels in a box of
/// `size`, from `start`, as the previous client's `PositionEditor`: the
/// picture follows the pointer, so the focal point moves the other way, by
/// as many percent as the picture can move on that axis. An axis without
/// room to move stays.
pub fn dragged(
    start: ImagePos,
    delta: (f32, f32),
    size: (f32, f32),
    natural: (f32, f32),
) -> ImagePos {
    let (natural_width, natural_height) = (natural.0.max(1.), natural.1.max(1.));
    let scale = (size.0 / natural_width).max(size.1 / natural_height);
    let zoom = start.zoom.clamp(1., 3.);
    // Pixels on screen per percent of focal point.
    let per_percent = |natural: f32, side: f32| {
        let overflow = f64::from((natural * scale - side).max(0.));
        (zoom * overflow + f64::from(side) * (zoom - 1.)) / 100.
    };
    let step = |from: f64, by: f32, per: f64| {
        if per > 0.01 {
            round1((from - f64::from(by) / per).clamp(0., 100.))
        } else {
            from
        }
    };
    ImagePos {
        x: step(start.x, delta.0, per_percent(natural_width, size.0)),
        y: step(start.y, delta.1, per_percent(natural_height, size.1)),
        zoom: start.zoom,
    }
}

/// The zoom one step in or out, kept within 1..=3.
pub fn zoom_by(pos: ImagePos, steps: f64) -> ImagePos {
    ImagePos {
        zoom: ((pos.zoom + steps * ZOOM_STEP) * 100.)
            .round()
            .clamp(100., 300.)
            / 100.,
        ..pos
    }
}

/// The zoom as the editor shows it: "1.5x".
pub fn zoom_label(pos: Option<ImagePos>) -> String {
    format!("{:.1}x", pos.unwrap_or(DEFAULT_POS).zoom.clamp(1., 3.))
}

fn round1(value: f64) -> f64 {
    (value * 10.).round() / 10.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(x: f64, y: f64, zoom: f64) -> Option<ImagePos> {
        Some(ImagePos { x, y, zoom })
    }

    #[test]
    fn a_corner_radius_never_exceeds_half_the_shorter_side() {
        assert_eq!(clamped_radius(12., 300., 36.), 12.);
        assert_eq!(clamped_radius(12., 300., 20.), 10.);
        assert_eq!(clamped_radius(12., 8., 300.), 4.);
        assert_eq!(clamped_radius(-3., 300., 36.), 0.);
        assert_eq!(clamped_radius(12., 0., 36.), 0.);
    }

    fn covers(p: Placement, size: (f32, f32)) -> bool {
        p.x <= 0.001
            && p.y <= 0.001
            && p.x + p.width >= size.0 - 0.001
            && p.y + p.height >= size.1 - 0.001
    }

    #[test]
    fn without_a_position_the_picture_covers_the_box_centred() {
        // A square picture in a 560 × 80 nameplate: as wide as the row,
        // the overflow split evenly above and below.
        let p = placement((560., 80.), (100., 100.), None);
        assert_eq!(
            p,
            Placement {
                x: 0.,
                y: -240.,
                width: 560.,
                height: 560.
            }
        );
    }

    #[test]
    fn the_focal_point_picks_the_visible_part() {
        let top = placement((560., 80.), (100., 100.), pos(50., 0., 1.));
        assert_eq!((top.x, top.y), (0., 0.));
        let bottom = placement((560., 80.), (100., 100.), pos(50., 100., 1.));
        assert_eq!(bottom.y, -480.);
        // A wide panorama overflows sideways instead.
        let right = placement((200., 100.), (400., 100.), pos(100., 50., 1.));
        assert_eq!((right.x, right.y, right.width), (-200., 0., 400.));
    }

    #[test]
    fn zoom_scales_around_the_focal_point_and_still_covers() {
        let size = (560., 80.);
        let zoomed = placement(size, (100., 100.), pos(50., 50., 2.));
        assert_eq!(zoomed.width, 1120.);
        // The focal point stays where it was.
        assert_eq!(zoomed.x + zoomed.width * 0.5, 280.);
        assert_eq!(zoomed.y + zoomed.height * 0.5, 40.);
        for (x, y) in [(0., 0.), (100., 100.), (30., 80.)] {
            assert!(covers(placement(size, (300., 200.), pos(x, y, 3.)), size));
            assert!(covers(placement(size, (300., 200.), pos(x, y, 1.)), size));
        }
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        assert_eq!(focus(pos(-5., 140., 9.)), (0., 1., 3.));
        assert_eq!(focus(pos(50., 50., 0.2)), (0.5, 0.5, 1.));
        // Empty sizes still give a finite rectangle.
        let p = placement((0., 0.), (0., 0.), None);
        assert!(p.width.is_finite() && p.height.is_finite());
    }

    #[test]
    fn dragging_moves_the_picture_with_the_pointer() {
        let start = DEFAULT_POS;
        // A square picture in a 420 × 60 box: 360 px to move vertically,
        // none sideways.
        let moved = dragged(start, (30., 36.), (420., 60.), (100., 100.));
        assert_eq!(moved.x, 50.);
        // Down by 36 px of 360 shows more of the top: 10 % up.
        assert_eq!(moved.y, 40.);
        assert_eq!(moved.zoom, 1.);
        // Zoomed in, sideways has room too.
        let zoomed = dragged(
            ImagePos { zoom: 2., ..start },
            (-42., 0.),
            (420., 60.),
            (100., 100.),
        );
        assert!(zoomed.x > 50.);
        // Never past the edges.
        let far = dragged(start, (0., -10_000.), (420., 60.), (100., 100.));
        assert_eq!(far.y, 100.);
    }

    #[test]
    fn zoom_steps_stay_between_one_and_three() {
        let pos = zoom_by(DEFAULT_POS, 1.);
        assert_eq!(pos.zoom, 1.25);
        assert_eq!((pos.x, pos.y), (50., 50.));
        assert_eq!(zoom_by(pos, -4.).zoom, 1.);
        assert_eq!(zoom_by(ImagePos { zoom: 2.9, ..pos }, 1.).zoom, 3.);
        assert_eq!(zoom_label(None), "1.0x");
        assert_eq!(zoom_label(Some(ImagePos { zoom: 1.5, ..pos })), "1.5x");
    }
}
