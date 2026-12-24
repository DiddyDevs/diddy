//! What we receive of somebody's video, and what we make of it for the screen.
//!
//! A call can go on for hours while another room is open or most of its tiles
//! are scrolled away. Whatever nobody looks at is not sent to us: that saves its
//! bandwidth and its decoding, here and, once nobody watches, the encoding at the
//! sender. The sound of a share goes on.

use std::time::{Duration, Instant};

use matrix_rtc_transport::{Dimensions, MediaConstraints, QualityLimit, VideoDetail};

use crate::video::{FRAME_INTERVAL_MS, picture_size, size_on_screen};
use crate::view::{Request, VideoSource};

#[cfg(test)]
mod spec;

/// How long nobody has to look before a video stops. A short visit to another
/// room leaves it running, so coming back shows it at once.
pub const HIDDEN_AFTER: Duration = Duration::from_secs(5);

/// How long a smaller camera picture has to be enough before we ask for one:
/// every change starts the stream anew.
const SMALLER_AFTER: Duration = Duration::from_secs(5);

const FRAME_INTERVAL: Duration = Duration::from_millis(FRAME_INTERVAL_MS);

/// What we ask the call server to send of a video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// Nothing, but ready to go on.
    Paused,
    /// A share in full: the smaller versions some clients send make its text
    /// unreadable, and it can be zoomed at any moment.
    Whole,
    /// A camera at least this large. The server picks among the sizes the
    /// sender offers.
    AtLeast { width: u32, height: u32 },
}

impl Wanted {
    pub fn constraints(self) -> MediaConstraints {
        MediaConstraints {
            enabled: true,
            visible: self != Self::Paused,
            detail: match self {
                Self::Paused => VideoDetail::Auto,
                Self::Whole => VideoDetail::Quality(QualityLimit::High),
                Self::AtLeast { width, height } => {
                    VideoDetail::Dimensions(Dimensions { width, height })
                }
            },
        }
    }
}

/// The camera picture to ask for when it covers `size` on the screen: half as
/// large again, so that the server's choice never looks soft, in steps, so that
/// a window that changes its size does not ask all the time.
fn camera_size((width, height): (u32, u32)) -> (u32, u32) {
    const STEP: f64 = 90.;
    let short = f64::from(width.min(height).max(1));
    let scale = (short * 1.5 / STEP).ceil() * STEP / short;
    let side = |side: u32| (f64::from(side) * scale).round() as u32;
    (side(width), side(height))
}

/// What to do now about one video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// Convert the newest frame for the viewer, in this size.
    pub convert: Option<(u32, u32)>,
    /// Keep the newest frame after that; otherwise nothing needs it any more.
    pub keep: bool,
    pub wanted: Wanted,
    /// Ask again then, if nothing happens before.
    pub again_at: Option<Instant>,
}

/// One video that somebody else sends.
#[derive(Clone, Debug)]
pub struct VideoDemand {
    source: VideoSource,
    /// When a viewer last asked for a frame.
    looked: Option<Instant>,
    /// The size asked of a camera, and since when a smaller one would do.
    camera: (u32, u32),
    smaller_since: Option<Instant>,
    /// The size of the last frame.
    size: Option<(u32, u32)>,
    /// The newest frame is still there.
    held: bool,
    /// The size the viewer has the newest frame in, and which viewer.
    given: Option<((u32, u32), u32)>,
    converted: Option<Instant>,
}

impl VideoDemand {
    pub fn new(source: VideoSource) -> Self {
        Self {
            source,
            looked: None,
            camera: (0, 0),
            smaller_since: None,
            size: None,
            held: false,
            given: None,
            converted: None,
        }
    }

    /// A frame of this size arrived, which is the newest one now.
    pub fn arrived(&mut self, size: (u32, u32)) {
        self.size = Some(size);
        self.held = true;
        self.given = None;
    }

    fn hidden(&self, now: Instant) -> bool {
        self.looked
            .is_none_or(|looked| now.saturating_duration_since(looked) >= HIDDEN_AFTER)
    }

    /// A viewer looks at the video, which covers `size` on the screen.
    fn look(&mut self, size: (u32, u32), at: Instant) {
        let started = self.hidden(at);
        self.looked = self.looked.max(Some(at));
        let size = camera_size(size);
        let short = |size: (u32, u32)| size.0.min(size.1);
        if started || short(size) > short(self.camera) {
            self.camera = size;
            self.smaller_since = None;
        } else if short(size) == short(self.camera) {
            self.smaller_since = None;
        } else {
            let since = *self.smaller_since.get_or_insert(at);
            if at.saturating_duration_since(since) >= SMALLER_AFTER {
                self.camera = size;
                self.smaller_since = None;
            }
        }
    }

    /// What to do at `now`, given the `request` no frame was prepared for yet.
    /// Assumes that the caller does it.
    pub fn step(&mut self, request: Option<Request>, now: Instant) -> Step {
        if let Some(Request { drawn, at, .. }) = request {
            let size = self.size.map_or((drawn.width, drawn.height), |(w, h)| {
                size_on_screen(w, h, drawn)
            });
            self.look(size, at);
        }
        if self.hidden(now) {
            self.held = false;
            return Step {
                convert: None,
                keep: self.held,
                wanted: Wanted::Paused,
                again_at: None,
            };
        }
        let mut again_at = self.looked.map(|looked| looked + HIDDEN_AFTER);
        let mut convert = None;
        if let (true, Some(whole), Some(request)) = (self.held, self.size, request) {
            let size = picture_size(whole.0, whole.1, request.drawn);
            let next = self.converted.map(|last| last + FRAME_INTERVAL);
            if self.given == Some((size, request.viewer)) {
                // It is on the screen like this.
            } else if next.is_none_or(|next| next <= now) {
                convert = Some(size);
                self.given = Some((size, request.viewer));
                self.converted = Some(now);
                // A share may stand still for long. As long as the viewer has
                // less than all of it, zoom and full screen get the rest from
                // here. A camera has the next frame in a moment.
                self.held = self.source == VideoSource::ScreenShare && size != whole;
            } else {
                again_at = again_at.min(next);
            }
        }
        Step {
            convert,
            keep: self.held,
            wanted: match self.source {
                VideoSource::ScreenShare => Wanted::Whole,
                VideoSource::Camera => Wanted::AtLeast {
                    width: self.camera.0,
                    height: self.camera.1,
                },
            },
            again_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use matrix_rtc_transport::{MediaStreamKind, StreamDemand};

    use super::*;
    use crate::view::Drawn;

    fn asks(width: u32, height: u32, at: Instant) -> Option<Request> {
        Some(Request {
            drawn: Drawn {
                width,
                height,
                fills: false,
            },
            at,
            viewer: 0,
        })
    }

    #[test]
    fn a_video_starts_with_the_first_look_and_pauses_when_nobody_looks() {
        let start = Instant::now();
        let mut share = VideoDemand::new(VideoSource::ScreenShare);
        assert_eq!(share.step(None, start).wanted, Wanted::Paused);
        let step = share.step(asks(800, 450, start), start);
        assert_eq!(step.wanted, Wanted::Whole);
        assert_eq!(step.again_at, Some(start + HIDDEN_AFTER));
        let soon = start + HIDDEN_AFTER - Duration::from_millis(1);
        assert_eq!(share.step(None, soon).wanted, Wanted::Whole);
        assert_eq!(
            share.step(None, start + HIDDEN_AFTER).wanted,
            Wanted::Paused
        );
    }

    #[test]
    fn a_paused_video_stays_subscribed_and_a_share_is_asked_for_in_full() {
        let kind = MediaStreamKind::ScreenShare;
        let resolve = |wanted: Wanted| wanted.constraints().resolve(kind);
        assert_eq!(resolve(Wanted::Paused).demand, StreamDemand::Paused);
        assert_eq!(resolve(Wanted::Whole).demand, StreamDemand::Active);
        assert_eq!(
            resolve(Wanted::Whole).detail,
            VideoDetail::Quality(QualityLimit::High)
        );
    }

    #[test]
    fn cameras_are_asked_for_somewhat_larger_than_they_are_drawn() {
        assert_eq!(camera_size((320, 180)), (480, 270));
        assert_eq!(camera_size((300, 169)), (479, 270), "in steps");
        assert_eq!(camera_size((225, 400)), (360, 640));
        assert_eq!(camera_size((0, 0)), (0, 0));
    }

    #[test]
    fn a_camera_gets_larger_at_once_and_smaller_after_a_while() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut camera = VideoDemand::new(VideoSource::Camera);
        let mut height = |tile: u32, secs| match camera
            .step(asks(tile * 16 / 9, tile, at(secs)), at(secs))
            .wanted
        {
            Wanted::AtLeast { height, .. } => height,
            other => panic!("{other:?}"),
        };
        assert_eq!(height(180, 0), 270);
        assert_eq!(height(720, 1), 1080);
        assert_eq!(height(180, 2), 1080);
        assert_eq!(height(180, 6), 1080);
        assert_eq!(height(180, 7), 270);
    }

    #[test]
    fn a_share_drawn_small_keeps_the_frame_for_a_closer_look() {
        let start = Instant::now();
        let mut share = VideoDemand::new(VideoSource::ScreenShare);
        share.step(asks(800, 450, start), start);
        share.arrived((2560, 1440));
        let step = share.step(asks(800, 450, start), start);
        assert_eq!((step.convert, step.keep), (Some((800, 450)), true));
        // Asked again: it has it already.
        let later = start + FRAME_INTERVAL;
        assert_eq!(share.step(asks(800, 450, later), later).convert, None);
        let step = share.step(asks(5120, 2880, later), later);
        assert_eq!((step.convert, step.keep), (Some((2560, 1440)), false));
    }

    #[test]
    fn a_camera_frame_is_gone_once_it_is_converted() {
        let start = Instant::now();
        let mut camera = VideoDemand::new(VideoSource::Camera);
        camera.arrived((1280, 720));
        let step = camera.step(asks(320, 180, start), start);
        assert_eq!((step.convert, step.keep), (Some((320, 180)), false));
    }

    #[test]
    fn frames_are_not_converted_faster_than_they_are_painted() {
        let start = Instant::now();
        let mut camera = VideoDemand::new(VideoSource::Camera);
        camera.arrived((320, 180));
        assert!(camera.step(asks(320, 180, start), start).convert.is_some());
        camera.arrived((320, 180));
        let soon = start + FRAME_INTERVAL / 2;
        let step = camera.step(asks(320, 180, soon), soon);
        assert_eq!((step.convert, step.keep), (None, true));
        assert_eq!(step.again_at, Some(start + FRAME_INTERVAL));
        let due = start + FRAME_INTERVAL;
        assert!(camera.step(asks(320, 180, soon), due).convert.is_some());
    }
}
