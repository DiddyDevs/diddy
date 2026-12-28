#![cfg_attr(target_family = "wasm", allow(dead_code))]
//! H.265 (HEVC) tracks: what their sample entry says, and where a track can be cut into
//! stretches that are decoded on their own. The `mp4` crate reads
//! neither the `hvc1` entries phones write nor the parameter sets of `hev1`.

/// What the sample entry (`hvc1` or `hev1`) says about the track.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HevcEntry {
    pub width: u16,
    pub height: u16,
    /// Bytes of the length before each NAL unit of a sample.
    pub length_size: u8,
    /// The parameter sets, each a NAL unit without a length before it.
    pub sets: Vec<Vec<u8>>,
}

/// More parameter sets than any encoder writes.
const MAX_SETS: usize = 64;
/// The fields of a picture's sample entry before the boxes inside it.
const VISUAL_ENTRY: usize = 78;

impl HevcEntry {
    /// Reads the sample entry of type `name` with `body` after its header.
    /// `None` for another codec and for pictures that are not 4:2:0.
    pub(crate) fn parse(name: &[u8; 4], body: &[u8]) -> Option<Self> {
        if !matches!(name, b"hvc1" | b"hev1") {
            return None;
        }
        let side = |at: usize| Some(u16::from_be_bytes(*body.get(at..)?.first_chunk()?));
        let (width, height) = (side(24)?, side(26)?);
        let config = child(body.get(VISUAL_ENTRY..)?, b"hvcC")?;
        const YUV_420: u8 = 1;
        if config.get(16)? & 3 != YUV_420 {
            return None;
        }
        Some(Self {
            width,
            height,
            length_size: (config.get(21)? & 3) + 1,
            sets: parameter_sets(config.get(22..)?)?,
        })
    }
}

/// The contents of the box `name` among `boxes`.
fn child<'a>(mut boxes: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    loop {
        let size = u32::from_be_bytes(*boxes.first_chunk()?) as usize;
        let whole = boxes.get(..size)?;
        let body = whole.get(8..)?;
        if &whole[4..8] == name {
            return Some(body);
        }
        boxes = &boxes[size..];
    }
}

/// The parameter sets in `hvcC`: arrays, one for each type, of NAL units.
fn parameter_sets(arrays: &[u8]) -> Option<Vec<Vec<u8>>> {
    let (&count, mut rest) = arrays.split_first()?;
    let mut sets = Vec::new();
    for _ in 0..count {
        let (&[_, high, low], units) = rest.split_first_chunk::<3>()?;
        rest = units;
        for _ in 0..u16::from_be_bytes([high, low]) {
            let (&length, units) = rest.split_first_chunk::<2>()?;
            let (unit, units) = units.split_at_checked(usize::from(u16::from_be_bytes(length)))?;
            rest = units;
            if sets.len() == MAX_SETS {
                return None;
            }
            sets.push(unit.to_vec());
        }
    }
    Some(sets)
}

/// The NAL units of a sample, each after its length of `length_size` bytes. A damaged sample
/// ends early.
pub(crate) fn units(sample: &[u8], length_size: u8) -> impl Iterator<Item = &[u8]> {
    let mut rest = sample;
    std::iter::from_fn(move || {
        let (length, tail) = rest.split_at_checked(usize::from(length_size))?;
        let length = length
            .iter()
            .fold(0usize, |length, byte| (length << 8) | usize::from(*byte));
        let (unit, tail) = tail.split_at_checked(length)?;
        rest = tail;
        Some(unit)
    })
}

/// The type of the first slice in a sample (H.265 table 7-1), `None` if it has none.
pub(crate) fn slice_kind(sample: &[u8], length_size: u8) -> Option<u8> {
    units(sample, length_size)
        .filter_map(|unit| unit.first().map(|byte| (byte >> 1) & 0x3F))
        .find(|kind| *kind < 32)
}

/// Where the next sample goes when stretches of a video are decoded on their own, each from
/// one key frame to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// To the stretch that is being read.
    Same,
    /// A key frame that the next stretch starts with. This one needs it too: with an "open"
    /// group of pictures some that follow the key frame in the file are shown before it and
    /// refer to pictures before it.
    Key,
    /// This stretch is complete. The next starts with the key frame held back, then this sample.
    Next,
}

/// Fewer samples are not worth a stretch of their own (a video of key frames only).
const SHORTEST_STRETCH: usize = 4;

/// Cuts a track into stretches, by the types of its pictures.
#[derive(Debug, Default)]
pub(crate) struct Stretches {
    length: usize,
    /// A key frame was found, whose leading pictures are still coming.
    held: bool,
}

impl Stretches {
    pub(crate) fn step(&mut self, kind: u8) -> Step {
        // Shown before the key frame they follow (RADL and RASL).
        const LEADING: std::ops::RangeInclusive<u8> = 6..=9;
        const KEY: std::ops::RangeInclusive<u8> = 16..=23;
        if self.held {
            if LEADING.contains(&kind) {
                return Step::Same;
            }
            self.held = false;
            self.length = 2;
            return Step::Next;
        }
        if KEY.contains(&kind) && self.length >= SHORTEST_STRETCH {
            self.held = true;
            return Step::Key;
        }
        self.length += 1;
        Step::Same
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sample entry's contents with `chroma` as the pictures' format.
    fn entry(chroma: u8, arrays: &[u8]) -> Vec<u8> {
        let mut config = vec![0; 22];
        config[0] = 1;
        config[16] = 0xFC | chroma;
        config[21] = 0xFF;
        config.extend_from_slice(arrays);
        let mut body = vec![0; VISUAL_ENTRY];
        body[24..28].copy_from_slice(&[5, 0, 2, 0xD0]);
        for (name, content) in [(b"colr", &[1, 2][..]), (b"hvcC", &config[..])] {
            body.extend_from_slice(&(content.len() as u32 + 8).to_be_bytes());
            body.extend_from_slice(name);
            body.extend_from_slice(content);
        }
        body
    }

    #[test]
    fn a_sample_entry_brings_size_and_parameter_sets() {
        let body = entry(1, &[2, 0xA0, 0, 1, 0, 2, 0x40, 1, 0xA1, 0, 1, 0, 1, 0x42]);
        let expected = HevcEntry {
            width: 1280,
            height: 720,
            length_size: 4,
            sets: vec![vec![0x40, 1], vec![0x42]],
        };
        assert_eq!(HevcEntry::parse(b"hvc1", &body).as_ref(), Some(&expected));
        assert_eq!(HevcEntry::parse(b"hev1", &body), Some(expected));
        assert_eq!(HevcEntry::parse(b"av01", &body), None);
        for length in 0..body.len() {
            assert_eq!(HevcEntry::parse(b"hvc1", &body[..length]), None);
        }
    }

    #[test]
    fn only_420_pictures_are_taken() {
        for chroma in [0, 2, 3] {
            assert_eq!(HevcEntry::parse(b"hvc1", &entry(chroma, &[0])), None);
        }
    }

    #[test]
    fn boxes_that_claim_nothing_end_the_search() {
        assert_eq!(child(&[0; 64], b"hvcC"), None);
    }

    #[test]
    fn a_stretch_ends_after_the_leading_pictures_of_the_next_key_frame() {
        use Step::{Key, Next, Same};
        let mut stretches = Stretches::default();
        // CRA, three ordinary ones, the next CRA with two RASL and a RADL, then ordinary ones.
        let kinds = [21, 1, 1, 1, 21, 9, 8, 7, 1, 1];
        let steps = kinds.map(|kind| stretches.step(kind));
        assert_eq!(
            steps,
            [Same, Same, Same, Same, Key, Same, Same, Same, Next, Same]
        );
        // The new stretch counts its key frame: one more sample makes it long enough to be
        // cut again.
        let steps = [1, 19, 1].map(|kind| stretches.step(kind));
        assert_eq!(steps, [Same, Key, Next]);
    }

    #[test]
    fn key_frames_close_together_stay_in_one_stretch() {
        use Step::{Key, Next, Same};
        let mut stretches = Stretches::default();
        let steps = [19; 7].map(|kind| stretches.step(kind));
        assert_eq!(steps, [Same, Same, Same, Same, Key, Next, Same]);
    }

    #[test]
    fn the_slice_is_found_behind_other_units() {
        // An access unit delimiter (35), a parameter set (32), a CRA (21).
        let sample = [0, 2, 70, 1, 0, 1, 64, 0, 3, 42, 1, 9];
        assert_eq!(slice_kind(&sample, 2), Some(21));
        assert_eq!(slice_kind(&sample[..7], 2), None);
        assert_eq!(slice_kind(&sample[..9], 2), None);
        assert_eq!(slice_kind(&[], 4), None);
    }
}
