//! What of a file that is still downloading can be played (#640): where the
//! parts the player needs end, and up to which moment the bytes that have
//! arrived carry every track.

use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;

use crate::table::{MAX_SAMPLES, SampleTable};

/// The end of what a player reads of an MP4 file: the header (`moov`) and
/// the samples (`mdat`), whichever comes last. Boxes after both (metadata,
/// padding) are left out, so opening the file does not wait for them to
/// download. `size` is the length of the file if known: servers may send
/// a file without saying how long it is. Anything unusual falls back to
/// the whole file, which a reader that is still downloading gives by
/// seeking to its end once the download is complete.
pub(crate) fn media_end(reader: &mut (impl Read + Seek), size: Option<u64>) -> io::Result<u64> {
    // The length of the whole file, waiting for the end of a download.
    let whole = |reader: &mut _| match size {
        Some(size) => Ok(size),
        None => Seek::seek(reader, SeekFrom::End(0)),
    };
    let mut pos = 0u64;
    let (mut moov, mut mdat) = (None, None);
    loop {
        if size.is_some_and(|size| pos >= size) {
            return whole(reader);
        }
        reader.seek(SeekFrom::Start(pos))?;
        let mut header = [0u8; 8];
        match reader.read_exact(&mut header) {
            Ok(()) => {}
            // The end of a file whose length was not known.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof && size.is_none() => {
                return Ok(pos);
            }
            Err(error) => return Err(error),
        }
        let short = u64::from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]));
        let kind = [header[4], header[5], header[6], header[7]];
        let length = match short {
            0 => whole(reader)?.saturating_sub(pos),
            1 => {
                let mut long = [0u8; 8];
                reader.read_exact(&mut long)?;
                u64::from_be_bytes(long)
            }
            length => length,
        };
        let end = pos.saturating_add(length);
        if length < 8 || size.is_some_and(|size| end > size) {
            return whole(reader);
        }
        match &kind {
            b"moov" => moov = Some(end),
            // A fragmented file has more `moof`/`mdat` pairs after the first.
            b"moof" => return whole(reader),
            b"mdat" => mdat = Some(mdat.map_or(end, |seen: u64| seen.max(end))),
            _ => {}
        }
        if let (Some(moov), Some(mdat)) = (moov, mdat) {
            return Ok(moov.max(mdat));
        }
        pos = end;
    }
}

/// Where each sample of a track ends in the file, in decode order, from its
/// sample-to-chunk entries (`stsc`: first chunk, samples per chunk, both
/// 1-based as in the file), chunk offsets and sample sizes (`fixed` for all
/// when not 0). Stops early when the tables do not add up.
pub(crate) fn sample_ends(
    stsc: &[(u32, u32)],
    chunks: &[u64],
    fixed: u32,
    sizes: &[u32],
    count: usize,
) -> Vec<u64> {
    // The declared count is only checked against the file when every sample
    // has its own size.
    let count = count.min(MAX_SAMPLES);
    let mut ends = Vec::with_capacity(count.min(1 << 20));
    for (index, &(first, per_chunk)) in stsc.iter().enumerate() {
        let next = stsc
            .get(index + 1)
            .map_or(chunks.len() as u64 + 1, |&(next, _)| u64::from(next));
        for chunk in u64::from(first.max(1))..next {
            let Some(&offset) = usize::try_from(chunk - 1).ok().and_then(|i| chunks.get(i)) else {
                return ends;
            };
            let mut offset = offset;
            for _ in 0..per_chunk {
                if ends.len() >= count {
                    return ends;
                }
                let size = if fixed != 0 {
                    fixed
                } else {
                    match sizes.get(ends.len()) {
                        Some(&size) => size,
                        None => return ends,
                    }
                };
                offset = offset.saturating_add(u64::from(size));
                ends.push(offset);
            }
        }
    }
    ends
}

/// One track: for the first sample (decode order) that is not complete,
/// the earliest moment from it on.
#[derive(Clone, Debug, Default)]
struct TrackReady {
    /// Bytes needed for the samples up to each one: never decreasing.
    ends: Vec<u64>,
    /// The earliest moment shown from each sample on: never decreasing.
    times: Vec<Duration>,
}

impl TrackReady {
    fn new(ends: &[u64], table: &SampleTable) -> Self {
        let len = ends.len().min(table.len());
        let mut needed = Vec::with_capacity(len);
        let mut most = 0;
        for &end in &ends[..len] {
            most = most.max(end);
            needed.push(most);
        }
        let mut times = vec![Duration::ZERO; len];
        let mut earliest = i64::MAX;
        for index in (0..len).rev() {
            earliest = earliest.min(table.pts[index]);
            times[index] = table.time(earliest);
        }
        Self {
            ends: needed,
            times,
        }
    }

    fn until(&self, bytes: u64) -> Option<Duration> {
        let missing = self.ends.partition_point(|&end| end <= bytes);
        self.times.get(missing).copied()
    }
}

/// Up to which moment a file that has arrived up to some byte can be
/// played, across all its tracks (the picture and the sound).
#[derive(Clone, Debug, Default)]
pub struct Readiness {
    tracks: Vec<TrackReady>,
}

impl Readiness {
    pub(crate) fn add(&mut self, ends: &[u64], table: &SampleTable) {
        self.tracks.push(TrackReady::new(ends, table));
    }

    /// The moment playing can reach with the first `bytes` of the file, or
    /// `None` when every sample is there.
    pub fn until(&self, bytes: u64) -> Option<Duration> {
        self.tracks
            .iter()
            .filter_map(|track| track.until(bytes))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn boxed(kind: &[u8; 4], body: usize) -> Vec<u8> {
        let mut bytes = ((body + 8) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend(std::iter::repeat_n(0, body));
        bytes
    }

    /// The end, with the length of the file known and without.
    fn end_of(parts: &[Vec<u8>]) -> u64 {
        let file: Vec<u8> = parts.concat();
        let size = file.len() as u64;
        let known = media_end(&mut Cursor::new(file.clone()), Some(size)).unwrap();
        let unknown = media_end(&mut Cursor::new(file), None).unwrap();
        assert_eq!(known, unknown);
        known
    }

    #[test]
    fn the_header_first_ends_with_the_samples() {
        let parts = [
            boxed(b"ftyp", 16),
            boxed(b"moov", 100),
            boxed(b"mdat", 1000),
            boxed(b"udta", 50),
        ];
        // ftyp 24 + moov 108 + mdat 1008: the trailing metadata is not needed.
        assert_eq!(end_of(&parts), 1140);
    }

    #[test]
    fn the_header_last_needs_the_whole_file_up_to_it() {
        let parts = [
            boxed(b"ftyp", 16),
            boxed(b"mdat", 1000),
            boxed(b"moov", 100),
            boxed(b"free", 10),
        ];
        assert_eq!(end_of(&parts), 1140);
    }

    #[test]
    fn unusual_files_are_read_whole() {
        let fragmented = [boxed(b"ftyp", 16), boxed(b"moov", 10), boxed(b"moof", 10)];
        assert_eq!(end_of(&fragmented), 24 + 18 + 18);
        // A box claiming more than the file has.
        let mut broken = boxed(b"ftyp", 16);
        broken.extend_from_slice(&[0, 0, 1, 0, b'm', b'd', b'a', b't']);
        let size = broken.len() as u64;
        assert_eq!(
            media_end(&mut Cursor::new(broken), Some(size)).unwrap(),
            size
        );
    }

    #[test]
    fn a_large_or_open_ended_box_is_measured() {
        let mut file = boxed(b"ftyp", 16);
        file.extend_from_slice(&boxed(b"moov", 8));
        // 64-bit size: 1, then the real length (16 header + 4 body).
        file.extend_from_slice(&[0, 0, 0, 1, b'm', b'd', b'a', b't']);
        file.extend_from_slice(&20u64.to_be_bytes());
        file.extend_from_slice(&[0; 4]);
        file.extend_from_slice(&boxed(b"free", 4));
        let size = file.len() as u64;
        assert_eq!(
            media_end(&mut Cursor::new(file), Some(size)).unwrap(),
            24 + 16 + 20
        );
        // Size 0: up to the end of the file.
        let mut open = boxed(b"ftyp", 16);
        open.extend_from_slice(&boxed(b"moov", 8));
        open.extend_from_slice(&[0, 0, 0, 0, b'm', b'd', b'a', b't', 1, 2, 3]);
        let size = open.len() as u64;
        assert_eq!(media_end(&mut Cursor::new(open), None).unwrap(), size);
    }

    #[test]
    fn samples_end_where_their_chunks_put_them() {
        // Chunks 1–2 hold two samples each, chunk 3 one.
        let stsc = [(1, 2), (3, 1)];
        let chunks = [100, 500, 900];
        let sizes = [10, 20, 30, 40, 50];
        assert_eq!(
            sample_ends(&stsc, &chunks, 0, &sizes, 5),
            vec![110, 130, 530, 570, 950]
        );
        // Every sample the same size.
        assert_eq!(sample_ends(&[(1, 3)], &[0], 8, &[], 3), vec![8, 16, 24]);
        // Tables that do not add up stop early instead of panicking.
        assert_eq!(
            sample_ends(&stsc, &chunks[..1], 0, &sizes, 5),
            vec![110, 130]
        );
        assert_eq!(
            sample_ends(&stsc, &chunks, 0, &sizes[..3], 5),
            vec![110, 130, 530]
        );
        assert_eq!(sample_ends(&[(0, 1)], &[7], 1, &[], 9), vec![8]);
    }

    #[test]
    fn a_declared_count_does_not_decide_how_much_is_kept() {
        // One chunk of four thousand million samples of one byte.
        let count = u32::MAX as usize;
        let ends = sample_ends(&[(1, u32::MAX)], &[0], 1, &[], count);
        assert_eq!(ends.len(), MAX_SAMPLES);
    }

    #[test]
    fn playing_reaches_the_first_sample_that_is_missing() {
        // Four samples a second apart, all shown in order.
        let table = SampleTable::new(1, 4, &[(4, 1)], &[], None);
        let mut ready = Readiness::default();
        ready.add(&[100, 200, 300, 400], &table);
        assert_eq!(ready.until(0), Some(Duration::ZERO));
        assert_eq!(ready.until(250), Some(Duration::from_secs(2)));
        assert_eq!(ready.until(400), None);
    }

    #[test]
    fn reordered_frames_count_from_the_earliest_still_to_come() {
        // Decode order I P B: the B frame (shown at 1) comes after P (at 2).
        let table = SampleTable::new(1, 3, &[(3, 1)], &[(1, 0), (1, 1), (1, -1)], None);
        let mut ready = Readiness::default();
        ready.add(&[10, 20, 30], &table);
        // With I and P there, B (shown at 1) is still missing.
        assert_eq!(ready.until(20), Some(Duration::from_secs(1)));
    }

    #[test]
    fn the_track_furthest_behind_decides() {
        let video = SampleTable::new(1, 3, &[(3, 1)], &[], None);
        let sound = SampleTable::new(2, 6, &[(6, 1)], &[], None);
        let mut ready = Readiness::default();
        ready.add(&[10, 30, 50], &video);
        // Sound interleaved: half-second samples.
        ready.add(&[15, 20, 35, 40, 55, 60], &sound);
        assert_eq!(ready.until(30), Some(Duration::from_millis(1000)));
        assert_eq!(ready.until(40), Some(Duration::from_secs(2)));
        assert_eq!(ready.until(55), Some(Duration::from_millis(2500)));
        assert_eq!(ready.until(60), None);
    }
}
