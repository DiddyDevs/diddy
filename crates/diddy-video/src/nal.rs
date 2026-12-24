#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! MP4 stores H.264 as length-prefixed NAL units ("AVCC"); OpenH264 reads
//! the Annex B byte stream, where each NAL unit starts with `00 00 00 01`.

use anyhow::{Result, bail, ensure};

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Rewrites one MP4 sample (NAL units, each after a big-endian length of
/// `length_size` bytes) as Annex B, appending to `out`.
pub(crate) fn avcc_to_annexb(sample: &[u8], length_size: usize, out: &mut Vec<u8>) -> Result<()> {
    ensure!(
        matches!(length_size, 1 | 2 | 4),
        "unsupported NAL length size {length_size}"
    );
    let mut rest = sample;
    while !rest.is_empty() {
        if rest.len() < length_size {
            bail!("a NAL unit length is cut off");
        }
        let (prefix, tail) = rest.split_at(length_size);
        let length = prefix
            .iter()
            .fold(0usize, |acc, byte| (acc << 8) | usize::from(*byte));
        if length > tail.len() {
            bail!("a NAL unit is longer than its sample");
        }
        let (unit, tail) = tail.split_at(length);
        // Empty units are padding some muxers write; they carry nothing.
        if !unit.is_empty() {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(unit);
        }
        rest = tail;
    }
    Ok(())
}

/// The sequence and picture parameter sets of the track as Annex B, which
/// the decoder needs before the first frame (and again after a reset).
pub(crate) fn parameter_sets(sets: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for set in sets.iter().filter(|set| !set.is_empty()) {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(set);
    }
    out
}

/// Splits an Annex B stream into its NAL units, without start codes. Used by
/// the tests to build MP4 files from encoder output.
#[cfg(test)]
pub(crate) fn split_annexb(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i..].starts_with(&[0, 0, 1]) {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::new();
    for (index, start) in starts.iter().enumerate() {
        let mut end = starts.get(index + 1).map_or(stream.len(), |next| next - 3);
        // A four-byte start code leaves a zero behind the unit before it.
        while end > *start && stream[end - 1] == 0 && starts.get(index + 1).is_some() {
            end -= 1;
        }
        units.push(&stream[*start..end]);
    }
    units
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_prefixed_units_become_start_coded() {
        let sample = [0, 0, 0, 2, 0x65, 0xAA, 0, 0, 0, 1, 0x41];
        let mut out = Vec::new();
        avcc_to_annexb(&sample, 4, &mut out).expect("converts");
        assert_eq!(out, [0, 0, 0, 1, 0x65, 0xAA, 0, 0, 0, 1, 0x41]);
    }

    #[test]
    fn short_length_prefixes_work_and_empty_units_are_dropped() {
        let sample = [0, 0, 0, 1, 0x09];
        let mut out = Vec::new();
        avcc_to_annexb(&sample, 2, &mut out).expect("converts");
        assert_eq!(out, [0, 0, 0, 1, 0x09]);
        out.clear();
        avcc_to_annexb(&[1, 0x67], 1, &mut out).expect("converts");
        assert_eq!(out, [0, 0, 0, 1, 0x67]);
    }

    #[test]
    fn broken_samples_are_errors() {
        let mut out = Vec::new();
        assert!(avcc_to_annexb(&[0, 0, 0, 9, 1, 2], 4, &mut out).is_err());
        assert!(avcc_to_annexb(&[0, 0], 4, &mut out).is_err());
        assert!(avcc_to_annexb(&[0, 1, 2], 3, &mut out).is_err());
    }

    #[test]
    fn parameter_sets_are_start_coded_in_order() {
        assert_eq!(
            parameter_sets(&[&[0x67, 1], &[], &[0x68, 2]]),
            [0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2]
        );
    }

    #[test]
    fn annexb_splits_on_three_and_four_byte_start_codes() {
        let stream = [0, 0, 0, 1, 0x67, 5, 0, 0, 1, 0x68, 6, 0, 0, 0, 1, 0x65];
        assert_eq!(
            split_annexb(&stream),
            vec![&[0x67, 5][..], &[0x68, 6][..], &[0x65][..]]
        );
    }
}
