//! Reading the header (`moov`) of an MP4 or QuickTime file: what playing needs of its
//! picture and sound tracks.
//!
//! The header is read into memory, at most [`MAX_MOOV`] of it and never more than the file
//! holds, and everything is taken from those bytes: whatever a sender's box claims, nothing
//! allocates more than was there. Boxes that playing does not need are skipped unread, so
//! the quirks a camera or an app has in them do not matter; `mp4-atom` reads the ones it
//! does need.

use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;

use mp4_atom::{Atom, Co64, Ctts, Mdhd, Stco, Stsc, Stss, Stsz, StszSamples, Stts, Tkhd};

/// Largest header read. The tables of three million samples (13 hours at 60 frames a
/// second) take 24 MiB.
const MAX_MOOV: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Picture,
    Sound,
}

/// One track and its sample tables, as the file has them.
pub(crate) struct Track {
    pub id: u32,
    pub kind: Kind,
    /// `a`, `b`, `c` and `d` of the matrix that turns the picture.
    pub matrix: [i32; 4],
    /// Units per second of the times below.
    pub timescale: u32,
    /// Zero if the file does not say.
    pub duration: Duration,
    /// The number of samples the file declares.
    pub count: u32,
    /// The size of every sample, 0 if each has its own in `sizes`.
    pub fixed_size: u32,
    pub sizes: Vec<u32>,
    /// `stts`: so many samples last so long.
    pub durations: Vec<(u32, u32)>,
    /// `ctts`: so many samples are shown so long after they are decoded.
    pub offsets: Vec<(u32, i32)>,
    /// `stss`: the numbers of the key frames, `None` when every sample is one.
    pub key_frames: Option<Vec<u32>>,
    /// `stsc`: from this chunk on, a chunk holds so many samples.
    pub per_chunk: Vec<(u32, u32)>,
    /// Where each chunk starts in the file.
    pub chunks: Vec<u64>,
    /// The type and the contents of the first sample entry.
    pub entry: ([u8; 4], Vec<u8>),
}

/// The boxes of `data`, each with its name and contents. Ends at the first that does not fit.
pub(crate) fn boxes(mut data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let start: &[u8; 8] = data.first_chunk()?;
        let [a, b, c, d, name @ ..] = *start;
        let (head, size) = match u32::from_be_bytes([a, b, c, d]) {
            0 => (8, data.len()),
            1 => {
                let long = u64::from_be_bytes(*data.get(8..)?.first_chunk()?);
                (16, usize::try_from(long).ok()?)
            }
            size => (8, usize::try_from(size).ok()?),
        };
        let body = data.get(head..size)?;
        data = &data[size..];
        Some((name, body))
    })
}

/// The contents of the first box called `name` in `data`.
pub(crate) fn child<'a>(data: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data)
        .find(|(found, _)| found == name)
        .map(|(_, body)| body)
}

/// The contents of the `moov` box of a file of `size` bytes, `None` if there is none that can
/// be read. Reads nothing but the headers of the boxes before it and the box itself, so a
/// file that is still downloading is not waited for any longer.
fn header(reader: &mut (impl Read + Seek), size: u64) -> io::Result<Option<Vec<u8>>> {
    let mut at = 0u64;
    while size.saturating_sub(at) >= 8 {
        let left = size - at;
        reader.seek(SeekFrom::Start(at))?;
        let mut start = [0; 8];
        reader.read_exact(&mut start)?;
        let [a, b, c, d, name @ ..] = start;
        let (head, length) = match u32::from_be_bytes([a, b, c, d]) {
            0 => (8, left),
            1 if left >= 16 => {
                let mut long = [0; 8];
                reader.read_exact(&mut long)?;
                (16, u64::from_be_bytes(long))
            }
            length => (8, u64::from(length)),
        };
        if length < head || length > left {
            break;
        }
        if &name == b"moov" {
            let Ok(body) = usize::try_from(length - head) else {
                break;
            };
            if length - head > MAX_MOOV {
                break;
            }
            let mut data = vec![0; body];
            reader.read_exact(&mut data)?;
            return Ok(Some(data));
        }
        at += length;
    }
    Ok(None)
}

/// The picture and sound tracks of a file of `size` bytes, `None` if it has no header that
/// can be read.
pub(crate) fn tracks(reader: &mut (impl Read + Seek), size: u64) -> io::Result<Option<Vec<Track>>> {
    Ok(header(reader, size)?.map(|moov| {
        boxes(&moov)
            .filter(|(name, _)| name == b"trak")
            .filter_map(|(_, trak)| track(trak))
            .collect()
    }))
}

/// Reads the contents of one box.
fn read<T: Atom>(mut body: &[u8]) -> Option<T> {
    T::decode_body(&mut body).ok()
}

/// `None` for a track that is neither picture nor sound, or lacks what playing it takes.
fn track(trak: &[u8]) -> Option<Track> {
    let tkhd: Tkhd = read(child(trak, b"tkhd")?)?;
    let mdia = child(trak, b"mdia")?;
    let mdhd: Mdhd = read(child(mdia, b"mdhd")?)?;
    // The handler follows version, flags and a zero. Its name, which QuickTime writes as it
    // likes, is left alone.
    let kind = match child(mdia, b"hdlr")?.get(8..12)? {
        b"vide" => Kind::Picture,
        b"soun" => Kind::Sound,
        _ => return None,
    };
    let table = child(child(mdia, b"minf")?, b"stbl")?;
    // The entries follow version, flags and their number.
    let (entry, contents) = boxes(child(table, b"stsd")?.get(8..)?).next()?;
    let sizes: Stsz = read(child(table, b"stsz")?)?;
    let (count, fixed_size, sizes) = match sizes.samples {
        StszSamples::Identical { count, size } => (count, size, Vec::new()),
        StszSamples::Different { sizes } => (u32::try_from(sizes.len()).ok()?, 0, sizes),
    };
    let durations: Stts = read(child(table, b"stts")?)?;
    let offsets = match child(table, b"ctts") {
        Some(body) => read::<Ctts>(body)?.entries,
        None => Vec::new(),
    };
    let key_frames = match child(table, b"stss") {
        Some(body) => Some(read::<Stss>(body)?.entries),
        None => None,
    };
    let per_chunk: Stsc = read(child(table, b"stsc")?)?;
    let chunks = match (child(table, b"stco"), child(table, b"co64")) {
        (Some(body), _) => {
            let chunks = read::<Stco>(body)?.entries;
            chunks.into_iter().map(u64::from).collect()
        }
        (None, Some(body)) => read::<Co64>(body)?.entries,
        (None, None) => Vec::new(),
    };
    let matrix = tkhd.matrix;
    let timescale = mdhd.timescale.max(1);
    let micros = u128::from(mdhd.duration.unwrap_or(0)) * 1_000_000 / u128::from(timescale);
    Some(Track {
        id: tkhd.track_id,
        kind,
        matrix: [matrix.a, matrix.b, matrix.c, matrix.d],
        timescale,
        duration: Duration::from_micros(u64::try_from(micros).unwrap_or(u64::MAX)),
        count,
        fixed_size,
        sizes,
        durations: durations
            .entries
            .iter()
            .map(|entry| (entry.sample_count, entry.sample_delta))
            .collect(),
        // Version 0 writes negative offsets as large numbers.
        offsets: offsets
            .iter()
            .map(|entry| (entry.sample_count, entry.sample_offset as i32))
            .collect(),
        key_frames,
        per_chunk: per_chunk
            .entries
            .iter()
            .map(|entry| (entry.first_chunk, entry.samples_per_chunk))
            .collect(),
        chunks,
        entry: (entry, contents.to_vec()),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Cursor;

    use super::*;

    pub(crate) fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut bytes = u32::try_from(body.len() + 8)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(body);
        bytes
    }

    /// A box header claiming `size` bytes with a 64-bit size, and nothing else.
    fn claiming(kind: &[u8; 4], size: u64) -> Vec<u8> {
        let mut bytes = 1u32.to_be_bytes().to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(&size.to_be_bytes());
        bytes
    }

    /// `ftyp` and a `moov` of `parts`.
    fn file(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = boxed(b"ftyp", b"isom\0\0\x02\0");
        bytes.extend(boxed(b"moov", &parts.concat()));
        bytes
    }

    fn read_tracks(bytes: &[u8]) -> Option<Vec<Track>> {
        tracks(&mut Cursor::new(bytes), bytes.len() as u64).expect("reads")
    }

    /// Files of under 200 bytes whose boxes claim 32 TiB.
    pub(crate) fn hostile_files() -> Vec<Vec<u8>> {
        const HUGE: u64 = 1 << 45;
        let in_a_track = |name: &[u8; 4]| {
            let table = boxed(b"stbl", &claiming(name, HUGE));
            let media = boxed(b"mdia", &boxed(b"minf", &table));
            file(&[boxed(b"trak", &media)])
        };
        vec![
            file(&[claiming(b"trak", HUGE)]),
            file(&[claiming(b"udta", HUGE)]),
            in_a_track(b"stsz"),
            [boxed(b"ftyp", b"isom\0\0\x02\0"), claiming(b"moov", HUGE)].concat(),
        ]
    }

    #[test]
    fn a_box_that_claims_more_than_there_is_ends_the_reading() {
        for bytes in hostile_files() {
            assert!(bytes.len() < 200);
            assert!(read_tracks(&bytes).is_none_or(|tracks| tracks.is_empty()));
        }
    }

    #[test]
    fn a_header_too_big_to_keep_in_memory_is_not_read() {
        // Only the header of a file that says it is 100 MiB.
        let size = 100 * 1024 * 1024u32;
        let mut bytes = boxed(b"ftyp", b"isom\0\0\x02\0");
        bytes.extend_from_slice(&(size - 16).to_be_bytes());
        bytes.extend_from_slice(b"moov");
        let found = tracks(&mut Cursor::new(bytes), u64::from(size)).expect("reads");
        assert!(found.is_none());
    }

    /// A table that counts four thousand million entries and has one.
    #[test]
    fn a_count_alone_makes_no_entries() {
        let mut table = vec![0, 0, 0, 0, 255, 255, 255, 255];
        table.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 1]);
        assert!(read::<Stts>(&table).is_none());
        assert!(read::<Stco>(&table).is_none());
        assert!(read::<Stsc>(&table).is_none());
        assert!(read::<Stss>(&table[..12]).is_none());
    }

    #[test]
    fn boxes_are_walked_by_their_sizes() {
        let long = [claiming(b"long", 20), b"data".to_vec()].concat();
        let open = [0u32.to_be_bytes().as_slice(), b"open", b"rest"].concat();
        let all = [boxed(b"one ", b"1"), long, open].concat();
        let found: Vec<_> = boxes(&all).collect();
        assert_eq!(
            found,
            [
                (*b"one ", b"1".as_slice()),
                (*b"long", b"data".as_slice()),
                (*b"open", b"rest".as_slice()),
            ]
        );
        // QuickTime's four zeros, and a size smaller than its own header.
        assert_eq!(boxes(&[0; 4]).count(), 0);
        assert_eq!(boxes(&[0, 0, 0, 4, b't', b'i', b'n', b'y']).count(), 0);
    }

    /// An iPhone's recording: QuickTime, with a sound description of its own.
    #[test]
    fn the_tracks_of_a_quicktime_file_are_read() {
        let found = read_tracks(include_bytes!("fixtures/quicktime.mov")).expect("header");
        let kinds: Vec<_> = found.iter().map(|track| (track.id, track.kind)).collect();
        assert_eq!(kinds, [(1, Kind::Picture), (2, Kind::Sound)]);
        assert_eq!(found[0].entry.0, *b"avc1");
        assert_eq!(found[1].entry.0, *b"mp4a");
        assert!(child(&found[1].entry.1[44..], b"wave").is_some());
        for track in &found {
            assert!(track.count > 0 && !track.chunks.is_empty());
        }
    }
}
