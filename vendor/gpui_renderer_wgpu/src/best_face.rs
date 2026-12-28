//! Diddy patch: which face of a family a font asks for, as CSS says (CSS Fonts, "font style
//! matching"): the closest width first, then the style, then the weight. Upstream asks
//! `font-kit` on Linux, which brings FreeType for nothing else.

/// Width of a face, from 1 (ultra condensed) to 9 (ultra expanded).
pub const NORMAL_WIDTH: u8 = 5;

/// Slant of a face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slant {
    Normal,
    Italic,
    Oblique,
}

/// What a face is, or what is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Face {
    pub width: u8,
    pub slant: Slant,
    /// From 1 to 1000; 400 is regular, 700 bold.
    pub weight: u16,
}

/// The first of `faces` that is closest to `wanted`, `None` if there are none.
pub fn best_face(faces: impl IntoIterator<Item = Face>, wanted: Face) -> Option<usize> {
    faces
        .into_iter()
        .enumerate()
        .min_by_key(|(_, face)| {
            (
                width_rank(face.width, wanted.width),
                slant_rank(face.slant, wanted.slant),
                weight_rank(face.weight, wanted.weight),
            )
        })
        .map(|(index, _)| index)
}

/// A condensed or normal font looks for narrower faces first, an expanded one for wider ones.
fn width_rank(width: u8, wanted: u8) -> (u8, u8) {
    let wrong_side = if wanted <= NORMAL_WIDTH {
        width > wanted
    } else {
        width < wanted
    };
    (u8::from(wrong_side), width.abs_diff(wanted))
}

fn slant_rank(slant: Slant, wanted: Slant) -> u8 {
    let order = match wanted {
        Slant::Normal => [Slant::Normal, Slant::Oblique, Slant::Italic],
        Slant::Italic => [Slant::Italic, Slant::Oblique, Slant::Normal],
        Slant::Oblique => [Slant::Oblique, Slant::Italic, Slant::Normal],
    };
    order
        .iter()
        .position(|one| *one == slant)
        .map_or(3, |at| at as u8)
}

fn weight_rank(weight: u16, wanted: u16) -> (u8, u16) {
    let group = match wanted {
        // Regular and medium: up to medium first, then lighter, then bolder.
        400..=500 if (wanted..=500).contains(&weight) => 0,
        400..=500 if weight < wanted => 1,
        400..=500 => 2,
        // Light fonts look for lighter faces first, bold ones for bolder faces.
        ..400 => u8::from(weight > wanted),
        _ => u8::from(weight < wanted),
    };
    (group, weight.abs_diff(wanted))
}
