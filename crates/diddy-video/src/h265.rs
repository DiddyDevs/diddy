//! Decoding an H.265 track with `rusty_h265`, which uses one core. A thread reads the samples
//! and hands each stretch from one key frame to the next to a thread of its own, so that two
//! are decoded at the same time; their pictures are taken in order.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;

use anyhow::{Context as _, Result, anyhow, bail};
use rusty_h265::{Decoder, Frame};

use crate::hevc::{HevcEntry, Step, Stretches, slice_kind, units};

/// How much is decoded ahead for each stretch, in bytes of pictures.
const AHEAD_BYTES: usize = 64 << 20;
/// With room for fewer pictures than this, a second stretch does not get far enough ahead to
/// be worth the memory its decoder holds.
const WORTH_IT: usize = 12;

/// How many stretches of a video of `width` × `height` are decoded at the same time on `cores`
/// cores, and how many pictures each holds ready.
pub(crate) fn plan(width: u16, height: u16, cores: usize) -> (usize, usize) {
    let bytes = (usize::from(width) * usize::from(height) * 3 / 2).max(1);
    let room = AHEAD_BYTES / bytes;
    if cores > 1 && room >= WORTH_IT {
        (2, room.min(64))
    } else {
        (1, 2)
    }
}

/// Whether the parameter sets of a track can be read.
pub(crate) fn check(entry: &HevcEntry) -> Result<(), rusty_h265::Error> {
    let mut decoder = Decoder::new();
    entry
        .sets
        .iter()
        .try_for_each(|set| decoder.push_nal(set, None))
}

/// A decoded picture, 4:2:0 with 8 bits.
pub(crate) struct Picture {
    /// The presentation time of its sample.
    pub pts: i64,
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

/// What a stretch's decoder is given.
enum Input {
    /// A sample and its presentation time.
    Sample(Vec<u8>, i64),
    /// Pictures from this time on belong to the next stretch.
    Until(i64),
}

enum Output {
    Picture(Picture),
    /// The stretch is done. A decoder that stops without saying so has failed.
    End,
}

struct Stretch {
    /// The sample it starts with.
    start: usize,
    pictures: Receiver<Output>,
}

/// What a reading starts with.
pub(crate) struct Start {
    /// The first sample, a key frame.
    pub sample: usize,
    /// Pictures shown before this are decoded (they are references) but not handed over.
    pub time: i64,
}

/// The pictures of a track from a key frame on. Dropping it stops the threads.
pub(crate) struct Reading {
    stretches: Receiver<Result<Stretch>>,
    current: Option<Stretch>,
    /// Where the last stretch that was taken starts.
    at: usize,
}

impl Reading {
    /// Starts to decode `from` a key frame on. `read` gives the sample of an index and its
    /// presentation time, `None` past the end or for a sample that is not there.
    pub(crate) fn start(
        entry: Arc<HevcEntry>,
        from: Start,
        count: usize,
        (lanes, ahead): (usize, usize),
        mut read: impl FnMut(usize) -> Result<Option<(Vec<u8>, i64)>> + Send + 'static,
    ) -> Result<Self> {
        // The one that is being taken is not in the channel.
        let (published, stretches) = mpsc::sync_channel(lanes.saturating_sub(1));
        let at = from.sample;
        thread::Builder::new()
            .name("diddy-h265-read".into())
            .spawn(move || {
                // The MP4 reader parses whatever a sender put in the file.
                let result = catch_unwind(AssertUnwindSafe(|| {
                    split(&entry, from, count, ahead, &mut read, &published)
                }))
                .unwrap_or_else(|_| Err(anyhow!("this video file is damaged")));
                if let Err(error) = result {
                    let _ = published.send(Err(error));
                }
            })
            .context("could not start the video decoder")?;
        Ok(Self {
            stretches,
            current: None,
            at,
        })
    }

    /// The sample that the stretch of the last picture starts with.
    pub(crate) fn at(&self) -> usize {
        self.at
    }

    /// The next picture in display order, `None` at the end of the video.
    pub(crate) fn next(&mut self) -> Result<Option<Picture>> {
        loop {
            let Some(stretch) = &self.current else {
                let Ok(stretch) = self.stretches.recv() else {
                    return Ok(None);
                };
                let stretch = stretch?;
                self.at = stretch.start;
                self.current = Some(stretch);
                continue;
            };
            match stretch.pictures.recv() {
                Ok(Output::Picture(picture)) => return Ok(Some(picture)),
                Ok(Output::End) => self.current = None,
                Err(_) => bail!("this video file is damaged"),
            }
        }
    }
}

/// Reads the samples and gives each to the decoder of its stretch. Returns once all are read or
/// nobody takes pictures any more.
fn split(
    entry: &Arc<HevcEntry>,
    from: Start,
    count: usize,
    ahead: usize,
    read: &mut impl FnMut(usize) -> Result<Option<(Vec<u8>, i64)>>,
    published: &SyncSender<Result<Stretch>>,
) -> Result<()> {
    let (mut input, first) = open(entry, from.sample, from.time, ahead)?;
    if published.send(Ok(first)).is_err() {
        return Ok(());
    }
    let mut stretches = Stretches::default();
    // The key frame the next stretch starts with.
    let mut held = None;
    for index in from.sample..count {
        let Some((sample, pts)) = read(index)? else {
            continue;
        };
        let Some(kind) = slice_kind(&sample, entry.length_size) else {
            tracing::debug!(index, "skipping a video sample without a picture");
            continue;
        };
        // A decoder that has stopped says so where its pictures are taken.
        match stretches.step(kind) {
            Step::Same => {
                let _ = input.send(Input::Sample(sample, pts));
            }
            Step::Key => {
                let _ = input.send(Input::Until(pts));
                let _ = input.send(Input::Sample(sample.clone(), pts));
                held = Some((index, sample, pts));
            }
            Step::Next => {
                let (start, key, key_pts) = held.take().context("no key frame is held")?;
                let (next, stretch) = open(entry, start, key_pts.max(from.time), ahead)?;
                // Closes the last one, which has all it needs: publishing waits until a
                // decoder is free, and the one in front must not wait for that.
                input = next;
                if published.send(Ok(stretch)).is_err() {
                    return Ok(());
                }
                let _ = input.send(Input::Sample(key, key_pts));
                let _ = input.send(Input::Sample(sample, pts));
            }
        }
    }
    Ok(())
}

/// Starts the decoder of a stretch, which hands over the pictures shown from `from` on.
fn open(
    entry: &Arc<HevcEntry>,
    start: usize,
    from: i64,
    ahead: usize,
) -> Result<(Sender<Input>, Stretch)> {
    let (input, samples) = mpsc::channel();
    let (output, pictures) = mpsc::sync_channel(ahead);
    let entry = entry.clone();
    thread::Builder::new()
        .name("diddy-h265".into())
        .spawn(move || decode(&entry, from, samples, &output))
        .context("could not start the video decoder")?;
    Ok((input, Stretch { start, pictures }))
}

fn decode(entry: &HevcEntry, from: i64, samples: Receiver<Input>, output: &SyncSender<Output>) {
    let mut decoder = Decoder::new();
    for set in &entry.sets {
        if let Err(error) = decoder.push_nal(set, None) {
            tracing::debug!(%error, "a parameter set that cannot be read");
        }
    }
    let mut until = i64::MAX;
    // Whether somebody still takes the pictures.
    let give = |decoder: &mut Decoder, until: i64| {
        while let Ok(frame) = decoder.next_frame() {
            let Some(pts) = frame.pts.filter(|pts| (from..until).contains(pts)) else {
                continue;
            };
            if output.send(Output::Picture(picture(&frame, pts))).is_err() {
                return false;
            }
        }
        true
    };
    for input in samples {
        match input {
            Input::Until(pts) => until = pts,
            Input::Sample(sample, pts) => {
                for unit in units(&sample, entry.length_size) {
                    // What is missing of a damaged picture is grey.
                    if let Err(error) = decoder.push_nal(unit, Some(pts)) {
                        tracing::debug!(%error, "damaged video data");
                    }
                }
                if !give(&mut decoder, until) {
                    return;
                }
            }
        }
    }
    decoder.flush();
    if give(&mut decoder, until) {
        let _ = output.send(Output::End);
    }
}

/// The shown part of a decoded frame, with 8 bits.
fn picture(frame: &Frame, pts: i64) -> Picture {
    let decoded = &frame.picture;
    let (left, top, ..) = decoded.crop;
    let (width, height) = (frame.width, frame.height);
    let plane = |index: usize, depth: u8, x: usize, y: usize, width: usize, height: usize| {
        let plane = &decoded.planes[index];
        let shift = depth.saturating_sub(8);
        let mut bytes = Vec::with_capacity(width * height);
        for row in y..y + height {
            let row = &plane.data[row * plane.stride + x..][..width];
            bytes.extend(row.iter().map(|sample| (sample >> shift) as u8));
        }
        bytes
    };
    let chroma = |index| {
        let depth = decoded.bit_depth_chroma;
        let size = (width.div_ceil(2), height.div_ceil(2));
        plane(index, depth, left / 2, top / 2, size.0, size.1)
    };
    Picture {
        pts,
        width,
        height,
        y: plane(0, decoded.bit_depth_luma, left, top, width, height),
        u: chroma(1),
        v: chroma(2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_stretches_are_decoded_where_cores_and_memory_allow() {
        assert_eq!(plan(1920, 1080, 8), (2, 21));
        assert_eq!(plan(1280, 720, 2), (2, 48));
        assert_eq!(plan(320, 240, 4), (2, 64));
        assert_eq!(plan(1920, 1080, 1), (1, 2));
        // Pictures of 12 MB.
        assert_eq!(plan(3840, 2160, 16), (1, 2));
        assert_eq!(plan(0, 0, 4), (2, 64));
    }

    #[test]
    fn a_sample_that_cannot_be_read_ends_the_video_with_its_error() {
        let entry = Arc::new(HevcEntry {
            width: 128,
            height: 64,
            length_size: 4,
            sets: Vec::new(),
        });
        let from = Start { sample: 0, time: 0 };
        let mut reading = Reading::start(entry, from, 3, (2, 4), |_| {
            Err(anyhow!("the download stopped"))
        })
        .unwrap();
        let error = reading.next().err().expect("an error");
        assert_eq!(error.to_string(), "the download stopped");
        assert!(reading.next().unwrap().is_none());
    }
}
