//! Received files whose declared sizes lie. Each is a few hundred bytes that older symphonia
//! answered by aborting the process, running for hours or allocating gigabytes. A file that
//! declares more than it can hold is refused.

use std::io::Cursor;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::decode::decode;
use crate::feed::PcmFeed;
use crate::track::decode_track;

/// What both ways of decoding say when they refuse `bytes`.
fn refusals(bytes: Vec<u8>, extension: &str) -> [String; 2] {
    let track = decode_track(Arc::new(bytes.clone()), extension).map(|_| ());
    let clip = decode(bytes, extension).map(|_| ());
    [clip, track].map(|result| format!("{:#}", result.expect_err("the file is hostile")))
}

fn assert_refused(bytes: Vec<u8>, extension: &str, why: &str) {
    let messages = refusals(bytes, extension);
    for message in messages {
        assert!(message.contains(why), "{message}");
    }
}

fn joined(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn be16(value: u16) -> [u8; 2] {
    value.to_be_bytes()
}

fn be32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

/// An MP4 box.
fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    joined(&[&be32(body.len() as u32 + 8), kind, body])
}

/// The header of an MP4 box that says it is `size` bytes long.
fn claiming(kind: &[u8; 4], size: u64) -> Vec<u8> {
    joined(&[&be32(1), kind, &size.to_be_bytes()])
}

/// A box with version and flags before its body.
fn full(kind: &[u8; 4], flags: u32, body: &[u8]) -> Vec<u8> {
    boxed(kind, &joined(&[&be32(flags), body]))
}

fn ftyp() -> Vec<u8> {
    boxed(b"ftyp", b"M4A \0\0\x02\0")
}

/// 16-bit mono PCM at 8 kHz.
fn sowt_entry() -> Vec<u8> {
    let body = joined(&[
        &[0; 6],
        &be16(1),
        &[0; 8],
        &be16(1),
        &be16(16),
        &[0; 4],
        &be32(8_000 << 16),
    ]);
    boxed(b"sowt", &body)
}

/// A version 2 PCM entry that claims `frames` frames in each packet.
fn lpcm_entry(frames: u32) -> Vec<u8> {
    let body = joined(&[
        &[0; 6],
        &be16(1),
        &be16(2),
        &[0; 6],
        &be16(3),
        &be16(16),
        &[0; 4],
        &be32(1 << 16),
        &[0; 4],
        &8_000f64.to_be_bytes(),
        &be32(2),
        &be32(0x7f00_0000),
        &be32(16),
        &be32(0b100),
        &be32(4),
        &be32(frames),
    ]);
    boxed(b"lpcm", &body)
}

/// The sample tables of a file: how many entries each says it has, and the entries.
struct Tables {
    entry: Vec<u8>,
    stts: (u32, Vec<u8>),
    stsc: (u32, Vec<u8>),
    /// The size of every sample, or 0 with a list of them.
    size: u32,
    stsz: (u32, Vec<u8>),
    offsets: (&'static [u8; 4], u32),
}

impl Tables {
    /// One chunk of `samples` samples of two bytes.
    fn of(samples: u32) -> Self {
        Self {
            entry: sowt_entry(),
            stts: (1, joined(&[&be32(samples), &be32(1)])),
            stsc: (1, joined(&[&be32(1), &be32(samples), &be32(1)])),
            size: 2,
            stsz: (samples, Vec::new()),
            offsets: (b"stco", 1),
        }
    }

    /// The movie, with its chunk at `offset`, and `extra` after the track.
    fn moov(&self, offset: u32, extra: &[u8]) -> Vec<u8> {
        let table = |kind, (count, entries): &(u32, Vec<u8>)| {
            full(kind, 0, &joined(&[&be32(*count), entries]))
        };
        let (kind, count) = self.offsets;
        let offset = match kind {
            b"co64" => u64::from(offset).to_be_bytes().to_vec(),
            _ => be32(offset).to_vec(),
        };
        let stbl = boxed(
            b"stbl",
            &joined(&[
                &full(b"stsd", 0, &joined(&[&be32(1), &self.entry])),
                &table(b"stts", &self.stts),
                &table(b"stsc", &self.stsc),
                &full(
                    b"stsz",
                    0,
                    &joined(&[&be32(self.size), &be32(self.stsz.0), &self.stsz.1]),
                ),
                &full(kind, 0, &joined(&[&be32(count), &offset])),
            ]),
        );
        let mdhd = joined(&[&[0; 8], &be32(8_000), &be32(16), &[0; 4]]);
        let hdlr = joined(&[&[0; 4], b"soun", &[0; 13]]);
        let mdia = boxed(
            b"mdia",
            &joined(&[
                &full(b"mdhd", 0, &mdhd),
                &full(b"hdlr", 0, &hdlr),
                &boxed(b"minf", &stbl),
            ]),
        );
        let tkhd = joined(&[&[0; 8], &be32(1), &[0; 24]]);
        let trak = boxed(b"trak", &joined(&[&full(b"tkhd", 0, &tkhd), &mdia]));
        let mvhd = joined(&[&[0; 8], &be32(8_000), &be32(16), &[0; 80]]);
        boxed(b"moov", &joined(&[&full(b"mvhd", 0, &mvhd), &trak, extra]))
    }

    fn file(&self) -> Vec<u8> {
        // The size of the movie does not depend on the offset in it.
        let offset = (ftyp().len() + self.moov(0, &[]).len() + 8) as u32;
        joined(&[&ftyp(), &self.moov(offset, &[]), &boxed(b"mdat", &[1; 32])])
    }
}

#[test]
fn a_small_mp4_of_pcm_plays() {
    let clip = decode(Tables::of(16).file(), "m4a").expect("decodes");
    assert_eq!((clip.sample_rate, clip.samples.len()), (8_000, 16));
}

#[test]
fn a_tag_that_claims_terabytes_is_skipped() {
    const HUGE: u64 = 1 << 45;
    let data = joined(&[&claiming(b"data", HUGE), &be32(1), &[0; 4]]);
    let list = joined(&[
        &claiming(b"ilst", HUGE + 64),
        &claiming(b"\xa9nam", HUGE + 32),
        &data,
    ]);
    let hdlr = joined(&[&[0; 4], b"mdir", &[0; 13]]);
    let meta = full(b"meta", 0, &joined(&[&full(b"hdlr", 0, &hdlr), &list]));
    let clip = decode(with_udta(&boxed(b"meta", &meta[8..])), "m4a").expect("plays");
    assert_eq!(clip.samples.len(), 16);
}

/// A small file whose movie has `body` as its user data.
fn with_udta(body: &[u8]) -> Vec<u8> {
    let tables = Tables::of(16);
    let udta = boxed(b"udta", body);
    let offset = (ftyp().len() + tables.moov(0, &udta).len() + 8) as u32;
    joined(&[
        &ftyp(),
        &tables.moov(offset, &udta),
        &boxed(b"mdat", &[1; 32]),
    ])
}

fn assert_plays(bytes: Vec<u8>) {
    let clip = decode(bytes.clone(), "m4a").expect("the clip plays");
    let track = decode_track(Arc::new(bytes), "m4a").expect("the track plays");
    assert_eq!((clip.samples.len(), track.samples.len()), (16, 16));
}

#[test]
fn leftover_bytes_at_the_end_of_a_file_or_box_are_ignored() {
    for leftover in [1, 3, 7] {
        assert_plays(joined(&[&Tables::of(16).file(), &vec![0; leftover]]));
    }
    // QuickTime may end user data with four zeroes.
    assert_plays(with_udta(&[0; 4]));
}

#[test]
fn a_quicktime_meta_box_without_version_and_flags_plays() {
    let hdlr = joined(&[&[0; 4], b"mdir", &[0; 13]]);
    assert_plays(with_udta(&boxed(b"meta", &full(b"hdlr", 0, &hdlr))));
}

/// Plays what a feed of `bytes` decodes, told that `len` of them matter.
fn feed_error(bytes: Vec<u8>, len: Option<u64>) -> Option<String> {
    let feed = PcmFeed::decode(Cursor::new(bytes), len, "m4a");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !feed.finished() {
        assert!(Instant::now() < deadline, "the feed never finished");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(feed.error().is_some() || feed.format() == Some((8_000, 1)));
    feed.error()
}

/// A file whose movie comes after its sound, as recorders write it.
fn moov_last() -> Vec<u8> {
    let offset = (ftyp().len() + 8) as u32;
    let moov = Tables::of(16).moov(offset, &[]);
    joined(&[&ftyp(), &boxed(b"mdat", &[1; 32]), &moov])
}

#[test]
fn a_box_after_the_media_of_a_video_does_not_silence_it() {
    let media = moov_last();
    let end = media.len() as u64;
    let file = joined(&[&media, &boxed(b"free", &[0; 16])]);
    assert_eq!(feed_error(file, Some(end)), None);
}

#[test]
fn a_fragment_after_the_media_of_a_video_is_still_checked() {
    let mut file = fragmented(1, 0);
    let moof = file.windows(4).position(|w| w == b"moof").expect("built") - 4;
    let after = file.split_off(moof);
    let end = file.len() as u64;
    file.extend(after);
    let error = feed_error(file, Some(end)).expect("refused");
    assert!(error.contains("empty samples"), "{error}");
}

#[test]
fn a_cut_off_mdat_plays_while_streaming() {
    let mut file = Tables::of(16).file();
    // Into the sound itself: the 32 bytes of it are all the file's last box holds.
    file.truncate(file.len() - 8);
    // Symphonia does not open such a file from memory, but the check must not refuse it.
    assert!(crate::mp4::check(&file).is_ok());
    assert_eq!(feed_error(file, None), None);
}

#[test]
fn runs_that_cannot_fit_are_refused_when_the_length_is_not_given() {
    // Audio messages are played without one.
    let error = feed_error(fragmented(8, 2), None).expect("refused");
    assert!(
        error.contains("more samples than the file holds"),
        "{error}"
    );
}

/// Things Symphonia's probe skips on its way to the `ftyp` of an MP4.
const LEADING: [&[u8]; 3] = [
    // A wrong MP3 sync that does not score.
    &[0xff, 0xfa, 0x00, 0x00, 0x01, 0x02, 0x03],
    // ID3 tags whose size is not written as ID3 says, which Symphonia reads all the same.
    b"ID3\x04\x00\x00\x80\x00\x00\x00",
    b"ID3\x03\x00\x00\x80\x00\x00\x00",
];

const NOT_AT_START: &str = "mp4 does not start with ftyp";

/// Runs a decoding call and returns what it says, but panics if it hangs.
fn within<T: Send + 'static>(what: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, wait) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(what());
    });
    wait.recv_timeout(Duration::from_secs(5))
        .expect("the hostile file was never refused")
}

#[test]
fn a_fragment_after_leading_bytes_is_refused_in_a_clip_and_a_track() {
    for leading in LEADING {
        let bytes = joined(&[leading, &fragmented(8, 2)]);
        for message in within(move || refusals(bytes, "m4a")) {
            assert!(message.contains(NOT_AT_START), "{message}");
        }
    }
}

#[test]
fn a_fragment_after_leading_bytes_is_refused_while_streaming() {
    for leading in LEADING {
        let bytes = joined(&[leading, &fragmented(8, 2)]);
        let len = bytes.len() as u64;
        let feed = PcmFeed::decode(Cursor::new(bytes), Some(len), "m4a");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !feed.finished() {
            assert!(
                Instant::now() < deadline,
                "the streamed file was never refused"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let error = feed.error().expect("the stream refuses it");
        assert!(error.contains(NOT_AT_START), "{error}");
        assert!(feed.source(Duration::ZERO).is_none());
    }
}

#[test]
fn tables_that_claim_billions_of_entries_are_refused() {
    const MANY: u32 = u32::MAX;
    let stts = |mut tables: Tables| {
        tables.stts.0 = MANY;
        tables
    };
    let stsc = |mut tables: Tables| {
        tables.stsc.0 = MANY;
        tables
    };
    let stsz = |mut tables: Tables| {
        tables.size = 0;
        tables.stsz.0 = MANY;
        tables
    };
    let stco = |mut tables: Tables| {
        tables.offsets = (b"stco", MANY);
        tables
    };
    let co64 = |mut tables: Tables| {
        tables.offsets = (b"co64", MANY);
        tables
    };
    for claim in [stts, stsc, stsz, stco, co64] {
        assert_refused(
            claim(Tables::of(16)).file(),
            "m4a",
            "unexpected end of atom",
        );
    }
}

#[test]
fn a_sample_of_four_gigabytes_is_refused() {
    let mut tables = Tables::of(16);
    tables.size = u32::MAX;
    assert_refused(tables.file(), "m4a", "has no samples");
}

#[test]
fn a_packet_of_billions_of_frames_is_refused() {
    let mut tables = Tables::of(16);
    tables.entry = lpcm_entry(u32::MAX);
    assert_refused(tables.file(), "m4a", "has no samples");
}

/// A fragmented MP4 whose fragment has `runs` runs that each claim four billion samples of
/// `sample_size` bytes, without saying anything about any of them.
fn fragmented(runs: u32, sample_size: u32) -> Vec<u8> {
    let mut tables = Tables::of(0);
    tables.stts = (0, Vec::new());
    tables.stsc = (0, Vec::new());
    tables.size = 0;
    tables.stsz = (0, Vec::new());
    let trex = [1, 1, 1, sample_size, 0].map(be32).concat();
    let mvex = boxed(b"mvex", &full(b"trex", 0, &trex));
    let traf = boxed(
        b"traf",
        &joined(&[
            &full(b"tfhd", 0x02_0000, &be32(1)),
            &full(b"trun", 0, &be32(u32::MAX)),
        ]),
    );
    let trafs = traf.repeat(runs as usize);
    let moof = boxed(b"moof", &joined(&[&full(b"mfhd", 0, &be32(1)), &trafs]));
    joined(&[
        &ftyp(),
        &tables.moov(0, &mvex),
        &moof,
        &boxed(b"mdat", &[1; 32]),
    ])
}

#[test]
fn runs_of_billions_of_samples_are_refused() {
    // Walked one by one, eight of these would take minutes.
    assert_refused(fragmented(8, 2), "m4a", "more samples than the file holds");
    assert_refused(fragmented(1, 0), "m4a", "empty samples");
}

#[test]
fn a_wav_tag_that_claims_gigabytes_is_refused() {
    let le = u32::to_le_bytes;
    let file = joined(&[
        b"RIFF",
        &le(u32::MAX),
        b"WAVE",
        b"LIST",
        &le(u32::MAX - 16),
        b"INFO",
        b"INAM",
        &le(u32::MAX - 64),
        b"short",
    ]);
    assert_refused(file, "wav", "unexpected end of file");
}

/// A WAV of one channel of 16-bit silence that claims `rate`.
fn wav(rate: u32) -> Vec<u8> {
    let le = u32::to_le_bytes;
    let format = [1u16, 1].map(u16::to_le_bytes).concat();
    let align = [2u16, 16].map(u16::to_le_bytes).concat();
    joined(&[
        b"RIFF",
        &le(36 + 320),
        b"WAVEfmt ",
        &le(16),
        &format,
        &le(rate),
        &le(rate.wrapping_mul(2)),
        &align,
        b"data",
        &le(320),
        &[0; 320],
    ])
}

#[test]
fn a_rate_no_recording_has_is_refused() {
    assert!(decode(wav(384_000), "wav").is_ok());
    assert_refused(wav(4_000_000_000), "wav", "invalid audio format");
}

#[test]
fn an_id3_picture_that_claims_gigabytes_is_refused() {
    let tag = joined(&[
        b"ID3\x03\0\0",
        &[0x7f; 4],
        b"APIC",
        &be32(u32::MAX - 64),
        &[0; 2],
        b"short",
    ]);
    assert_refused(tag, "mp3", "unexpected end of file");
}

/// A FLAC file with one more metadata block of `kind` after the stream information.
fn flac(kind: u8, block: &[u8]) -> Vec<u8> {
    let rate_channels_bits = (44_100u64 << 44) | (15 << 36);
    let info = joined(&[
        &be16(4_096),
        &be16(4_096),
        &[0; 6],
        &rate_channels_bits.to_be_bytes(),
        &[0; 16],
    ]);
    joined(&[
        b"fLaC",
        &be32(info.len() as u32),
        &info,
        &be32((u32::from(0x80 | kind) << 24) | block.len() as u32),
        block,
    ])
}

#[test]
fn flac_lengths_of_gigabytes_are_refused() {
    const GIGABYTES: u32 = u32::MAX - 64;
    let comment = joined(&[&[0; 4], &1u32.to_le_bytes(), &GIGABYTES.to_le_bytes()]);
    let media_type = joined(&[&be32(3), &be32(GIGABYTES)]);
    let description = joined(&[&be32(3), &be32(0), &be32(GIGABYTES)]);
    for (kind, block) in [(4, comment), (6, media_type), (6, description)] {
        assert_refused(flac(kind, &block), "flac", "out of bounds");
    }
}

/// Bits in the order of Vorbis, from the lowest of each byte.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: usize,
}

impl Bits {
    fn put(&mut self, value: u32, width: u32) {
        for bit in 0..width {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let last = self.bytes.len() - 1;
            self.bytes[last] |= (((value >> bit) & 1) as u8) << (self.used % 8);
            self.used += 1;
        }
    }
}

/// The checksum of an Ogg page.
fn ogg_crc(page: &[u8]) -> u32 {
    page.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ (u32::from(*byte) << 24), |crc, _| {
            (crc << 1) ^ if crc >> 31 == 1 { 0x04c1_1db7 } else { 0 }
        })
    })
}

/// An Ogg page of one short packet.
fn ogg_page(flags: u8, sequence: u32, packet: &[u8]) -> Vec<u8> {
    let mut page = joined(&[
        b"OggS\0",
        &[flags],
        &[0; 8],
        &7u32.to_le_bytes(),
        &sequence.to_le_bytes(),
        &[0; 4],
        &[1, packet.len() as u8],
        packet,
    ]);
    let crc = ogg_crc(&page);
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    page
}

#[test]
fn a_vorbis_codebook_of_millions_of_values_is_refused() {
    let head = joined(&[
        b"\x01vorbis",
        &[0; 4],
        &[1],
        &8_000u32.to_le_bytes(),
        &[0; 12],
        &[0xb8, 1],
    ]);
    let comments = joined(&[b"\x03vorbis", &[0; 8], &[1]]);
    // One codebook of 2^17 codes of 17 bits, listed by length in a few bytes.
    let mut book = Bits::default();
    book.put(0, 8);
    book.put(0x56_4342, 24);
    book.put(8, 16);
    book.put(1 << 17, 24);
    book.put(1, 1);
    book.put(16, 5);
    book.put(1 << 17, 18);
    let setup = joined(&[b"\x05vorbis", &book.bytes, &[0; 16]]);
    let file = joined(&[
        &ogg_page(2, 0, &head),
        &ogg_page(0, 1, &comments),
        &ogg_page(0, 2, &setup),
        &ogg_page(4, 3, &[0]),
    ]);
    assert_refused(file, "ogg", "unexpected end of bitstream");
}
