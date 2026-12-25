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

/// `views` are the places of native views among the batches of [`scene`].
fn parts(views: &[usize]) -> (Vec<f32>, Vec<f32>) {
    let scene = scene();
    let mut batches: Vec<_> = scene.batches().collect();
    assert_eq!(batches.len(), 6);
    for (index, &at) in views.iter().enumerate().rev() {
        batches.insert(at, PrimitiveBatch::NativeViews(index..index + 1));
    }
    // What is left of the frame before must not show.
    let (mut below, mut above) = (self::scene(), self::scene());
    split::split(&scene, batches.into_iter(), &mut below, &mut above);
    (drawn(&below), drawn(&above))
}

#[test]
fn what_is_drawn_after_the_view_lies_over_it() {
    assert_eq!(parts(&[2]), (vec![0., 1.], vec![2., 3., 4., 5.]));
    assert_eq!(parts(&[5]), (vec![0., 1., 2., 3., 4.], vec![5.]));
}

#[test]
fn a_view_under_or_over_everything_leaves_one_part_empty() {
    assert_eq!(parts(&[0]), (vec![], vec![0., 1., 2., 3., 4., 5.]));
    assert_eq!(parts(&[6]), (vec![0., 1., 2., 3., 4., 5.], vec![]));
}

#[test]
fn the_first_of_several_views_parts_it() {
    assert_eq!(parts(&[1, 4]), (vec![0.], vec![1., 2., 3., 4., 5.]));
}
