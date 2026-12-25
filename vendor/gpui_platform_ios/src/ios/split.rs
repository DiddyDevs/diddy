//! Diddy patch: what GPUI draws, parted at the views of UIKit in it. Nothing of UIKit is in here:
//! `crates/diddy/tests/native_views.rs` compiles this file into a test, which runs on every system.

use gpui::{Bounds, ContentMask, PrimitiveBatch, ScaledPixels, Scene};

/// A scene in parts, each on a layer of its own over the one before, with native views between.
#[derive(Default)]
pub struct Parts {
    scenes: Vec<Scene>,
    used: usize,
    /// For each native view of the scene the part that lies right over it, from 1 on.
    over_view: Vec<usize>,
    /// Where the last part and the views under it have drawn something so far.
    taken: Vec<Bounds<ScaledPixels>>,
    /// The last part has a path, which does not tell where it is.
    somewhere: bool,
}

impl Parts {
    pub fn scenes(&self) -> &[Scene] {
        &self.scenes[..self.used]
    }

    pub fn over_view(&self) -> &[usize] {
        &self.over_view
    }

    /// Parts `scene`, whose `batches` come in the order they are drawn in, so that whatever covers
    /// something else still does. `place` says where the native view with an index is. Each layer
    /// costs memory and time: a view only begins a new part when the last one drew under it.
    pub fn split(
        &mut self,
        scene: &Scene,
        batches: impl Iterator<Item = PrimitiveBatch>,
        place: impl Fn(usize) -> Bounds<ScaledPixels>,
    ) {
        self.used = 0;
        self.over_view.clear();
        self.next();
        for batch in batches {
            match batch {
                PrimitiveBatch::NativeViews(range) => {
                    for view in range {
                        let place = place(view);
                        let free = !self.somewhere
                            && !self.taken.iter().any(|taken| taken.intersects(&place));
                        if self.used == 1 || !free {
                            self.next();
                        }
                        self.over_view.push(self.used - 1);
                        self.taken.push(place);
                    }
                }
                batch => self.draw(scene, batch),
            }
        }
    }

    fn next(&mut self) {
        if self.scenes.len() == self.used {
            self.scenes.push(Scene::default());
        }
        self.scenes[self.used].clear();
        self.used += 1;
        self.taken.clear();
        self.somewhere = false;
    }

    fn draw(&mut self, scene: &Scene, batch: PrimitiveBatch) {
        // What is under all views is never asked for.
        let notes = self.used > 1;
        let part = &mut self.scenes[self.used - 1];
        let taken = &mut self.taken;
        let mut note = |bounds: &Bounds<ScaledPixels>, mask: &ContentMask<ScaledPixels>| {
            if notes {
                taken.push(bounds.intersect(&mask.bounds));
            }
        };
        macro_rules! copy {
            ($kind:ident, $range:expr) => {{
                let drawn = &scene.$kind[$range];
                for one in drawn {
                    note(&one.bounds, &one.content_mask);
                }
                part.$kind.extend_from_slice(drawn);
            }};
        }
        match batch {
            PrimitiveBatch::Shadows(range) => copy!(shadows, range),
            PrimitiveBatch::Quads(range) => copy!(quads, range),
            PrimitiveBatch::Paths(range) => {
                self.somewhere = true;
                part.paths.extend_from_slice(&scene.paths[range]);
            }
            PrimitiveBatch::Underlines(range) => copy!(underlines, range),
            PrimitiveBatch::MonochromeSprites { range, .. } => copy!(monochrome_sprites, range),
            PrimitiveBatch::SubpixelSprites { range, .. } => copy!(subpixel_sprites, range),
            PrimitiveBatch::PolychromeSprites { range, .. } => copy!(polychrome_sprites, range),
            PrimitiveBatch::Surfaces(range) => copy!(surfaces, range),
            PrimitiveBatch::NativeViews(_) => {}
        }
    }
}
