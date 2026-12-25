//! Diddy patch: what GPUI draws, parted at the views of UIKit in it. Nothing of UIKit is in here:
//! `crates/diddy/tests/native_views.rs` compiles this file into a test, which runs on every system.

use gpui::{PrimitiveBatch, Scene};

/// Puts what is drawn before the first native view of `batches`, those of `scene`, into `below`,
/// and what is drawn after it into `above`. The batches come in the order they are drawn in, so
/// whatever covers something else still does.
pub fn split(
    scene: &Scene,
    batches: impl Iterator<Item = PrimitiveBatch>,
    below: &mut Scene,
    above: &mut Scene,
) {
    below.clear();
    above.clear();
    let mut part = below;
    let mut above = Some(above);
    for batch in batches {
        match batch {
            PrimitiveBatch::NativeViews(_) => {
                if let Some(above) = above.take() {
                    part = above;
                }
            }
            PrimitiveBatch::Shadows(range) => {
                part.shadows.extend_from_slice(&scene.shadows[range]);
            }
            PrimitiveBatch::Quads(range) => part.quads.extend_from_slice(&scene.quads[range]),
            PrimitiveBatch::Paths(range) => part.paths.extend_from_slice(&scene.paths[range]),
            PrimitiveBatch::Underlines(range) => {
                part.underlines.extend_from_slice(&scene.underlines[range]);
            }
            PrimitiveBatch::MonochromeSprites { range, .. } => {
                let sprites = &scene.monochrome_sprites[range];
                part.monochrome_sprites.extend_from_slice(sprites);
            }
            PrimitiveBatch::SubpixelSprites { range, .. } => {
                let sprites = &scene.subpixel_sprites[range];
                part.subpixel_sprites.extend_from_slice(sprites);
            }
            PrimitiveBatch::PolychromeSprites { range, .. } => {
                let sprites = &scene.polychrome_sprites[range];
                part.polychrome_sprites.extend_from_slice(sprites);
            }
            PrimitiveBatch::Surfaces(range) => {
                part.surfaces.extend_from_slice(&scene.surfaces[range]);
            }
        }
    }
}
