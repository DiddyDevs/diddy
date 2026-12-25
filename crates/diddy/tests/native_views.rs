//! How the app for iPhone parts what GPUI draws at a view of UIKit, such as the glass of the tab
//! bar (`vendor/gpui_platform_ios`). That crate is not part of the workspace, so its own tests do
//! not run.

use gpui::{
    Bounds, ContentMask, PrimitiveBatch, Quad, ScaledPixels, Scene, Underline, black, point, size,
};

#[path = "../../../vendor/gpui_platform_ios/src/ios/split.rs"]
mod split;

fn bounds(x: f32) -> Bounds<ScaledPixels> {
    Bounds {
        origin: point(ScaledPixels::from(x), ScaledPixels::from(0.)),
        size: size(ScaledPixels::from(100.), ScaledPixels::from(100.)),
    }
}

fn quad(x: f32) -> Quad {
    Quad {
        bounds: bounds(x),
        content_mask: ContentMask { bounds: bounds(x) },
        ..Quad::default()
    }
}

fn underline(x: f32) -> Underline {
    Underline {
        order: 0,
        pad: 0,
        bounds: bounds(x),
        content_mask: ContentMask { bounds: bounds(x) },
        color: black(),
        thickness: ScaledPixels::from(1.),
        wavy: false.into(),
    }
}

/// Quads and underlines in turns, each over the one before: a batch for each.
fn scene() -> Scene {
    let mut scene = Scene::default();
    for x in [0., 2., 4.] {
        scene.insert_primitive(quad(x));
        scene.insert_primitive(underline(x + 1.));
    }
    scene.finish();
    scene
}

/// The places of what is in it, in the order it is drawn in.
fn drawn(scene: &Scene) -> Vec<f32> {
    let mut places = Vec::new();
    for batch in scene.batches() {
        match batch {
            PrimitiveBatch::Quads(range) => {
                places.extend(scene.quads[range].iter().map(|quad| quad.bounds));
            }
            PrimitiveBatch::Underlines(range) => {
                places.extend(scene.underlines[range].iter().map(|line| line.bounds));
            }
            other => panic!("{other:?}"),
        }
    }
    places.iter().map(|at| at.origin.x.as_f32()).collect()
}

/// The parts of [`scene`] with native views among its batches: before which batch, and where.
fn parts(views: &[(usize, f32)]) -> (Vec<Vec<f32>>, Vec<usize>) {
    let scene = scene();
    let mut batches: Vec<_> = scene.batches().collect();
    assert_eq!(batches.len(), 6);
    for (index, (at, _)) in views.iter().enumerate().rev() {
        batches.insert(*at, PrimitiveBatch::NativeViews(index..index + 1));
    }
    let mut parts = split::Parts::default();
    // What is left of the frame before must not show.
    parts.split(&scene, scene.batches(), |_| unreachable!("no views"));
    assert_eq!(parts.scenes().len(), 1);
    parts.split(&scene, batches.into_iter(), |view| bounds(views[view].1));
    let drawn = parts.scenes().iter().map(drawn).collect();
    (drawn, parts.over_view().to_vec())
}

const FAR: f32 = 1000.;

#[test]
fn what_is_drawn_after_the_view_lies_over_it() {
    let (drawn, over) = parts(&[(2, 0.)]);
    assert_eq!(drawn, [vec![0., 1.], vec![2., 3., 4., 5.]]);
    assert_eq!(over, [1]);
}

#[test]
fn a_view_under_or_over_everything_leaves_one_part_empty() {
    let all = vec![0., 1., 2., 3., 4., 5.];
    assert_eq!(parts(&[(0, 0.)]).0, [vec![], all.clone()]);
    assert_eq!(parts(&[(6, 0.)]).0, [all, vec![]]);
}

#[test]
fn a_view_over_what_covers_another_one_has_a_part_of_its_own() {
    let (drawn, over) = parts(&[(1, 0.), (4, 0.)]);
    assert_eq!(drawn, [vec![0.], vec![1., 2., 3.], vec![4., 5.]]);
    assert_eq!(over, [1, 2]);
}

#[test]
fn views_side_by_side_share_a_layer() {
    // Nothing was drawn between them where the second one is.
    let (drawn, over) = parts(&[(1, 0.), (4, FAR)]);
    assert_eq!(drawn, [vec![0.], vec![1., 2., 3., 4., 5.]]);
    assert_eq!(over, [1, 1]);
    // Two in a row, and a third one on top of the second.
    let (drawn, over) = parts(&[(6, 0.), (6, FAR), (6, FAR)]);
    assert_eq!(drawn.len(), 3);
    assert_eq!(over, [1, 1, 2]);
}
