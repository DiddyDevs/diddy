//! Rules of the inline video player that need no GPUI: the frame size to
//! decode, when the sound was taken over, when to wait for the download, what
//! helps when a video does not play, and the player's labels.

use std::time::Duration;

/// How often the player looks for the frame that is due: often enough for
/// 60 fps videos.
pub const FRAME_TICK: Duration = Duration::from_millis(15);
/// While a video plays without new frames (a still picture), the position
/// on screen still moves this often.
pub const POSITION_REFRESH: Duration = Duration::from_millis(250);
/// What of a playing video has to be drawn again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Redraw {
    Nothing,
    /// Only the picture: a new frame.
    Frame,
    /// Also what says where it is and what it does.
    All,
}

/// `change`, and all of it if the position of a `running` video was last drawn
/// `since` [`POSITION_REFRESH`] ago.
pub fn refreshed(change: Redraw, running: bool, since: Duration) -> Redraw {
    if running && since >= POSITION_REFRESH {
        Redraw::All
    } else {
        change
    }
}

/// Largest frame decoded, in device pixels: a 4K screen in the full-size
/// view gets 1080p frames scaled up rather than a decoder that cannot keep up.
const MAX_DECODE: (u32, u32) = (1920, 1920);
/// Decode sizes are rounded up to this many pixels, so resizing the window
/// does not ask the decoder for a new size on every frame.
const SIZE_STEP: u32 = 64;
/// How far before its end a sound track may stop and still count as having
/// played to the end rather than as taken over by another track.
const END_SLACK: Duration = Duration::from_millis(300);

/// The size to decode frames at for a player painted at `size` device
/// pixels.
pub fn decode_size(size: (f32, f32)) -> (u32, u32) {
    let side = |value: f32, max: u32| -> u32 {
        let value = if value.is_finite() { value.max(1.) } else { 1. };
        let rounded = (value.ceil() as u32).div_ceil(SIZE_STEP) * SIZE_STEP;
        rounded.clamp(SIZE_STEP, max)
    };
    (side(size.0, MAX_DECODE.0), side(size.1, MAX_DECODE.1))
}

/// The size that serves every player of a video painted in one frame.
pub fn merged_size(seen: Option<(u32, u32)>, size: (u32, u32)) -> (u32, u32) {
    match seen {
        Some((w, h)) => (w.max(size.0), h.max(size.1)),
        None => size,
    }
}

/// Whether a video's sound that stopped at `position` was taken over by
/// another track (a voice message) rather than played to its `length`.
pub fn sound_lost(position: Duration, length: Duration) -> bool {
    position + END_SLACK < length
}

/// How much has to be downloaded ahead of the position before a video
/// starts, or goes on after it had to wait.
pub const RESUME_AHEAD: Duration = Duration::from_millis(1000);
/// With less than this downloaded ahead of the position, playing waits
/// rather than stutter.
pub const STALL_AHEAD: Duration = Duration::from_millis(250);

/// Up to where the sound lets a video play, given how far it is `decoded`; `None` when the
/// video need not wait for it. Without an audio output nothing plays the sound, so its decoder
/// stops once enough is held and the video would wait for it forever (#816).
pub fn sound_until(no_output: bool, finished: bool, decoded: Duration) -> Option<Duration> {
    (!no_output && !finished).then_some(decoded)
}

/// Up to where a video can play: the least of what its file (`None`: all of
/// it is there) and its decoded sound (`None`: all decoded, or none) reach.
pub fn ready_until(file: Option<Duration>, sound: Option<Duration>) -> Option<Duration> {
    match (file, sound) {
        (Some(file), Some(sound)) => Some(file.min(sound)),
        (file, sound) => file.or(sound),
    }
}

/// Whether a video at `position` waits for its download, given whether it
/// `waiting` already, up to where it can play and its `length`. Starts and
/// goes on with [`RESUME_AHEAD`] there, waits below [`STALL_AHEAD`].
pub fn waits(waiting: bool, position: Duration, ready: Option<Duration>, length: Duration) -> bool {
    let Some(ready) = ready else {
        return false;
    };
    if ready >= length {
        return false;
    }
    let ahead = ready.saturating_sub(position);
    if waiting {
        ahead < RESUME_AHEAD
    } else {
        ahead < STALL_AHEAD
    }
}

/// Why a video does not play.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoFailure {
    /// Diddy has no decoder for it, whatever happens.
    Format,
    /// The download or the decoder failed, with the reason.
    Other(String),
}

/// What a click on a video that does not play does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remedy {
    OtherPlayer,
    TryAgain,
}

impl VideoFailure {
    /// From what opening the video said, and the reason the download has for
    /// it: that one says more than what the parser made of half a file.
    pub fn new(error: &anyhow::Error, download: Option<String>) -> Self {
        match download {
            Some(reason) => Self::Other(reason),
            None if error.is::<diddy_video::Unsupported>() => Self::Format,
            None => Self::Other(format!("{error:#}")),
        }
    }

    /// `other_apps` is whether this system lets Diddy open a file in another
    /// app. Without that, nothing on the video helps with its format.
    pub fn remedy(&self, other_apps: bool) -> Option<Remedy> {
        match self {
            Self::Format => other_apps.then_some(Remedy::OtherPlayer),
            Self::Other(_) => Some(Remedy::TryAgain),
        }
    }

    /// What is wrong, and what to do where no button does it.
    pub fn title(&self, other_apps: bool) -> &'static str {
        match self {
            Self::Format if other_apps => diddy_i18n::t!("Diddy can’t play this format"),
            Self::Format => diddy_i18n::t!(
                "Diddy can’t play this format. Save the video to watch it in another app."
            ),
            Self::Other(_) => diddy_i18n::t!("The video did not load"),
        }
    }

    /// The sentence behind the title, for a tooltip.
    pub fn detail(&self) -> String {
        match self {
            Self::Format => {
                diddy_i18n::t!("Diddy plays H.264 and H.265 videos in MP4 and MOV files.").into()
            }
            Self::Other(reason) => reason.clone(),
        }
    }
}

impl Remedy {
    pub fn label(self) -> &'static str {
        match self {
            Self::OtherPlayer => diddy_i18n::t!("Open in video player"),
            Self::TryAgain => diddy_i18n::t!("Try again"),
        }
    }
}

/// Whether a video painted at `size` has room for words over it, and not only
/// for a round button.
pub fn fits_words(size: (f32, f32)) -> bool {
    size.0 >= 190. && size.1 >= 100.
}

/// "Play" or "Pause" for the play button's tooltip.
pub fn play_label(active: bool, paused: bool) -> &'static str {
    match (active, paused) {
        (true, false) => diddy_i18n::t!("Pause"),
        _ => diddy_i18n::t!("Play"),
    }
}

/// How far the arrow keys move a video in the full-size view.
pub const SKIP: Duration = Duration::from_secs(5);

/// The position bar's fraction after skipping `forward` (or back) by
/// [`SKIP`] from `position`, kept within the video.
pub fn skip_fraction(position: Duration, duration: Duration, forward: bool) -> f32 {
    if duration.is_zero() {
        return 0.;
    }
    let target = if forward {
        (position + SKIP).min(duration)
    } else {
        position.saturating_sub(SKIP)
    };
    target.as_secs_f32() / duration.as_secs_f32()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_waits_for_its_sound_only_while_something_plays_it() {
        let decoded = Duration::from_secs(180);
        assert_eq!(sound_until(false, false, decoded), Some(decoded));
        assert_eq!(sound_until(false, true, decoded), None);
        // No audio output: the window of the sound stays where it is.
        assert_eq!(sound_until(true, false, decoded), None);
    }

    #[test]
    fn decode_sizes_round_up_and_stay_bounded() {
        assert_eq!(decode_size((800., 720.)), (832, 768));
        assert_eq!(decode_size((640., 64.)), (640, 64));
        assert_eq!(decode_size((7680., 4320.)), (1920, 1920));
        assert_eq!(decode_size((0., f32::NAN)), (64, 64));
    }

    #[test]
    fn the_biggest_player_wins() {
        assert_eq!(merged_size(None, (64, 128)), (64, 128));
        assert_eq!(merged_size(Some((640, 64)), (64, 128)), (640, 128));
    }

    #[test]
    fn a_sound_stopping_early_was_taken_over() {
        let secs = Duration::from_secs;
        assert!(sound_lost(secs(3), secs(10)));
        assert!(!sound_lost(Duration::from_millis(9800), secs(10)));
        assert!(!sound_lost(secs(12), secs(10)));
    }

    #[test]
    fn the_part_behind_decides_how_far_playing_can_go() {
        let s = Duration::from_secs;
        assert_eq!(ready_until(None, None), None);
        assert_eq!(ready_until(Some(s(5)), None), Some(s(5)));
        assert_eq!(ready_until(None, Some(s(3))), Some(s(3)));
        assert_eq!(ready_until(Some(s(5)), Some(s(3))), Some(s(3)));
    }

    #[test]
    fn playing_waits_for_the_download_with_some_slack() {
        let ms = Duration::from_millis;
        let length = ms(60_000);
        // Starts once a second is there.
        assert!(waits(true, ms(0), Some(ms(400)), length));
        assert!(!waits(true, ms(0), Some(ms(1000)), length));
        // Plays on until it is about to run out…
        assert!(!waits(false, ms(5000), Some(ms(5300)), length));
        assert!(waits(false, ms(5000), Some(ms(5200)), length));
        // …and waits for a full second again before going on.
        assert!(waits(true, ms(5000), Some(ms(5900)), length));
        // Everything there, or the end within reach: no waiting.
        assert!(!waits(true, ms(0), None, length));
        assert!(!waits(true, ms(59_800), Some(length), length));
    }

    #[test]
    fn a_video_that_does_not_play_offers_what_helps() {
        let format = VideoFailure::new(&diddy_video::Unsupported.into(), None);
        assert_eq!(format, VideoFailure::Format);
        assert_eq!(format.remedy(true), Some(Remedy::OtherPlayer));
        // On a phone the button would do nothing.
        assert_eq!(format.remedy(false), None);
        assert!(!format.title(true).contains("Save"));
        assert!(format.title(false).contains("Save"));

        let broken = anyhow::anyhow!("cut off").context("could not read the video");
        let failure = VideoFailure::new(&broken, None);
        assert_eq!(failure.detail(), "could not read the video: cut off");
        assert_eq!(failure.remedy(true), Some(Remedy::TryAgain));
        assert_eq!(failure.remedy(false), Some(Remedy::TryAgain));

        // Half a file looks like an unknown format; the network was at fault.
        let offline = VideoFailure::new(&diddy_video::Unsupported.into(), Some("offline".into()));
        assert_eq!(offline, VideoFailure::Other("offline".into()));
    }

    #[test]
    fn words_go_only_on_videos_with_room_for_them() {
        assert!(fits_words((400., 225.)));
        // A phone's portrait video.
        assert!(fits_words((202., 360.)));
        assert!(!fits_words((120., 360.)));
        assert!(!fits_words((400., 60.)));
    }

    #[test]
    fn the_button_says_what_a_click_does() {
        assert_eq!(play_label(false, false), "Play");
        assert_eq!(play_label(true, false), "Pause");
        assert_eq!(play_label(true, true), "Play");
    }

    #[test]
    fn skipping_stays_within_the_video() {
        let length = Duration::from_secs(20);
        assert_eq!(skip_fraction(Duration::from_secs(10), length, true), 0.75);
        assert_eq!(skip_fraction(Duration::from_secs(10), length, false), 0.25);
        assert_eq!(skip_fraction(Duration::from_secs(18), length, true), 1.);
        assert_eq!(skip_fraction(Duration::from_secs(2), length, false), 0.);
        assert_eq!(skip_fraction(Duration::ZERO, Duration::ZERO, true), 0.);
    }

    #[test]
    fn a_new_frame_draws_the_position_only_now_and_then() {
        let soon = POSITION_REFRESH / 2;
        assert_eq!(refreshed(Redraw::Frame, true, soon), Redraw::Frame);
        assert_eq!(refreshed(Redraw::Nothing, true, soon), Redraw::Nothing);
        assert_eq!(
            refreshed(Redraw::Frame, true, POSITION_REFRESH),
            Redraw::All
        );
        assert_eq!(
            refreshed(Redraw::Nothing, true, POSITION_REFRESH),
            Redraw::All
        );
        assert_eq!(
            refreshed(Redraw::Frame, false, POSITION_REFRESH),
            Redraw::Frame
        );
        assert_eq!(refreshed(Redraw::All, false, soon), Redraw::All);
    }
}
