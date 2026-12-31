//! Moving the header of an MP4 or QuickTime video in front of its samples
//! ("faststart", #640), so that players can start while it downloads.
//!
//! Phones and many recorders write the header (`moov`) last, after the
//! samples (`mdat`). A player needs the header first, and Matrix servers
//! do not let it fetch the end of a file early (no range requests), so such
//! a video only starts once it has downloaded completely. Moving the header
//! to the front shifts the samples back by its size; the chunk offsets in
//! the header (`stco`/`co64`) are moved along. Nothing else changes.

/// A box at the top of the file or inside another: where it starts, how
/// long it is (header included), how long its header is and its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Atom {
    start: usize,
    len: usize,
    header: usize,
    kind: [u8; 4],
}

/// The boxes within `bytes[from..to]`, or `None` if they do not add up.
fn atoms(bytes: &[u8], from: usize, to: usize) -> Option<Vec<Atom>> {
    let mut atoms = Vec::new();
    let mut pos = from;
    while pos < to {
        let head = bytes.get(pos..pos.checked_add(8)?)?;
        let short = u32::from_be_bytes(head[..4].try_into().ok()?) as usize;
        let kind: [u8; 4] = head[4..8].try_into().ok()?;
        let (len, header) = match short {
            0 => (to - pos, 8),
            1 => {
                let long = bytes.get(pos + 8..pos + 16)?;
                let long = u64::from_be_bytes(long.try_into().ok()?);
                (usize::try_from(long).ok()?, 16)
            }
            len => (len, 8),
        };
        if len < header || pos.checked_add(len)? > to {
            return None;
        }
        atoms.push(Atom {
            start: pos,
            len,
            header,
            kind,
        });
        pos += len;
    }
    Some(atoms)
}

/// Boxes on the way from `moov` to the chunk offsets.
const CONTAINERS: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];

/// Adds `shift` to every chunk offset in `moov` (a copy of the header box)
/// that points into `moved` (byte range of the original file). Returns
/// `None` if a track has no chunk offsets or an offset would overflow.
fn shift_offsets(moov: &mut [u8], moved: std::ops::Range<u64>, shift: i64) -> Option<()> {
    fn walk(
        bytes: &mut [u8],
        from: usize,
        to: usize,
        moved: &std::ops::Range<u64>,
        shift: i64,
        depth: usize,
    ) -> Option<usize> {
        // Each container has its level: a file that nests them deeper would
        // only overflow the stack.
        if depth > CONTAINERS.len() {
            return None;
        }
        let mut tables = 0;
        for atom in atoms(bytes, from, to)? {
            let body = atom.start + atom.header;
            let end = atom.start + atom.len;
            match &atom.kind {
                kind if CONTAINERS.contains(&kind) => {
                    let found = walk(bytes, body, end, moved, shift, depth + 1)?;
                    // Every track must have its offsets moved.
                    if kind == b"trak" && found == 0 {
                        return None;
                    }
                    tables += found;
                }
                kind @ (b"stco" | b"co64") => {
                    let wide = kind == b"co64";
                    let count = bytes.get(body + 4..body + 8)?;
                    let count = u32::from_be_bytes(count.try_into().ok()?) as usize;
                    let size = if wide { 8 } else { 4 };
                    let entries = body + 8;
                    if entries.checked_add(count.checked_mul(size)?)? > end {
                        return None;
                    }
                    for index in 0..count {
                        let at = entries + index * size;
                        let field = &mut bytes[at..at + size];
                        let offset = if wide {
                            u64::from_be_bytes(field.try_into().ok()?)
                        } else {
                            u64::from(u32::from_be_bytes(field.try_into().ok()?))
                        };
                        if !moved.contains(&offset) {
                            continue;
                        }
                        let offset = offset.checked_add_signed(shift)?;
                        if wide {
                            field.copy_from_slice(&offset.to_be_bytes());
                        } else {
                            field.copy_from_slice(&u32::try_from(offset).ok()?.to_be_bytes());
                        }
                    }
                    tables += 1;
                }
                // A compressed header cannot be changed here.
                b"cmov" => return None,
                _ => {}
            }
        }
        Some(tables)
    }
    let len = moov.len();
    walk(moov, 0, len, &moved, shift, 0).map(|_| ())
}

/// The file with its header moved in front of its samples, or `None` when
/// it already is there, is no MP4/QuickTime file, is fragmented or cannot
/// be changed safely. The samples and every other box stay as they are.
pub fn faststart(bytes: &[u8]) -> Option<Vec<u8>> {
    let top = atoms(bytes, 0, bytes.len())?;
    if !top.iter().any(|atom| atom.kind == *b"ftyp") {
        return None;
    }
    if top.iter().any(|atom| atom.kind == *b"moof") {
        return None;
    }
    let moov_index = top.iter().position(|atom| atom.kind == *b"moov")?;
    let mdat_index = top.iter().position(|atom| atom.kind == *b"mdat")?;
    if moov_index < mdat_index || top.iter().filter(|a| a.kind == *b"moov").count() != 1 {
        return None;
    }
    let moov = top[moov_index];
    let insert = top[mdat_index].start;
    let original = &bytes[moov.start..moov.start + moov.len];
    // A zero size extends to EOF, which would now include the samples.
    let mut header = if original.starts_with(&[0; 4]) {
        let size = u32::try_from(moov.len).ok()?;
        [&size.to_be_bytes()[..], &original[4..]].concat()
    } else {
        original.to_vec()
    };
    // Everything from the first `mdat` to the old header moves back by the
    // header's length; what came after the header stays where it was.
    let moved = insert as u64..moov.start as u64;
    shift_offsets(&mut header, moved, i64::try_from(moov.len).ok()?)?;
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..insert]);
    out.extend_from_slice(&header);
    out.extend_from_slice(&bytes[insert..moov.start]);
    out.extend_from_slice(&bytes[moov.start + moov.len..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn stco(offsets: &[u32]) -> Vec<u8> {
        let mut body = vec![0, 0, 0, 0];
        body.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
        for offset in offsets {
            body.extend_from_slice(&offset.to_be_bytes());
        }
        atom(b"stco", &body)
    }

    fn co64(offsets: &[u64]) -> Vec<u8> {
        let mut body = vec![0, 0, 0, 0];
        body.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
        for offset in offsets {
            body.extend_from_slice(&offset.to_be_bytes());
        }
        atom(b"co64", &body)
    }

    fn track(table: Vec<u8>) -> Vec<u8> {
        let stbl = atom(b"stbl", &[atom(b"stsz", &[0; 12]), table].concat());
        let minf = atom(b"minf", &stbl);
        let mdia = atom(b"mdia", &[atom(b"mdhd", &[0; 24]), minf].concat());
        atom(b"trak", &[atom(b"tkhd", &[0; 84]), mdia].concat())
    }

    fn moov(tracks: Vec<Vec<u8>>) -> Vec<u8> {
        atom(
            b"moov",
            &[vec![atom(b"mvhd", &[0; 100])], tracks].concat().concat(),
        )
    }

    /// The chunk offsets of every track, in the order the tracks come.
    fn offsets(file: &[u8]) -> Vec<u64> {
        fn walk(bytes: &[u8], from: usize, to: usize, out: &mut Vec<u64>) {
            for atom in atoms(bytes, from, to).unwrap() {
                let body = atom.start + atom.header;
                let end = atom.start + atom.len;
                if CONTAINERS.contains(&&atom.kind) {
                    walk(bytes, body, end, out);
                } else if atom.kind == *b"stco" || atom.kind == *b"co64" {
                    let size = if atom.kind == *b"co64" { 8 } else { 4 };
                    for at in (body + 8..end).step_by(size) {
                        let field = &bytes[at..at + size];
                        out.push(if size == 8 {
                            u64::from_be_bytes(field.try_into().unwrap())
                        } else {
                            u64::from(u32::from_be_bytes(field.try_into().unwrap()))
                        });
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(file, 0, file.len(), &mut out);
        out
    }

    fn kinds(file: &[u8]) -> Vec<String> {
        atoms(file, 0, file.len())
            .unwrap()
            .iter()
            .map(|atom| String::from_utf8_lossy(&atom.kind).into_owned())
            .collect()
    }

    /// A phone-style file: ftyp, mdat with two chunks per track, moov last.
    fn slow_file() -> Vec<u8> {
        let ftyp = atom(b"ftyp", b"isom\0\0\0\0isomiso2");
        let payload: Vec<u8> = (0..64u8).collect();
        let mdat = atom(b"mdat", &payload);
        let base = (ftyp.len() + 8) as u32;
        let moov = moov(vec![
            track(stco(&[base, base + 32])),
            track(co64(&[u64::from(base) + 16, u64::from(base) + 48])),
        ]);
        [ftyp, mdat, moov, atom(b"udta", b"meta")].concat()
    }

    #[test]
    fn the_header_moves_in_front_and_the_offsets_follow_the_samples() {
        let slow = slow_file();
        let fast = faststart(&slow).expect("moved");
        assert_eq!(fast.len(), slow.len());
        assert_eq!(kinds(&slow), ["ftyp", "mdat", "moov", "udta"]);
        assert_eq!(kinds(&fast), ["ftyp", "moov", "mdat", "udta"]);
        let before = offsets(&slow);
        let after = offsets(&fast);
        assert_eq!(before.len(), 4);
        for (old, new) in before.iter().zip(&after) {
            let (old, new) = (*old as usize, *new as usize);
            assert_eq!(slow[old..old + 16], fast[new..new + 16]);
        }
        // Already fast: nothing to do.
        assert_eq!(faststart(&fast), None);
    }

    #[test]
    fn a_zero_sized_final_moov_ends_before_the_relocated_samples() {
        let ftyp = atom(b"ftyp", b"isom");
        let mdat = atom(b"mdat", b"abcdefgh");
        let base = (ftyp.len() + 8) as u32;
        let mut header = moov(vec![
            track(stco(&[base])),
            track(co64(&[u64::from(base) + 4])),
        ]);
        header[..4].fill(0);
        let shifted = u64::from(base) + header.len() as u64;
        let slow = [ftyp, mdat.clone(), header].concat();

        let fast = faststart(&slow).expect("moved");
        assert_eq!(fast.len(), slow.len());
        assert_eq!(kinds(&fast), ["ftyp", "moov", "mdat"]);
        assert_eq!(offsets(&fast), [shifted, shifted + 4]);
        assert_eq!(&fast[shifted as usize - 8..], mdat);
    }

    #[test]
    fn a_real_recording_keeps_its_samples() {
        // x264 wrote this one header first (ftyp, moov, free, mdat); move
        // the header to the end as phones do, then back.
        let fast = include_bytes!("../../diddy-video/src/fixtures/clip.mp4");
        let top = atoms(fast, 0, fast.len()).unwrap();
        assert_eq!(kinds(fast), ["ftyp", "moov", "free", "mdat"]);
        let moov = top[1];
        let mut header = fast[moov.start..moov.start + moov.len].to_vec();
        let after = (moov.start + moov.len) as u64..fast.len() as u64;
        shift_offsets(&mut header, after, -(moov.len as i64)).unwrap();
        let slow = [&fast[..moov.start], &fast[moov.start + moov.len..], &header].concat();
        assert_eq!(kinds(&slow), ["ftyp", "free", "mdat", "moov"]);
        let moved = faststart(&slow).expect("moved");
        assert_eq!(kinds(&moved), ["ftyp", "free", "moov", "mdat"]);
        let original = offsets(fast);
        assert!(original.len() >= 2, "picture and sound");
        for (old, new) in original.iter().zip(offsets(&moved)) {
            let (old, new) = (*old as usize, new as usize);
            assert_eq!(fast[old..old + 8], moved[new..new + 8]);
        }
    }

    #[test]
    fn files_that_cannot_be_moved_safely_are_left_alone() {
        assert_eq!(faststart(b"not a video"), None);
        assert_eq!(faststart(&[]), None);
        let ftyp = atom(b"ftyp", b"isom\0\0\0\0");
        let mdat = atom(b"mdat", &[1, 2, 3, 4]);
        // A track without chunk offsets.
        let broken = [ftyp.clone(), mdat.clone(), moov(vec![track(Vec::new())])].concat();
        assert_eq!(faststart(&broken), None);
        // Fragmented files keep their layout.
        let fragmented = [
            ftyp.clone(),
            mdat.clone(),
            moov(vec![track(stco(&[16]))]),
            atom(b"moof", &[]),
        ]
        .concat();
        assert_eq!(faststart(&fragmented), None);
        // A compressed header.
        let compressed = [ftyp, mdat, atom(b"moov", &atom(b"cmov", &[0; 8]))].concat();
        assert_eq!(faststart(&compressed), None);
        // Truncated: the header claims more than there is.
        let mut cut = slow_file();
        cut.truncate(cut.len() - 10);
        assert_eq!(faststart(&cut), None);
    }

    #[test]
    fn boxes_nested_without_end_are_left_alone() {
        const DEPTH: usize = 100_000;
        let mut header = Vec::new();
        for level in 0..DEPTH {
            header.extend_from_slice(&(((DEPTH - level) * 8) as u32).to_be_bytes());
            header.extend_from_slice(if level == 0 { b"moov" } else { b"trak" });
        }
        let file = [atom(b"ftyp", b"isom"), atom(b"mdat", b"x"), header].concat();
        assert_eq!(faststart(&file), None);
    }
}
