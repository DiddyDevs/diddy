//! Pictures and sound on their way in and out of a call, and what we ask to receive.

/// What a track carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StreamKind {
    Microphone,
    Camera,
    ScreenShare,
    ScreenShareAudio,
}

impl StreamKind {
    pub fn is_video(self) -> bool {
        matches!(self, Self::Camera | Self::ScreenShare)
    }
}

/// Interleaved 16-bit samples.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioFrame {
    pub data: Vec<i16>,
    pub sample_rate: u32,
    pub num_channels: u32,
    pub samples_per_channel: u32,
}

/// A picture as one plane of brightness and two of colour at half the size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct I420Buffer {
    pub width: u32,
    pub height: u32,
    pub data_y: Vec<u8>,
    pub stride_y: u32,
    pub data_u: Vec<u8>,
    pub stride_u: u32,
    pub data_v: Vec<u8>,
    pub stride_v: u32,
}

/// How far to turn a picture clockwise to see it upright.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoRotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFrame {
    pub buffer: I420Buffer,
    pub rotation: VideoRotation,
    pub timestamp_us: i64,
}

/// How to publish a stream of ours.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishOptions {
    pub kind: StreamKind,
    /// The size of the pictures; `(0, 0)` for sound.
    pub size: (u32, u32),
    pub max_bitrate_bps: Option<u64>,
    pub max_framerate: Option<u32>,
    /// Encode a picture in several sizes, so that each watcher gets what they need.
    pub simulcast: bool,
}

impl PublishOptions {
    pub fn audio(kind: StreamKind) -> Self {
        Self::video(kind, (0, 0), false)
    }

    pub fn video(kind: StreamKind, size: (u32, u32), simulcast: bool) -> Self {
        Self {
            kind,
            size,
            max_bitrate_bps: None,
            max_framerate: None,
            simulcast,
        }
    }
}

/// How much of somebody's stream we want.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Demand {
    /// Nothing: not subscribed.
    Off,
    /// Subscribed, but the server sends nothing for now.
    Paused,
    /// As good as it is published.
    #[default]
    Full,
    /// The smallest encoding that fills this many pixels.
    Size { width: u32, height: u32 },
}

/// Whether the server wants one of the sizes we encode a picture in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SendLayer {
    pub active: bool,
}
