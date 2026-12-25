#![cfg_attr(target_family = "wasm", allow(dead_code))]
//! How a video is turned before it is shown. A phone always records along its
//! long side and only notes in the track how it was held.

/// Clockwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Turn {
    #[default]
    None,
    Quarter,
    Half,
    ThreeQuarters,
}

impl Turn {
    /// From `a`, `b`, `c` and `d` of the track's matrix. Anything but a turn
    /// by a right angle is shown as it is.
    pub(crate) fn from_matrix(a: i32, b: i32, c: i32, d: i32) -> Self {
        match (a.signum(), b.signum(), c.signum(), d.signum()) {
            (0, 1, -1, 0) => Self::Quarter,
            (-1, 0, 0, -1) => Self::Half,
            (0, -1, 1, 0) => Self::ThreeQuarters,
            _ => Self::None,
        }
    }

    /// What a size (or a limit for one) is on the other side of the turn.
    pub(crate) fn size<T>(self, (width, height): (T, T)) -> (T, T) {
        match self {
            Self::None | Self::Half => (width, height),
            Self::Quarter | Self::ThreeQuarters => (height, width),
        }
    }

    /// Turns a BGRA picture of `size` into `out`.
    pub(crate) fn apply(self, picture: &[u8], size: (u32, u32), out: &mut Vec<u8>) {
        let (width, height) = (size.0 as usize, size.1 as usize);
        let pixels = picture.as_chunks::<4>().0;
        out.clear();
        out.reserve(picture.len());
        let mut put = |x: usize, y: usize| out.extend_from_slice(&pixels[y * width + x]);
        match self {
            Self::None => out.extend_from_slice(picture),
            Self::Half => out.extend(pixels.iter().rev().flatten()),
            Self::Quarter => {
                for x in 0..width {
                    for y in (0..height).rev() {
                        put(x, y);
                    }
                }
            }
            Self::ThreeQuarters => {
                for x in (0..width).rev() {
                    for y in 0..height {
                        put(x, y);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: i32 = 1 << 16;

    #[test]
    fn the_matrix_says_how_the_phone_was_held() {
        assert_eq!(Turn::from_matrix(ONE, 0, 0, ONE), Turn::None);
        assert_eq!(Turn::from_matrix(0, ONE, -ONE, 0), Turn::Quarter);
        assert_eq!(Turn::from_matrix(-ONE, 0, 0, -ONE), Turn::Half);
        assert_eq!(Turn::from_matrix(0, -ONE, ONE, 0), Turn::ThreeQuarters);
        // Mirrored, skewed or empty.
        assert_eq!(Turn::from_matrix(-ONE, 0, 0, ONE), Turn::None);
        assert_eq!(Turn::from_matrix(ONE, ONE, -ONE, ONE), Turn::None);
        assert_eq!(Turn::from_matrix(0, 0, 0, 0), Turn::None);
    }

    #[test]
    fn a_picture_is_turned_clockwise() {
        // a b c
        // d e f
        let picture: Vec<u8> = b"abcdef".iter().flat_map(|&pixel| [pixel; 4]).collect();
        let turned = |turn: Turn| {
            let mut out = vec![9; 3];
            turn.apply(&picture, (3, 2), &mut out);
            let pixels: Vec<u8> = out.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
            String::from_utf8(pixels).unwrap()
        };
        assert_eq!(turned(Turn::None), "abcdef");
        assert_eq!(turned(Turn::Quarter), "daebfc");
        assert_eq!(turned(Turn::Half), "fedcba");
        assert_eq!(turned(Turn::ThreeQuarters), "cfbead");
        assert_eq!(Turn::Quarter.size((3, 2)), (2, 3));
        assert_eq!(Turn::Half.size((3, 2)), (3, 2));
    }
}
