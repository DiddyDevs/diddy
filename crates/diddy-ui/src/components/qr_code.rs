//! Draws a QR code from a grid of modules.

use diddy_core::QrImage;
use gpui::{Bounds, IntoElement, Styled, canvas, fill, point, px, size, white};

/// Quiet zone around the code, in modules. The spec asks for four; scanners
/// need it to find the code's edge.
const QUIET_ZONE: usize = 4;

/// Black on white whatever the theme, because scanners expect that contrast.
/// `module` is the edge of one module in pixels; whole pixels keep it crisp.
pub fn qr_code(image: &QrImage, module: f32) -> impl IntoElement {
    let image = image.clone();
    let modules = image.width() + 2 * QUIET_ZONE;
    let total = px(module * modules as f32);
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            window.paint_quad(fill(bounds, white()));
            for y in 0..image.width() {
                for (start, len) in dark_runs(&image, y) {
                    let origin = bounds.origin
                        + point(
                            px(module * (start + QUIET_ZONE) as f32),
                            px(module * (y + QUIET_ZONE) as f32),
                        );
                    window.paint_quad(fill(
                        Bounds::new(origin, size(px(module * len as f32), px(module))),
                        gpui::black(),
                    ));
                }
            }
        },
    )
    .size(total)
}

/// Consecutive dark modules of row `y` as `(start, length)`, so one quad
/// covers a whole run.
pub fn dark_runs(image: &QrImage, y: usize) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start = None;
    for x in 0..=image.width() {
        let dark = image.is_dark(x, y);
        match (dark, start) {
            (true, None) => start = Some(x),
            (false, Some(from)) => {
                runs.push((from, x - from));
                start = None;
            }
            _ => {}
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_adjacent_dark_modules() {
        let image = QrImage::from_modules(
            5,
            [
                [true, true, false, true, true],
                [false, false, false, false, false],
                [true, true, true, true, true],
                [false, true, false, true, false],
                [false, false, false, false, true],
            ]
            .concat(),
        )
        .expect("5x5");
        assert_eq!(dark_runs(&image, 0), [(0, 2), (3, 2)]);
        assert!(dark_runs(&image, 1).is_empty());
        assert_eq!(dark_runs(&image, 2), [(0, 5)]);
        assert_eq!(dark_runs(&image, 3), [(1, 1), (3, 1)]);
        assert_eq!(dark_runs(&image, 4), [(4, 1)]);
    }
}
