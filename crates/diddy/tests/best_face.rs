//! Which face of a family the text system takes: a part of `vendor/gpui_renderer_wgpu`. That
//! crate is not part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

#[path = "../../../vendor/gpui_renderer_wgpu/src/best_face.rs"]
mod best_face;

use best_face::{Face, NORMAL_WIDTH, Slant, best_face as best};

fn face(weight: u16) -> Face {
    Face {
        width: NORMAL_WIDTH,
        slant: Slant::Normal,
        weight,
    }
}

/// The weight of the face that is taken of a family with these weights.
fn weight_for(weights: &[u16], wanted: u16) -> u16 {
    let index = best(weights.iter().map(|weight| face(*weight)), face(wanted));
    weights[index.expect("a face")]
}

#[test]
fn the_weight_is_looked_for_as_css_says() {
    let family = [100, 300, 400, 500, 700, 900];
    for (wanted, taken) in [(400, 400), (450, 500), (500, 500), (600, 700), (800, 900)] {
        assert_eq!(weight_for(&family, wanted), taken, "{wanted}");
    }
    // Regular and medium prefer lighter to bold.
    assert_eq!(weight_for(&[300, 700], 400), 300);
    assert_eq!(weight_for(&[300, 700], 500), 300);
    // Light ones prefer lighter, bold ones bolder, over what is nearer on the other side.
    assert_eq!(weight_for(&[100, 400], 300), 100);
    assert_eq!(weight_for(&[500, 900], 600), 900);
    assert_eq!(weight_for(&[400], 100), 400);
    assert_eq!(weight_for(&[400], 900), 400);
}

#[test]
fn the_width_comes_before_the_slant_and_the_slant_before_the_weight() {
    let condensed = Face {
        width: 3,
        ..face(400)
    };
    let italic = Face {
        slant: Slant::Italic,
        ..face(700)
    };
    let oblique = Face {
        slant: Slant::Oblique,
        ..face(400)
    };
    let wanted_italic = Face {
        slant: Slant::Italic,
        ..face(400)
    };
    // A condensed face of the right weight does not beat a normal one.
    assert_eq!(best([condensed, face(700)], face(400)), Some(1));
    // An italic is taken for an italic although its weight is off.
    assert_eq!(best([face(400), italic], wanted_italic), Some(1));
    // Without an italic an oblique one, then an upright one.
    assert_eq!(best([face(400), oblique], wanted_italic), Some(1));
    assert_eq!(best([face(400)], wanted_italic), Some(0));
    assert_eq!(best([italic, face(400)], face(400)), Some(1));
    // Of two that are alike, the first.
    assert_eq!(best([face(400), face(400)], face(400)), Some(0));
    assert_eq!(best([], face(400)), None);
}

#[test]
fn a_normal_font_takes_the_narrower_width_and_an_expanded_one_the_wider() {
    let width = |width| Face { width, ..face(400) };
    assert_eq!(best([width(6), width(4)], face(400)), Some(1));
    assert_eq!(best([width(6), width(8)], width(7)), Some(1));
}
