//! The whole screen of a phone, for sharing it in a call. iOS lets an app record only itself, so
//! a small extension records (ios/DiddyBroadcast) and hands its pictures and the sound of the
//! other apps to Diddy over a connection on 127.0.0.1.
//!
//! An app group would be the usual way between the two, but whoever installs the app would have
//! to set one up when signing it; a local connection works with any signature. Every app on the
//! phone can reach it, though, so Diddy listens only while the user starts a share, takes the
//! first one that speaks the format and nobody after it.

use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use image::{ImageFormat, ImageReader, Limits};
use tracing::{debug, info, warn};

use crate::encoder_demand::{EncoderDemand, Send, Watchers};
use crate::screen::{FrameSender, to_i420};
use crate::view::FrameSlot;

mod sound;
mod wire;

use sound::Sound;
use wire::{Config, Kind, Parser, encode};

/// Where the extension finds Diddy.
#[cfg(any(target_os = "ios", feature = "test-control"))]
const PORT: u16 = 47_812;
/// How long the user has to say yes to the system's question.
const STARTS_WITHIN: Duration = Duration::from_secs(60);
/// Who connects has to say hello at once.
const HELLO_WITHIN: Duration = Duration::from_secs(2);
/// How long a read waits, so that stopping does not take longer.
const PATIENCE: Duration = Duration::from_millis(50);
/// Between two looks for a new picture, of which about 15 come in a second.
const LOOK_AGAIN: Duration = Duration::from_millis(10);
/// A still screen brings no pictures. Somebody who starts to watch gets the last one again.
const REPEAT_AFTER: Duration = Duration::from_secs(1);
/// No phone's screen is larger.
const MAX_SIDE: u32 = 4096;

#[cfg(any(target_os = "ios", feature = "test-control"))]
pub(crate) fn listen() -> Result<TcpListener> {
    listen_on(PORT)
}

fn listen_on(port: u16) -> Result<TcpListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .context("could not wait for the screen recording")?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// What the recording needs from the share, and where it goes.
pub(crate) struct Share<'a> {
    pub sender: &'a FrameSender,
    pub preview: &'a FrameSlot,
    pub watchers: &'a Watchers,
    pub sound: async_channel::Sender<Vec<i16>>,
    pub stop: &'a AtomicBool,
}

/// Runs until the share is stopped here (`true`) or on the phone's side.
pub(crate) fn run(listener: TcpListener, share: &Share<'_>) -> bool {
    let Some((stream, parser)) = wait_for_extension(&listener, share.stop) else {
        return share.stop.load(Ordering::Relaxed);
    };
    // Nobody else gets in.
    drop(listener);
    info!("the screen recording started");
    let inbox = Inbox::default();
    std::thread::scope(|scope| {
        // Reading does not wait for the pictures: a slow one would hold up the sound, the ones
        // after it and the end.
        scope.spawn(|| {
            read_all(stream, parser, share, &inbox);
            inbox.over.store(true, Ordering::Release);
        });
        let mut demand = EncoderDemand::default();
        let mut picture = Picture::default();
        while !share.stop.load(Ordering::Relaxed) && !inbox.over.load(Ordering::Acquire) {
            if let Some(jpeg) = inbox.take() {
                picture.take(jpeg);
            }
            match demand.next(share.watchers.any()) {
                Send::Picture => picture.send(share, true),
                Send::Miniature => share.sender.send_miniature(),
                Send::Nothing => picture.send(share, false),
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        if demand.stop() == Send::Miniature {
            share.sender.send_miniature();
            std::thread::sleep(crate::encoder_demand::PAUSE);
        }
    });
    share.stop.load(Ordering::Relaxed)
}

/// What the reading thread leaves for the other one.
#[derive(Default)]
struct Inbox {
    /// Only the newest picture counts.
    jpeg: Mutex<Option<Vec<u8>>>,
    over: AtomicBool,
}

impl Inbox {
    fn put(&self, jpeg: Vec<u8>) {
        *self.jpeg.lock().unwrap_or_else(PoisonError::into_inner) = Some(jpeg);
    }

    fn take(&self) -> Option<Vec<u8>> {
        self.jpeg
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// Reads until the recording is over or the share is stopped here.
fn read_all(mut stream: TcpStream, mut parser: Parser, share: &Share<'_>, inbox: &Inbox) {
    let mut sound = Sound::new(share.sound.clone());
    let mut buffer = vec![0; 256 * 1024];
    while !share.stop.load(Ordering::Relaxed) {
        let read = match stream.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => read,
            Err(err) if is_patience(err.kind()) => continue,
            Err(err) => {
                debug!("the screen recording broke off: {err}");
                return;
            }
        };
        let Ok(messages) = parser.push(&buffer[..read]) else {
            warn!("the screen recording does not keep to the format");
            return;
        };
        for (kind, payload) in messages {
            match kind {
                Kind::Frame => inbox.put(payload),
                Kind::Audio => sound.take(&payload),
                Kind::Bye => return,
                Kind::Hello | Kind::Config => {}
            }
        }
    }
}

fn is_patience(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn wait_for_extension(listener: &TcpListener, stop: &AtomicBool) -> Option<(TcpStream, Parser)> {
    let deadline = Instant::now() + STARTS_WITHIN;
    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        match listener.accept() {
            Ok((stream, _)) => match greet(stream) {
                Ok(greeted) => return Some(greeted),
                Err(err) => debug!("somebody else connected: {err:#}"),
            },
            Err(err) if is_patience(err.kind()) => std::thread::sleep(PATIENCE),
            Err(err) => {
                warn!("waiting for the screen recording failed: {err}");
                return None;
            }
        }
    }
    None
}

/// Waits for the extension's hello and tells it how to record.
fn greet(mut stream: TcpStream) -> Result<(TcpStream, Parser)> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(HELLO_WITHIN))?;
    stream.set_write_timeout(Some(HELLO_WITHIN))?;
    let mut parser = Parser::default();
    let mut hello = [0; wire::HEADER];
    stream.read_exact(&mut hello)?;
    anyhow::ensure!(wire::is_hello(&hello), "no hello");
    parser.push(&hello).ok().context("no hello")?;
    stream.write_all(&encode(Kind::Config, &Config::of_a_share().encoded()))?;
    stream.set_read_timeout(Some(PATIENCE))?;
    Ok((stream, parser))
}

/// The last picture of the screen, as it came.
#[derive(Default)]
struct Picture {
    jpeg: Vec<u8>,
    is_new: bool,
    sent: Option<Instant>,
}

impl Picture {
    fn take(&mut self, jpeg: Vec<u8>) {
        self.jpeg = jpeg;
        self.is_new = true;
    }

    /// Gives it to the call if somebody `watches`, and to the preview if that asks.
    fn send(&mut self, share: &Share<'_>, watched: bool) {
        let repeats = self.sent.is_none_or(|sent| sent.elapsed() >= REPEAT_AFTER);
        let asked = share.preview.requested();
        if self.jpeg.is_empty() || !(self.is_new || repeats) || !(watched || asked) {
            return;
        }
        self.is_new = false;
        self.sent = Some(Instant::now());
        let Some((bgra, width, height)) = decode(&self.jpeg) else {
            // Not tried again and again.
            self.jpeg.clear();
            return;
        };
        if watched && let Some(video) = to_i420(&bgra, width, height, width * 4) {
            share.sender.send(video);
        }
        if asked
            && let Some(image) = crate::video::bgra_subsample(&bgra, width, height, width * 4, 640)
        {
            share.preview.publish(image);
        }
    }
}

fn decode(jpeg: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut reader = ImageReader::with_format(std::io::Cursor::new(jpeg), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let image = reader
        .decode()
        .inspect_err(|err| debug!("a picture of the screen was broken: {err}"))
        .ok()?
        .into_rgba8();
    let (width, height) = image.dimensions();
    let mut pixels = image.into_raw();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some((pixels, width, height))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use diddy_rtc::media::{AudioFrame, SendLayer, VideoFrame};
    use futures_util::future::{BoxFuture, ready};

    use super::*;
    use crate::rtc::livekit::{LocalTrack, TrackError};

    #[derive(Default)]
    struct Track(Mutex<Vec<(u32, u32)>>);

    impl LocalTrack for Track {
        fn capture_audio(&self, _: AudioFrame) -> BoxFuture<'_, Result<(), TrackError>> {
            Box::pin(ready(Err(TrackError::Gone)))
        }

        fn capture_video(&self, frame: VideoFrame) -> Result<(), TrackError> {
            let size = (frame.buffer.width, frame.buffer.height);
            self.0.lock().unwrap().push(size);
            Ok(())
        }

        fn set_muted(&self, _: bool) {}

        fn send_layers(&self) -> BoxFuture<'_, Option<Vec<SendLayer>>> {
            Box::pin(ready(None))
        }
    }

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(width, height, image::Rgb([200, 40, 10]))
            .write_to(&mut out, ImageFormat::Jpeg)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_picture_keeps_its_colours() {
        let (pixels, width, height) = decode(&jpeg(16, 8)).unwrap();
        assert_eq!((width, height, pixels.len()), (16, 8, 16 * 8 * 4));
        // Blue first, as the call takes it.
        assert!(pixels[0] < 40 && pixels[2] > 170, "{:?}", &pixels[..4]);
        assert!(decode(b"no picture").is_none());
    }

    /// What the extension's own code writes, see scripts/check-broadcast-wire.sh.
    #[test]
    fn the_extension_is_understood() {
        let stream = include_bytes!("broadcast/fixtures/extension.bin");
        assert!(wire::is_hello(&stream[..wire::HEADER]));
        let messages = Parser::default().push(stream).unwrap();
        let kinds: Vec<_> = messages.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, [Kind::Hello, Kind::Frame, Kind::Audio, Kind::Bye]);
        let (sender, blocks) = async_channel::bounded(4);
        Sound::new(sender).take(&messages[2].1);
        // 10 ms, left and right apart.
        let block = blocks.try_recv().unwrap();
        assert!(block[100] > 8000 && block[101] < -8000);
    }

    /// Plays the extension against the real receiver.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_recording_reaches_the_call_until_it_says_bye() {
        let listener = listen_on(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        let track = Arc::new(Track::default());
        let sender = FrameSender::new(track.clone(), crate::share_quality::share_interval(false));
        let watchers = Watchers::follow(track.clone());
        let (sound, blocks) = async_channel::bounded(64);
        let taken = track.clone();
        let receiver = std::thread::spawn(move || {
            run(
                listener,
                &Share {
                    sender: &sender,
                    preview: &FrameSlot::new(),
                    watchers: &watchers,
                    sound,
                    stop: &AtomicBool::new(false),
                },
            )
        });
        let phone = std::thread::spawn(move || {
            // Another app that only looks at who listens is sent away.
            let mut stranger = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stranger.write_all(b"GET / HTTP/1.1\r\n").unwrap();
            assert_eq!(stranger.read(&mut [0; 16]).unwrap_or(0), 0);

            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .write_all(&encode(Kind::Hello, b"{\"v\":2}"))
                .unwrap();
            let mut answer = vec![0; 1024];
            let read = stream.read(&mut answer).unwrap();
            let messages = Parser::default().push(&answer[..read]).unwrap();
            assert_eq!(messages[0].0, Kind::Config);
            stream
                .write_all(&encode(Kind::Frame, &jpeg(590, 1278)))
                .unwrap();
            stream
                .write_all(&encode(Kind::Audio, &sound::tests::tone(4410)))
                .unwrap();
            // Says bye once the picture is with the call.
            let deadline = Instant::now() + Duration::from_secs(60);
            while taken.0.lock().unwrap().is_empty() {
                assert!(Instant::now() < deadline, "no picture reached the call");
                std::thread::sleep(Duration::from_millis(1));
            }
            stream.write_all(&encode(Kind::Bye, b"")).unwrap();
        });
        let stopped_here = tokio::task::spawn_blocking(|| receiver.join().unwrap())
            .await
            .unwrap();
        phone.join().unwrap();
        assert!(!stopped_here);
        let sent = track.0.lock().unwrap().clone();
        assert_eq!(sent[0], (590, 1278));
        // The last one is small, so that the encoder lets go of its buffers.
        assert!(sent.last().unwrap().0 < 590, "{sent:?}");
        assert!(blocks.len() >= 8, "{} blocks of sound", blocks.len());
    }

    /// Pictures that come faster than this machine can take them hold up neither the sound nor
    /// the end.
    #[tokio::test(flavor = "multi_thread")]
    async fn too_many_pictures_do_not_pile_up() {
        const PICTURES: usize = 30;
        let listener = listen_on(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        let track = Arc::new(Track::default());
        let sender = FrameSender::new(track.clone(), crate::share_quality::share_interval(false));
        let watchers = Watchers::follow(track.clone());
        let (sound, blocks) = async_channel::unbounded();
        let receiver = std::thread::spawn(move || {
            let share = Share {
                sender: &sender,
                preview: &FrameSlot::new(),
                watchers: &watchers,
                sound,
                stop: &AtomicBool::new(false),
            };
            run(listener, &share)
        });
        let sent_all = tokio::task::spawn_blocking(move || {
            let picture = encode(Kind::Frame, &jpeg(295, 640));
            let tone = encode(Kind::Audio, &sound::tests::tone(441));
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream.write_all(&encode(Kind::Hello, b"{}")).unwrap();
            for _ in 0..PICTURES {
                stream.write_all(&picture).unwrap();
                stream.write_all(&tone).unwrap();
            }
            stream.write_all(&encode(Kind::Bye, b"")).unwrap();
            // Kept open: only the message ends it.
            (stream, Instant::now())
        });
        let (_stream, sent_all) = sent_all.await.unwrap();
        tokio::task::spawn_blocking(|| receiver.join().unwrap())
            .await
            .unwrap();
        // One picture may still have been in the works.
        assert!(
            sent_all.elapsed() < Duration::from_secs(5),
            "{:?}",
            sent_all.elapsed()
        );
        assert!(blocks.len() >= PICTURES - 1, "{} blocks", blocks.len());
        assert!(track.0.lock().unwrap().len() < PICTURES);
    }
}
