#![cfg_attr(target_family = "wasm", allow(dead_code))]
//! H.265 (HEVC) tracks: what their sample entry says, and which pictures a
//! decoder that starts in the middle leaves out. The `mp4` crate reads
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

/// Which samples a decoder has to be given after it started at a key frame.
///
/// With an "open" group of pictures some that follow a key frame in the file
/// are shown before it and refer to pictures before it (RASL pictures). A
/// decoder that starts at the key frame leaves them out, so their times must
/// not wait for a picture either: every later one would be shown too early.
#[derive(Debug, Default)]
pub(crate) struct Leading {
    started: bool,
    skipping: bool,
}

impl Leading {
    /// Whether to decode the next sample, whose slices are NAL units of type
    /// `kind` (H.265 table 7-1).
    pub(crate) fn wants(&mut self, kind: u8) -> bool {
        match kind {
            // Key frames; after a "broken link" (16 to 18) the ones before
            // are missing even when decoding did not start here.
            16..=23 => {
                self.skipping = !std::mem::replace(&mut self.started, true) || kind <= 18;
                true
            }
            8 | 9 => !self.skipping,
            _ => true,
        }
    }
}

/// The type of the first slice in a sample, `None` if it has none.
pub(crate) fn slice_kind(sample: &[u8], length_size: u8) -> Option<u8> {
    let mut rest = sample;
    loop {
        let (length, tail) = rest.split_at_checked(usize::from(length_size))?;
        let length = length
            .iter()
            .fold(0usize, |length, byte| (length << 8) | usize::from(*byte));
        let (unit, tail) = tail.split_at_checked(length)?;
        rest = tail;
        if let Some(kind) = unit.first().map(|byte| (byte >> 1) & 0x3F)
            && kind < 32
        {
            return Some(kind);
        }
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
    fn leading_pictures_are_left_out_only_where_decoding_starts() {
        let mut leading = Leading::default();
        // CRA, two RASL, a RADL, ordinary ones, then the next CRA.
        let kinds = [21, 9, 8, 7, 1, 21, 9, 8, 1];
        let wanted = kinds.map(|kind| leading.wants(kind));
        assert_eq!(
            wanted,
            [true, false, false, true, true, true, true, true, true]
        );
        // After a broken link they refer to pictures that are gone.
        assert!(leading.wants(16));
        assert!(!leading.wants(9));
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
