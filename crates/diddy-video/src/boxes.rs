//! Checking the box sizes of an MP4 file before the `mp4` crate reads it.
//!
//! That crate allocates what a box says it holds, and in `meta` it does not
//! even compare that with the box around it: a file of 97 bytes made it ask
//! for 32 TiB, which ends the process (there is no panic to catch). A box of
//! size 0 inside another one makes it read the same header for ever.
//!
//! [`check`] walks the boxes the crate goes into, the way it does, and
//! allocates nothing by a declared size. It follows the crate's grammar, so
//! it cannot be made to nest deeper than that.

use std::io::{self, Read, Seek, SeekFrom};

/// Largest box the crate reads into memory. The sample tables of a table of
/// three million samples (13 hours at 60 frames a second) take 24 MiB.
const MAX_BODY: u64 = 32 * 1024 * 1024;

/// Largest sample read: several times an uncompressed 4K picture.
const MAX_SAMPLE: u32 = 32 * 1024 * 1024;

/// A box the crate looks into for more boxes.
#[derive(Clone, Copy)]
enum Parent {
    Moov,
    Udta,
    Trak,
    Mdia,
    Minf,
    Dinf,
    Stbl,
    Mvex,
    Moof,
    Traf,
    Ilst,
    /// One entry of `ilst`.
    Item,
}

/// What the crate does with a box.
enum Use {
    Children(Parent),
    Meta,
    /// `dref`, which has a count before its boxes.
    References,
    /// Read, so it has to be small.
    Body,
    /// `ilst`'s `data`, whose length is what follows 16 bytes.
    Data,
    Skip,
}

fn use_of(parent: Parent, name: &[u8; 4]) -> Use {
    use Parent::*;
    match (parent, name) {
        (Moov, b"trak") => Use::Children(Trak),
        (Moov, b"udta") => Use::Children(Udta),
        (Moov, b"mvex") => Use::Children(Mvex),
        (Moov | Udta | Trak, b"meta") => Use::Meta,
        (Trak, b"mdia") => Use::Children(Mdia),
        (Mdia, b"minf") => Use::Children(Minf),
        (Minf, b"dinf") => Use::Children(Dinf),
        (Minf, b"stbl") => Use::Children(Stbl),
        (Dinf, b"dref") => Use::References,
        (Moof, b"traf") => Use::Children(Traf),
        (Ilst, b"\xa9nam" | b"\xa9day" | b"covr" | b"desc") => Use::Children(Item),
        (Item, b"data") => Use::Data,
        (Moov, b"mvhd")
        | (Trak, b"tkhd" | b"edts")
        | (Mdia, b"mdhd" | b"hdlr")
        | (Minf, b"vmhd" | b"smhd")
        | (Stbl, b"stsd" | b"stts" | b"ctts" | b"stss" | b"stsc" | b"stsz" | b"stco" | b"co64")
        | (Mvex, b"mehd" | b"trex")
        | (Moof, b"mfhd")
        | (Traf, b"tfhd" | b"tfdt" | b"trun") => Use::Body,
        _ => Use::Skip,
    }
}

/// A box header as the crate counts it: a box with a 64-bit size is taken to
/// start 8 bytes later and to be 8 bytes shorter, so its contents always run
/// from `start + 8` to `start + size`.
struct Header {
    name: [u8; 4],
    start: u64,
    size: u64,
}

impl Header {
    fn end(&self) -> u64 {
        self.start.saturating_add(self.size)
    }

    fn body_is_small(&self) -> bool {
        self.size.saturating_sub(8) <= MAX_BODY
    }
}

fn read_array<const N: usize>(reader: &mut (impl Read + Seek), at: u64) -> io::Result<[u8; N]> {
    reader.seek(SeekFrom::Start(at))?;
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The header at `at`, `None` for a size the crate refuses too.
fn header(reader: &mut (impl Read + Seek), at: u64) -> io::Result<Option<Header>> {
    let [a, b, c, d, name @ ..] = read_array::<8>(reader, at)?;
    let (start, size) = match u32::from_be_bytes([a, b, c, d]) {
        1 => match u64::from_be_bytes(read_array(reader, at + 8)?) {
            0 => (at + 8, 0),
            1..=15 => return Ok(None),
            long => (at + 8, long - 8),
        },
        size => (at, u64::from(size)),
    };
    Ok(Some(Header { name, start, size }))
}

/// Whether the crate can read the header of a file of `size` bytes without
/// allocating more than the file holds. Reads only what the crate reads too,
/// so a file that is still downloading is not waited for any longer.
pub(crate) fn check(reader: &mut (impl Read + Seek), size: u64) -> io::Result<bool> {
    let mut at = 0;
    while at < size {
        let Some(found) = header(reader, at)? else {
            return Ok(false);
        };
        if found.size > size {
            return Ok(false);
        }
        // The crate stops here.
        if found.size == 0 {
            break;
        }
        if matches!(&found.name, b"ftyp" | b"moov" | b"moof" | b"emsg") {
            let end = found.end();
            if found.size < 8 || end > size {
                return Ok(false);
            }
            let fine = match &found.name {
                b"moov" => children(reader, Parent::Moov, found.start + 8, end)?,
                b"moof" => children(reader, Parent::Moof, found.start + 8, end)?,
                b"emsg" => event(reader, &found)?,
                _ => found.body_is_small(),
            };
            if !fine {
                return Ok(false);
            }
        }
        at = found.end();
    }
    Ok(true)
}

/// Largest sample entry kept: a few parameter sets and a colour profile.
const MAX_ENTRY: u64 = 1024 * 1024;

/// The first box called `name` between `at` and `end`.
fn find(
    reader: &mut (impl Read + Seek),
    name: &[u8; 4],
    mut at: u64,
    end: u64,
) -> io::Result<Option<Header>> {
    while at < end {
        let Some(found) = child(reader, at, end)? else {
            break;
        };
        if &found.name == name {
            return Ok(Some(found));
        }
        at = found.end();
    }
    Ok(None)
}

/// The number of a track, and the type and contents of its sample entry.
pub(crate) type SampleEntry = (u32, [u8; 4], Vec<u8>);

/// The first sample entry of every track that has one of type `names`: for
/// codecs the crate does not know, in a file of `size` bytes that [`check`]
/// accepted.
pub(crate) fn sample_entries(
    reader: &mut (impl Read + Seek),
    size: u64,
    names: &[&[u8; 4]],
) -> io::Result<Vec<SampleEntry>> {
    let mut entries = Vec::new();
    let Some(moov) = find(reader, b"moov", 0, size)? else {
        return Ok(entries);
    };
    let mut at = moov.start + 8;
    'tracks: while let Some(trak) = find(reader, b"trak", at, moov.end())? {
        at = trak.end();
        let Some(tkhd) = find(reader, b"tkhd", trak.start + 8, trak.end())? else {
            continue;
        };
        // The track's number follows two times, which version 1 has in 64 bits.
        let [version] = read_array(reader, tkhd.start + 8)?;
        let times = if version == 1 { 16 } else { 8 };
        let track = u32::from_be_bytes(read_array(reader, tkhd.start + 12 + times)?);
        let mut inner = trak;
        for name in [b"mdia", b"minf", b"stbl", b"stsd"] {
            match find(reader, name, inner.start + 8, inner.end())? {
                Some(found) => inner = found,
                None => continue 'tracks,
            }
        }
        // After version, flags and the number of entries.
        let first = inner.start + 16;
        if first >= inner.end() {
            continue;
        }
        let Some(entry) = child(reader, first, inner.end())? else {
            continue;
        };
        if entry.size > MAX_ENTRY || !names.contains(&&entry.name) {
            continue;
        }
        reader.seek(SeekFrom::Start(entry.start + 8))?;
        let mut body = vec![0; entry.size as usize - 8];
        reader.read_exact(&mut body)?;
        entries.push((track, entry.name, body));
    }
    Ok(entries)
}

/// The header of a box that has to lie between `at` and `end`, `None` if it
/// does not.
fn child(reader: &mut (impl Read + Seek), at: u64, end: u64) -> io::Result<Option<Header>> {
    // Less than a header left: the crate would read past the box around it.
    if end - at < 8 {
        return Ok(None);
    }
    Ok(header(reader, at)?.filter(|found| found.size >= 8 && found.end() <= end))
}

/// Whether all boxes from `at` to `end`, inside a box of kind `parent`, fit.
fn children(
    reader: &mut (impl Read + Seek),
    parent: Parent,
    mut at: u64,
    end: u64,
) -> io::Result<bool> {
    while at < end {
        let Some(found) = child(reader, at, end)? else {
            return Ok(false);
        };
        let fine = match use_of(parent, &found.name) {
            Use::Children(kind) => children(reader, kind, found.start + 8, found.end())?,
            Use::Meta => meta(reader, &found)?,
            Use::References => references(reader, &found)?,
            Use::Body => found.body_is_small(),
            Use::Data => found.size >= 16 && found.body_is_small(),
            Use::Skip => true,
        };
        if !fine {
            return Ok(false);
        }
        at = found.end();
    }
    Ok(true)
}

/// `meta` as the crate reads it: with or without version and flags, and with
/// `ilst` parsed only for the `mdir` handler. Under any other handler every
/// box but `hdlr` is read into memory.
fn meta(reader: &mut (impl Read + Seek), meta: &Header) -> io::Result<bool> {
    if meta.size < 12 {
        return Ok(false);
    }
    let mut first = meta.start + 8;
    if u32::from_be_bytes(read_array(reader, first)?) == 0 {
        first += 4;
    } else if meta.size < 16 || &read_array(reader, first + 4)? != b"hdlr" {
        return Ok(false);
    }
    let end = meta.end();
    // The handler first: the last one counts.
    let mut handler = [0; 4];
    let mut at = first;
    while at < end {
        let Some(found) = child(reader, at, end)? else {
            return Ok(false);
        };
        if &found.name == b"hdlr" {
            if found.size < 20 || !found.body_is_small() {
                return Ok(false);
            }
            handler = read_array(reader, found.start + 16)?;
        }
        at = found.end();
    }
    let mut at = first;
    while at < end {
        let Some(found) = child(reader, at, end)? else {
            return Ok(false);
        };
        let fine = match (&handler, &found.name) {
            (b"mdir", b"ilst") => children(reader, Parent::Ilst, found.start + 8, found.end())?,
            (b"mdir", _) | (_, b"hdlr") => true,
            _ => found.body_is_small(),
        };
        if !fine {
            return Ok(false);
        }
        at = found.end();
    }
    Ok(true)
}

/// `dref`: the crate reads at most as many boxes as it counts, and goes
/// round that often even if a box does not move it on.
fn references(reader: &mut (impl Read + Seek), dref: &Header) -> io::Result<bool> {
    if dref.size < 16 {
        return Ok(false);
    }
    let count = u32::from_be_bytes(read_array(reader, dref.start + 12)?);
    let end = dref.end();
    let mut at = dref.start + 16;
    for _ in 0..count {
        if at >= end {
            break;
        }
        let Some(found) = child(reader, at, end)? else {
            return Ok(false);
        };
        at = found.end();
    }
    Ok(true)
}

/// `emsg`: its two strings have to end inside the box, or the crate reads on
/// through the file for them and takes the length of the rest from that.
fn event(reader: &mut (impl Read + Seek), emsg: &Header) -> io::Result<bool> {
    if !emsg.body_is_small() {
        return Ok(false);
    }
    let mut body = Vec::new();
    reader.seek(SeekFrom::Start(emsg.start + 8))?;
    Read::take(&mut *reader, emsg.size - 8).read_to_end(&mut body)?;
    // Before the strings, and after them.
    let (before, after) = match body.first() {
        Some(0) => (4, 16),
        Some(1) => (24, 0),
        // The crate refuses any other version before reading on.
        _ => return Ok(true),
    };
    let Some(strings) = body.get(before..) else {
        return Ok(false);
    };
    let mut ends = strings
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == 0)
        .map(|(at, _)| at + 1);
    Ok(ends.nth(1).is_some_and(|end| strings.len() - end >= after))
}

/// Whether samples of these sizes may be read from a file of `file` bytes:
/// the crate makes room for a sample before reading it.
pub(crate) fn sample_sizes_fit(sizes: impl IntoIterator<Item = u32>, file: u64) -> bool {
    sizes
        .into_iter()
        .all(|size| size <= MAX_SAMPLE && u64::from(size) <= file)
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
    pub(crate) fn claiming(kind: &[u8; 4], size: u64) -> Vec<u8> {
        let mut bytes = 1u32.to_be_bytes().to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(&size.to_be_bytes());
        bytes
    }

    fn hdlr(handler: &[u8; 4]) -> Vec<u8> {
        let mut body = vec![0; 8];
        body.extend_from_slice(handler);
        body.extend_from_slice(&[0; 13]);
        boxed(b"hdlr", &body)
    }

    /// `ftyp` and a `moov` of `parts`.
    pub(crate) fn file(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = boxed(b"ftyp", b"isom\0\0\x02\0");
        bytes.extend(boxed(b"moov", &parts.concat()));
        bytes
    }

    /// `moov/udta/meta` of `parts`, after version and flags.
    pub(crate) fn metadata(handler: &[u8; 4], parts: &[Vec<u8>]) -> Vec<u8> {
        let mut meta = vec![0; 4];
        meta.extend(hdlr(handler));
        meta.extend(parts.concat());
        file(&[boxed(b"udta", &boxed(b"meta", &meta))])
    }

    /// The files of the report: each makes the crate allocate 32 TiB.
    pub(crate) fn hostile_metadata() -> [Vec<u8>; 3] {
        const HUGE: u64 = 1 << 45;
        let item = [claiming(b"data", HUGE), vec![0, 0, 0, 1, 0, 0, 0, 0]].concat();
        // The `ilst` and the item claim as much, so that `data` is not
        // bigger than the box around it.
        let list = [
            claiming(b"ilst", HUGE + 64),
            claiming(b"\xa9nam", HUGE + 32),
            item,
        ]
        .concat();
        [
            metadata(b"mdta", &[claiming(b"free", HUGE)]),
            metadata(b"mdir", &[claiming(b"hdlr", HUGE), vec![0; 24]]),
            metadata(b"mdir", &[list]),
        ]
    }

    fn accepted(bytes: &[u8]) -> bool {
        check(&mut Cursor::new(bytes), bytes.len() as u64).unwrap_or(false)
    }

    #[test]
    fn ordinary_files_pass() {
        assert!(accepted(include_bytes!("fixtures/clip.mp4")));
        let data = boxed(b"data", &[0, 0, 0, 1, 0, 0, 0, 0, b'x']);
        let list = boxed(b"ilst", &boxed(b"\xa9nam", &data));
        assert!(accepted(&metadata(b"mdir", &[list])));
        // A phone's QuickTime `meta`: no version and flags, keys and values.
        let meta = [
            hdlr(b"mdta"),
            boxed(b"keys", &[0; 8]),
            boxed(b"ilst", &[1; 8]),
        ]
        .concat();
        assert!(accepted(&file(&[boxed(b"meta", &meta)])));
        // A 64-bit size that is true.
        let long = [claiming(b"free", 20), vec![0; 4]].concat();
        assert!(accepted(&file(std::slice::from_ref(&long))));
        // A last box that was cut off is only skipped.
        let mut cut = file(&[]);
        cut.extend_from_slice(&[0, 0, 0, 30, b'm', b'd', b'a', b't', 1, 2]);
        assert!(accepted(&cut));
        // Zeros at the end stop the crate.
        let mut padded = file(&[]);
        padded.extend_from_slice(&[0; 16]);
        assert!(accepted(&padded));
    }

    #[test]
    fn sample_entries_are_found_by_their_type() {
        let entries = |bytes: &[u8]| -> Vec<(u32, [u8; 4])> {
            let names = [b"avc1", b"mp4a"];
            sample_entries(&mut Cursor::new(bytes), bytes.len() as u64, &names)
                .unwrap()
                .into_iter()
                .map(|(track, name, _)| (track, name))
                .collect()
        };
        let clip = include_bytes!("fixtures/clip.mp4");
        assert_eq!(entries(clip), [(1, *b"avc1"), (2, *b"mp4a")]);
        assert_eq!(entries(&file(&[])), []);
        // A track with nothing in it, one whose table has no entry, one with
        // another codec, then one that counts.
        let track = |number: u8, rest: Vec<u8>| {
            let mut tkhd = vec![0; 84];
            tkhd[15] = number;
            boxed(b"trak", &[boxed(b"tkhd", &tkhd), rest].concat())
        };
        let table = |entry: Vec<u8>| {
            let stsd = boxed(b"stsd", &[vec![0; 8], entry].concat());
            boxed(b"mdia", &boxed(b"minf", &boxed(b"stbl", &stsd)))
        };
        let bytes = file(&[
            track(1, Vec::new()),
            track(2, table(Vec::new())),
            track(3, table(boxed(b"vp09", &[1]))),
            track(4, table(boxed(b"avc1", &[1]))),
        ]);
        assert_eq!(entries(&bytes), [(4, *b"avc1")]);
    }

    #[test]
    fn a_box_bigger_than_its_parent_is_refused() {
        for bytes in hostile_metadata() {
            assert!(bytes.len() < 200);
            assert!(!accepted(&bytes));
        }
        // The same one level further up, and the `meta` of a track.
        assert!(!accepted(&file(&[claiming(b"udta", 1 << 45)])));
        let meta = [vec![0; 4], hdlr(b"mdta"), claiming(b"free", 1 << 45)].concat();
        assert!(!accepted(&file(&[boxed(b"trak", &boxed(b"meta", &meta))])));
    }

    #[test]
    fn boxes_that_would_not_move_the_crate_on_are_refused() {
        // QuickTime's four zeros at the end of `udta`, then another box.
        let udta = boxed(b"udta", &[0; 4]);
        assert!(!accepted(&file(&[udta, boxed(b"free", &[0; 4])])));
        assert!(!accepted(&file(&[boxed(b"udta", &[0; 8])])));
        // A reference that stays where it is, four thousand million times.
        let mut dref = vec![0, 0, 0, 0, 255, 255, 255, 255];
        dref.extend_from_slice(&[0; 8]);
        let dinf = boxed(b"dinf", &boxed(b"dref", &dref));
        let trak = boxed(b"trak", &boxed(b"mdia", &boxed(b"minf", &dinf)));
        assert!(!accepted(&file(&[trak])));
    }

    #[test]
    fn an_event_whose_strings_do_not_end_is_refused() {
        let with = |body: &[u8]| {
            let mut bytes = file(&[]);
            bytes.extend(boxed(b"emsg", body));
            bytes.extend(boxed(b"mdat", &[1; 64]));
            bytes
        };
        let mut good = vec![0, 0, 0, 0, b'a', 0, b'b', 0];
        good.extend_from_slice(&[0; 16]);
        assert!(accepted(&with(&good)));
        assert!(!accepted(&with(&good[..good.len() - 1])));
        assert!(!accepted(&with(&[0, 0, 0, 0, b'a', b'b'])));
    }

    #[test]
    fn a_body_too_big_to_keep_in_memory_is_refused() {
        // Only the headers of a file that says it is 100 MiB.
        let size = 100 * 1024 * 1024;
        let mut bytes = boxed(b"ftyp", b"isom\0\0\x02\0");
        for kind in [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsz"] {
            let left = size - bytes.len() as u32;
            bytes.extend_from_slice(&left.to_be_bytes());
            bytes.extend_from_slice(kind);
        }
        assert!(!check(&mut Cursor::new(bytes), u64::from(size)).unwrap());
    }

    #[test]
    fn samples_are_no_bigger_than_the_file_or_the_limit() {
        assert!(sample_sizes_fit([0, 10, 100], 100));
        assert!(!sample_sizes_fit([10, 101], 100));
        assert!(!sample_sizes_fit([u32::MAX], 100));
        assert!(!sample_sizes_fit([MAX_SAMPLE + 1], u64::MAX));
    }
}
