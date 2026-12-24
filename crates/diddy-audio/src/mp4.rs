//! A small check of the MP4 boxes before symphonia reads them. Symphonia 0.6 bounds the
//! allocations it makes, but a fragment run that lists no per-sample fields still walks
//! every sample it claims; run counts there only need to fit in the file, so a count
//! that cannot fit is refused. A run that claims samples of a default size of zero is
//! empty and is refused too.

use std::io::{Read, Seek, SeekFrom};

use anyhow::{Context, Result, bail};

use crate::track::MAX_TRACK_SAMPLES;

/// An MP4 is checked from its first box. Symphonia also finds `ftyp` behind other bytes and
/// metadata; following it there would mean repeating its search, so such a file is refused.
const NOT_AT_START: &str = "mp4 does not start with ftyp";

/// Bits in a `trun` that make the size or duration of each sample listed.
const PER_SAMPLE: u32 = 0x100 | 0x200 | 0x400 | 0x800;

fn u32_at(raw: &[u8]) -> u32 {
    u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]])
}

fn u64_at(raw: &[u8]) -> u64 {
    u64::from_be_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ])
}

/// Checks the boxes of an MP4 held in memory for fragmented tracks whose runs cannot fit.
///
/// Only for what Symphonia opened with its MP4 reader.
pub(crate) fn check(bytes: &[u8]) -> Result<()> {
    check_source(
        &mut std::io::Cursor::new(bytes),
        false,
        None,
        MAX_TRACK_SAMPLES as u64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be32(value: u32) -> [u8; 4] {
        value.to_be_bytes()
    }

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&be32(body.len() as u32 + 8));
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn full(kind: &[u8; 4], flags: u32, body: &[u8]) -> Vec<u8> {
        let mut out = be32(flags).to_vec();
        out.extend_from_slice(body);
        boxed(kind, &out)
    }

    fn fragmented(sample_size: u32) -> Vec<u8> {
        let mut file = boxed(b"ftyp", b"M4A \0\0\x02\0");
        let trex = [be32(1), be32(1), be32(1), be32(sample_size), be32(0)].concat();
        let mvex = boxed(b"mvex", &full(b"trex", 0, &trex));
        file.extend_from_slice(&boxed(b"moov", &mvex));
        let mut traf_body = full(b"tfhd", 0x02_0000, &be32(1));
        traf_body.extend(full(b"trun", 0, &be32(4_000_000_000)));
        let traf = boxed(b"traf", &traf_body);
        file.extend_from_slice(&boxed(b"moof", &traf));
        file.extend_from_slice(&boxed(b"mdat", &[1; 32]));
        file
    }

    #[test]
    fn a_run_that_cannot_fit_the_file_is_refused() {
        assert!(check(&fragmented(2)).is_err());
    }

    #[test]
    fn a_run_of_empty_samples_is_refused() {
        assert!(check(&fragmented(0)).is_err());
    }

    #[test]
    fn a_fragmented_stream_waits_for_the_whole_file() {
        let file = fragmented(2);
        let mut stream = std::io::Cursor::new(file.clone());
        assert!(
            check_source(
                &mut stream,
                true,
                Some(file.len() as u64),
                MAX_TRACK_SAMPLES as u64
            )
            .is_err()
        );
        let mut whole = std::io::Cursor::new(file.clone());
        assert!(
            check_source(
                &mut whole,
                false,
                Some(file.len() as u64),
                MAX_TRACK_SAMPLES as u64
            )
            .is_err()
        );
    }

    #[test]
    fn a_small_file_of_one_run_is_read_without_touching_the_sound() {
        let mut file = fragmented(2);
        let trun = file.windows(4).position(|w| w == b"trun").unwrap();
        file[trun + 8..trun + 12].copy_from_slice(&be32(2));
        let mut whole = std::io::Cursor::new(file);
        assert!(check_source(&mut whole, false, None, MAX_TRACK_SAMPLES as u64).is_ok());
        let ordinary = [boxed(b"ftyp", b"M4A \0\0\x02\0"), boxed(b"mdat", &[1; 32])].concat();
        let len = ordinary.len() as u64;
        let mut stream = std::io::Cursor::new(ordinary);
        assert!(check_source(&mut stream, true, Some(len), MAX_TRACK_SAMPLES as u64).is_ok());
    }

    #[test]
    fn a_run_that_fits_the_file_is_allowed() {
        // Two samples of two bytes in a file that is much longer than that.
        let mut file = fragmented(2);
        let trun = file
            .windows(4)
            .position(|w| w == b"trun")
            .expect("built trun");
        file[trun + 8..trun + 12].copy_from_slice(&be32(2));
        assert!(check(&file).is_ok());
    }
}

/// A top-level or nested box header read from a stream, by position.
#[derive(Clone, Copy)]
struct StreamHeader {
    kind: [u8; 4],
    body: u64,
    /// First byte after the box. None when the box runs to the end.
    end: Option<u64>,
}

fn read_some<R: Read + ?Sized>(reader: &mut R, buf: &mut [u8]) -> Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        let n = reader.read(&mut buf[got..])?;
        if n == 0 {
            break;
        }
        got += n;
    }
    Ok(got)
}

/// The header at the reader's current position, None at its end. As for symphonia, fewer
/// than 8 bytes left in the box or file are its end. A top-level box other than `moov` and
/// `moof` that claims more than the file holds, as a cut off `mdat` does, ends with the file.
fn read_header<R: Read + Seek + ?Sized>(
    reader: &mut R,
    parent_end: Option<u64>,
    file_len: Option<u64>,
) -> Result<Option<StreamHeader>> {
    let pos = reader.stream_position()?;
    if let Some(limit) = parent_end.or(file_len)
        && limit.saturating_sub(pos) < 8
    {
        return Ok(None);
    }
    let mut head = [0u8; 8];
    if read_some(reader, &mut head)? < 8 {
        return Ok(None);
    }
    let kind = [head[4], head[5], head[6], head[7]];
    let size32 = u32_at(&head);
    let (header_len, size) = if size32 == 1 {
        let mut extra = [0u8; 8];
        if read_some(reader, &mut extra)? < 8 {
            bail!("mp4 box header too short");
        }
        (16, u64_at(&extra))
    } else if size32 == 0 {
        let end = parent_end.or(file_len);
        let size = match end {
            Some(end) => {
                if end < pos + 8 {
                    bail!("mp4 box ends before its header");
                }
                end - pos
            }
            None => u64::MAX,
        };
        (8, size)
    } else {
        (8, u64::from(size32))
    };
    if size < header_len {
        bail!("mp4 box too small");
    }
    let body = pos + header_len;
    let end = if size == u64::MAX {
        if parent_end.or(file_len).is_some() {
            bail!("mp4 box ends past the end");
        }
        None
    } else {
        let box_end = pos
            .checked_add(size)
            .ok_or_else(|| anyhow::anyhow!("mp4 box too big"))?;
        match parent_end.or(file_len) {
            Some(limit) if box_end > limit => {
                if parent_end.is_some() || matches!(&kind, b"moov" | b"moof") {
                    bail!("mp4 box ends outside the file");
                }
                Some(limit)
            }
            _ => Some(box_end),
        }
    };
    Ok(Some(StreamHeader { kind, body, end }))
}

fn seek_to<R: Seek + ?Sized>(reader: &mut R, to: u64) -> Result<()> {
    reader.seek(SeekFrom::Start(to))?;
    Ok(())
}

fn read_exact_at<R: Read + Seek + ?Sized>(reader: &mut R, at: u64, buf: &mut [u8]) -> Result<()> {
    seek_to(reader, at)?;
    reader
        .read_exact(buf)
        .with_context(|| format!("mp4 box at {at} is too short"))?;
    Ok(())
}

/// The default sample sizes in a `moov`'s `mvex`, and whether it has one.
fn scan_moov<R: Read + Seek + ?Sized>(
    reader: &mut R,
    moov: StreamHeader,
    file_len: Option<u64>,
    trexs: &mut Vec<(u32, u32)>,
) -> Result<bool> {
    let Some(moov_end) = moov.end else {
        return Ok(false);
    };
    let mut pos = moov.body;
    let mut fragmented = false;
    while pos < moov_end {
        seek_to(reader, pos)?;
        let Some(header) = read_header(reader, Some(moov_end), file_len)? else {
            break;
        };
        if header.kind == *b"mvex"
            && let Some(mvex_end) = header.end
        {
            fragmented = true;
            let mut inner = header.body;
            while inner < mvex_end {
                seek_to(reader, inner)?;
                let Some(trex) = read_header(reader, Some(mvex_end), file_len)? else {
                    break;
                };
                if trex.kind == *b"trex" {
                    let Some(trex_end) = trex.end else { break };
                    if trex_end - trex.body < 20 {
                        bail!("mp4 trex too short");
                    }
                    let mut fields = [0u8; 20];
                    read_exact_at(reader, trex.body, &mut fields)?;
                    trexs.push((u32_at(&fields[4..]), u32_at(&fields[16..])));
                }
                let Some(end) = trex.end else { break };
                inner = end;
            }
        }
        let Some(end) = header.end else { break };
        pos = end;
    }
    Ok(fragmented)
}

/// Checks a `moof`'s runs against its `tfhd` and the `mvex`'s `trex`, adding their claims to
/// the totals.
fn scan_moof<R: Read + Seek + ?Sized>(
    reader: &mut R,
    moof: StreamHeader,
    file_len: Option<u64>,
    max_samples: u64,
    trexs: &[(u32, u32)],
    total_bytes: &mut u64,
    total_samples: &mut u64,
) -> Result<()> {
    let Some(moof_end) = moof.end else {
        return Ok(());
    };
    let mut pos = moof.body;
    while pos < moof_end {
        seek_to(reader, pos)?;
        let Some(header) = read_header(reader, Some(moof_end), file_len)? else {
            break;
        };
        if header.kind == *b"traf"
            && let Some(traf_end) = header.end
        {
            let mut at = header.body;
            let mut track_id = 0;
            let mut default_size = None;
            let mut runs = Vec::new();
            while at < traf_end {
                seek_to(reader, at)?;
                let Some(box_) = read_header(reader, Some(traf_end), file_len)? else {
                    break;
                };
                match &box_.kind {
                    b"tfhd" => {
                        let Some(box_end) = box_.end else { break };
                        if box_end - box_.body < 8 {
                            bail!("mp4 tfhd too short");
                        }
                        let mut fixed = [0u8; 8];
                        read_exact_at(reader, box_.body, &mut fixed)?;
                        let flags = u32_at(&fixed);
                        track_id = u32_at(&fixed[4..]);
                        let mut field_at = box_.body + 8;
                        if flags & 0x1 != 0 {
                            field_at += 8;
                        }
                        if flags & 0x2 != 0 {
                            field_at += 4;
                        }
                        if flags & 0x8 != 0 {
                            field_at += 4;
                        }
                        if flags & 0x10 != 0 {
                            if field_at + 4 > box_end {
                                bail!("mp4 tfhd too short");
                            }
                            let mut size = [0u8; 4];
                            read_exact_at(reader, field_at, &mut size)?;
                            default_size = Some(u32::from_be_bytes(size));
                        }
                    }
                    b"trun" => {
                        let Some(box_end) = box_.end else { break };
                        if box_end - box_.body < 8 {
                            bail!("mp4 trun too short");
                        }
                        let mut fixed = [0u8; 8];
                        read_exact_at(reader, box_.body, &mut fixed)?;
                        let flags = u32_at(&fixed);
                        let count = u32_at(&fixed[4..]);
                        runs.push((flags & PER_SAMPLE != 0, count));
                    }
                    _ => {}
                }
                let Some(end) = box_.end else { break };
                at = end;
            }
            for (listed, count) in runs {
                if listed || count == 0 {
                    continue;
                }
                let default = default_size
                    .or_else(|| {
                        trexs
                            .iter()
                            .find(|(id, _)| *id == track_id)
                            .map(|(_, size)| *size)
                    })
                    .unwrap_or(0);
                if default == 0 {
                    bail!("mp4 empty samples");
                }
                let claimed = u64::from(count) * u64::from(default);
                *total_bytes = total_bytes
                    .checked_add(claimed)
                    .filter(|total| file_len.is_none_or(|len| *total <= len))
                    .ok_or_else(|| {
                        anyhow::anyhow!("mp4 run claims more samples than the file holds")
                    })?;
                *total_samples = total_samples
                    .checked_add(u64::from(count))
                    .filter(|total| *total <= max_samples)
                    .ok_or_else(|| anyhow::anyhow!("mp4 claims too many samples"))?;
            }
        }
        let Some(end) = header.end else { break };
        pos = end;
    }
    Ok(())
}

/// Checks the boxes of an MP4 that a reader brings, after symphonia has chosen its MP4
/// reader and before its track reads packets.
///
/// `len` is how much of the file holds what is played, and bounds only the streamed pass.
/// Symphonia reads a seekable file to its real end, so that pass is checked that far.
///
/// While streamed, stopped before the media data, a fragmented MP4 is refused: the
/// caller then opens the whole file instead, where every run is checked. A complete
/// file is scanned box by box, seeking over the media data.
pub(crate) fn check_source<R: Read + Seek + ?Sized>(
    reader: &mut R,
    streamed: bool,
    file_len: Option<u64>,
    max_samples: u64,
) -> Result<()> {
    let original = reader.stream_position()?;
    let file_len = if streamed {
        file_len
    } else {
        Some(reader.seek(SeekFrom::End(0))?)
    };
    let result = check_at(reader, streamed, file_len, max_samples);
    seek_to(reader, original)?;
    result
}

fn check_at<R: Read + Seek + ?Sized>(
    reader: &mut R,
    streamed: bool,
    file_len: Option<u64>,
    max_samples: u64,
) -> Result<()> {
    seek_to(reader, 0)?;
    let mut head = [0u8; 8];
    if read_some(reader, &mut head)? < 8 || head[4..8] != *b"ftyp" {
        bail!(NOT_AT_START);
    }
    let mut pos = 0;
    let mut trexs = Vec::new();
    let mut total_bytes = 0u64;
    let mut total_samples = 0u64;
    loop {
        seek_to(reader, pos)?;
        let Some(header) = read_header(reader, None, file_len)? else {
            break;
        };
        let Some(end) = header.end else {
            break;
        };
        match header.kind {
            [b'm', b'd', b'a', b't'] => {
                if streamed {
                    return Ok(());
                }
                pos = end;
            }
            [b'm', b'o', b'o', b'f'] => {
                if streamed {
                    return Ok(());
                }
                scan_moof(
                    reader,
                    header,
                    file_len,
                    max_samples,
                    &trexs,
                    &mut total_bytes,
                    &mut total_samples,
                )?;
                pos = end;
            }
            [b'm', b'o', b'o', b'v'] => {
                let fragmented = scan_moov(reader, header, file_len, &mut trexs)?;
                if fragmented && streamed {
                    bail!("fragmented mp4 is read as a whole");
                }
                pos = end;
            }
            _ => pos = end,
        }
    }
    Ok(())
}
