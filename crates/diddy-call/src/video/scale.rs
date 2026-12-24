//! Scaling one plane of a picture.
//!
//! Smaller, every pixel is the average of the area it covers: small text stays
//! legible at any size and nothing flickers while it moves. Larger (the colours
//! of a picture shown between half and full size), it is interpolated.

/// One plane of 8-bit samples.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

/// Weights are fractions of this.
const ONE: u32 = 1 << 14;

/// Which samples of a line make up each sample of the scaled line.
struct Taps {
    /// How many each one is made of.
    count: usize,
    first: Vec<usize>,
    /// `count` for each; those of one sample add up to [`ONE`].
    weights: Vec<u32>,
}

impl Taps {
    fn new(from: usize, to: usize) -> Self {
        let ratio = from as f64 / to as f64;
        // An area that starts inside a sample reaches into one more.
        let count = (ratio.max(1.).ceil() as usize + 1).min(from);
        let mut first = Vec::with_capacity(to);
        let mut weights = Vec::with_capacity(to * count);
        for index in 0..to {
            // Below one sample the area grows to one, which interpolates.
            let middle = (index as f64 + 0.5) * ratio;
            let half = ratio.max(1.) / 2.;
            let (start, end) = (middle - half, middle + half);
            let begin = (start.max(0.) as usize).min(from - count);
            let last = from - 1;
            let mut line = vec![0_f64; count];
            for sample in start.floor() as i64..end.ceil() as i64 {
                let covered = (end.min(sample as f64 + 1.) - start.max(sample as f64)).max(0.);
                // Beyond the edge the picture goes on as it ends.
                let inside = sample.clamp(0, last as i64) as usize;
                if let Some(weight) = line.get_mut(inside.saturating_sub(begin)) {
                    *weight += covered;
                }
            }
            let sum: f64 = line.iter().sum();
            let mut rounded: Vec<u32> = line
                .iter()
                .map(|weight| (weight / sum * f64::from(ONE)).round() as u32)
                .collect();
            // What rounding took or added goes to the largest one.
            let total: u32 = rounded.iter().sum();
            if let Some(largest) = rounded.iter_mut().max() {
                *largest = *largest + ONE - total;
            }
            first.push(begin);
            weights.extend(rounded);
        }
        Self {
            count,
            first,
            weights,
        }
    }

    fn of(&self, index: usize) -> (usize, &[u32]) {
        let at = index * self.count;
        (self.first[index], &self.weights[at..at + self.count])
    }
}

/// `plane` in `width` by `height`, without padding between the rows.
///
/// Neither size may be empty, and the data has to hold the plane.
pub fn scale(plane: Plane<'_>, width: usize, height: usize) -> Vec<u8> {
    let row = |y: usize| &plane.data[y * plane.stride..][..plane.width];
    let mut out = Vec::with_capacity(width * height);
    if (width, height) == (plane.width, plane.height) {
        for y in 0..height {
            out.extend_from_slice(row(y));
        }
        return out;
    }
    let (columns, rows) = (
        Taps::new(plane.width, width),
        Taps::new(plane.height, height),
    );
    let mut line = vec![0_u32; plane.width];
    for y in 0..height {
        line.fill(0);
        let (first, weights) = rows.of(y);
        for (at, &weight) in weights
            .iter()
            .enumerate()
            .filter(|(_, weight)| **weight > 0)
        {
            for (sum, &sample) in line.iter_mut().zip(row(first + at)) {
                *sum += weight * u32::from(sample);
            }
        }
        // 16 bits are left of the sum, so the second one fits as well.
        for sum in &mut line {
            *sum >>= 6;
        }
        out.extend((0..width).map(|x| {
            let (first, weights) = columns.of(x);
            let sum: u32 = weights
                .iter()
                .zip(&line[first..])
                .map(|(weight, sample)| weight * sample)
                .sum();
            ((sum + (1 << 21)) >> 22).min(255) as u8
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane(data: &[u8], width: usize) -> Plane<'_> {
        Plane {
            data,
            stride: width,
            width,
            height: data.len() / width,
        }
    }

    #[test]
    fn the_same_size_only_loses_the_padding() {
        let padded = Plane {
            data: &[1, 2, 9, 3, 4, 9],
            stride: 3,
            width: 2,
            height: 2,
        };
        assert_eq!(scale(padded, 2, 2), [1, 2, 3, 4]);
    }

    #[test]
    fn half_the_size_averages_four_pixels() {
        let picture = plane(&[0, 100, 50, 50, 100, 200, 50, 50], 4);
        assert_eq!(scale(picture, 2, 1), [100, 50]);
    }

    #[test]
    fn a_pixel_counts_as_much_as_is_covered_of_it() {
        // Three to two: each takes one and a half.
        assert_eq!(scale(plane(&[0, 90, 240], 3), 2, 1), [30, 190]);
    }

    #[test]
    fn larger_goes_smoothly_from_one_pixel_to_the_next() {
        assert_eq!(scale(plane(&[0, 200], 2), 4, 1), [0, 50, 150, 200]);
    }

    #[test]
    fn flat_pictures_stay_flat_at_every_size() {
        for value in [0, 16, 235, 255] {
            let data = vec![value; 37 * 23];
            for (width, height) in [(1, 1), (5, 23), (36, 22), (37, 1), (50, 40), (13, 60)] {
                let scaled = scale(plane(&data, 37), width, height);
                assert_eq!(scaled.len(), width * height);
                assert!(
                    scaled.iter().all(|v| *v == value),
                    "{value} {width}x{height}"
                );
            }
        }
    }

    #[test]
    fn every_line_of_thin_stripes_leaves_the_same_trace() {
        // Leaving pixels out would keep some of the lines and lose others.
        let data: Vec<u8> = (0..300).map(|x| if x % 2 == 0 { 255 } else { 0 }).collect();
        let scaled = scale(plane(&data, 300), 100, 1);
        assert!(scaled.iter().all(|v| (80..=175).contains(v)), "{scaled:?}");
    }
}
