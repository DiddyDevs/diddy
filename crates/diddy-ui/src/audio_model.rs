//! Rules of the audio and voice message players: waveform bars, seeking,
//! speeds and the time texts. Pure, so they are tested without a window.

use std::time::Duration;

use diddy_audio::SoundLength;

/// Playback speeds of voice messages; the button steps through them in order.
pub const VOICE_RATES: [f32; 3] = [1.0, 1.5, 2.0];
/// Bars drawn in a voice message.
pub const BAR_COUNT: usize = 40;
/// Largest value of a voice message's waveform.
const WAVEFORM_MAX: f32 = 1024.;

/// The speed after `rate`: 1×, 1.5×, 2×, then back to 1×. Anything unknown
/// (an old stored value) counts as 1×.
pub fn next_rate(rate: f32) -> f32 {
    let index = VOICE_RATES
        .iter()
        .position(|candidate| (candidate - rate).abs() < f32::EPSILON)
        .unwrap_or(0);
    VOICE_RATES[(index + 1) % VOICE_RATES.len()]
}

/// Button text: `1×`, `1.5×`, `2×`.
pub fn rate_label(rate: f32) -> String {
    format!("{rate}×")
}

/// Keep the fixed number of bar heights inline on every playback redraw.
/// A missing waveform is a flat line of small bars.
pub fn waveform_bars<const N: usize>(waveform: &[u16]) -> [f32; N] {
    if waveform.is_empty() {
        return [0.15; N];
    }
    std::array::from_fn(|i| {
        let from = i * waveform.len() / N;
        let to = ((i + 1) * waveform.len() / N).max(from + 1);
        let part = &waveform[from..to];
        let average = part.iter().map(|v| f32::from(*v)).sum::<f32>() / part.len() as f32;
        (average / WAVEFORM_MAX).clamp(0.08, 1.)
    })
}

/// 0..1 position of a pointer at `x` on a bar that starts at `left` and is
/// `width` wide; outside the bar it sticks to the ends.
pub fn seek_fraction(x: f32, left: f32, width: f32) -> f32 {
    if !x.is_finite() || !left.is_finite() || !width.is_finite() || width <= 0. {
        return 0.;
    }
    ((x - left) / width).clamp(0., 1.)
}

/// `m:ss`, or `h:mm:ss` from an hour on.
pub fn clock(time: Duration) -> String {
    crate::media_model::format_duration(u64::try_from(time.as_millis()).unwrap_or(u64::MAX))
}

/// The time of a voice message: what is left while it plays (like Messages),
/// the whole length otherwise.
pub fn voice_time(position: Duration, duration: Duration, started: bool) -> String {
    if started {
        clock(duration.saturating_sub(position))
    } else {
        clock(duration)
    }
}

/// The time of an audio file: `0:12 / 1:03`.
pub fn audio_time(position: Duration, duration: Duration) -> String {
    format!("{} / {}", clock(position), clock(duration))
}

/// A position as a share of the length, 0..1.
pub fn progress(position: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 0.;
    }
    (position.as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.)
}

/// Whether bar `index` of a voice message is drawn as played at `fraction` of its length.
pub fn bar_played(index: usize, fraction: f32) -> bool {
    (index as f32 + 0.5) / BAR_COUNT as f32 <= fraction
}

/// How a player draws where a track is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gauge {
    /// The bars of a voice message, with the time that is left.
    Bars,
    /// The slider of an audio file, with the time played, or the ring of a song preview.
    /// `pixels` is its length on screen in device pixels, 0 while that is not known.
    Line { pixels: u32 },
}

/// What a player shows of the track that plays. While it stays equal, drawing the player
/// again changes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// A spinner stands where the pause button goes.
    loading: bool,
    time: String,
    /// The bars played, or the pixel the line reaches.
    reached: u32,
}

/// What `gauge` shows at `position` of `duration`, or where a dragged pointer is (`scrub`).
pub fn shown(
    gauge: Gauge,
    position: Duration,
    duration: Duration,
    scrub: Option<f32>,
    loading: bool,
) -> Shown {
    let position = position.min(duration);
    let fraction = scrub.unwrap_or_else(|| progress(position, duration));
    let (time, reached) = match gauge {
        // The time of a voice message does not follow the pointer.
        Gauge::Bars => (
            voice_time(position, duration, true),
            (0..BAR_COUNT)
                .filter(|index| bar_played(*index, fraction))
                .count() as u32,
        ),
        Gauge::Line { pixels } => {
            let position = scrub.map_or(position, |scrub| at_fraction(scrub, duration));
            let reached = match pixels {
                // Not painted yet: any movement counts.
                0 => fraction.to_bits(),
                pixels => (fraction * pixels as f32).round() as u32,
            };
            (audio_time(position, duration), reached)
        }
    };
    Shown {
        loading,
        time,
        reached,
    }
}

/// The position at `fraction` of the length.
pub fn at_fraction(fraction: f32, duration: Duration) -> Duration {
    duration.mul_f32(fraction.clamp(0., 1.))
}

/// The extension that helps the decoder find the format, from the file name
/// or else the MIME type.
pub fn decode_hint(filename: &str, mimetype: Option<&str>) -> String {
    if let Some((_, extension)) = filename.rsplit_once('.')
        && !extension.is_empty()
        && extension.len() <= 5
        && extension.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return extension.to_ascii_lowercase();
    }
    let mime = mimetype
        .map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase())
        .unwrap_or_default();
    match mime.as_str() {
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/x-m4a" | "audio/aac" => "m4a",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        _ => "",
    }
    .to_owned()
}

/// Points of a ring that shows `progress` (0..1) of a circle, starting at the
/// top and going clockwise, on a circle of radius 1 around (0, 0) with y
/// pointing down. `steps` points make a full circle; none for no progress.
pub fn ring_points(progress: f32, steps: usize) -> Vec<(f32, f32)> {
    let progress = if progress.is_finite() {
        progress.clamp(0., 1.)
    } else {
        0.
    };
    if progress <= 0. || steps == 0 {
        return Vec::new();
    }
    let count = ((steps as f32 * progress).ceil() as usize).max(1);
    (0..=count)
        .map(|ix| {
            let angle = -std::f32::consts::FRAC_PI_2
                + std::f32::consts::TAU * progress * ix as f32 / count as f32;
            (angle.cos(), angle.sin())
        })
        .collect()
}

/// Sound decoded ahead of the start before an audio message plays (#640).
pub const START_AHEAD: Duration = Duration::from_millis(500);

/// The length of a track whose sound is being decoded, as far as it is known: where the sound
/// ended once the decoder came to the end of the file; else what the message says, else what the
/// header of the file says.
pub fn known_length(message: Option<Duration>, feed: Option<SoundLength>) -> Option<Duration> {
    match (feed, message) {
        (Some(exact @ SoundLength::Exact(_)), _) => Some(exact.duration()),
        (stated, message) => message.or(stated.map(SoundLength::duration)),
    }
}

/// The length a track shows: [`known_length`], and never less than what is decoded.
pub fn track_length(
    message: Option<Duration>,
    feed: Option<SoundLength>,
    decoded: Duration,
) -> Duration {
    known_length(message, feed).unwrap_or_default().max(decoded)
}

/// Where a track starts at `fraction` of its length, if it does and the length is known: the
/// place the decoder is to decode from, so that it does not decode all that comes before.
pub fn start_target(fraction: Option<f32>, known: Option<Duration>) -> Option<Duration> {
    Some(at_fraction(fraction?, known?))
}

/// Where a track starts playing at `fraction` of its length (from the
/// start without one), or `None` while that is not known or too little is
/// decoded there yet. `known` is the length, `decoded` how far the sound
/// reaches from where the playing is to start, `finished` that the rest of
/// the sound up to its end is there and `full` that the decoder waits
/// because enough is decoded: with no length known that is as long as the
/// sound gets, so a start does not wait for it.
pub fn start_position(
    fraction: Option<f32>,
    known: Option<Duration>,
    decoded: Duration,
    finished: bool,
    full: bool,
) -> Option<Duration> {
    let start = match fraction {
        None => Duration::ZERO,
        Some(fraction) if finished => at_fraction(fraction, decoded),
        Some(fraction) => match known {
            Some(known) => at_fraction(fraction, known),
            None if full => return Some(at_fraction(fraction, decoded)),
            None => return None,
        },
    };
    (finished || decoded >= start + START_AHEAD).then_some(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn the_speed_button_cycles() {
        assert_eq!(next_rate(1.0), 1.5);
        assert_eq!(next_rate(1.5), 2.0);
        assert_eq!(next_rate(2.0), 1.0);
        assert_eq!(next_rate(3.0), 1.5);
        assert_eq!(rate_label(1.5), "1.5×");
        assert_eq!(rate_label(1.0), "1×");
    }

    #[test]
    fn redraws_keep_bars_inline_and_use_the_current_samples() {
        let bars: [f32; BAR_COUNT] = waveform_bars(&[0, 512, 2048]);
        assert_eq!(&bars[..14], &[0.08; 14]);
        assert_eq!(&bars[14..27], &[0.5; 13]);
        assert_eq!(&bars[27..], &[1.; 13]);
        assert_eq!(waveform_bars::<BAR_COUNT>(&[]), [0.15; BAR_COUNT]);
    }

    #[test]
    fn bars_average_the_waveform() {
        assert_eq!(waveform_bars::<3>(&[]), [0.15, 0.15, 0.15]);
        assert_eq!(waveform_bars::<0>(&[1]), [0.0; 0]);
        let bars = waveform_bars::<2>(&[0, 1024, 512, 512]);
        assert_eq!(bars, [0.5, 0.5]);
        // Fewer values than bars: each value is stretched over several bars.
        let stretched = waveform_bars::<4>(&[1024]);
        assert_eq!(stretched, [1., 1., 1., 1.]);
        // Silence still draws a stub.
        assert_eq!(waveform_bars::<2>(&[0, 0]), [0.08, 0.08]);
    }

    #[test]
    fn pointer_positions_become_fractions() {
        assert_eq!(seek_fraction(150., 100., 200.), 0.25);
        assert_eq!(seek_fraction(50., 100., 200.), 0.);
        assert_eq!(seek_fraction(900., 100., 200.), 1.);
        assert_eq!(seek_fraction(f32::NAN, 100., 200.), 0.);
        assert_eq!(seek_fraction(150., 100., 0.), 0.);
    }

    #[test]
    fn times_read_like_the_previous_client() {
        assert_eq!(voice_time(secs(0), secs(63), false), "1:03");
        assert_eq!(voice_time(secs(10), secs(63), true), "0:53");
        assert_eq!(voice_time(secs(90), secs(63), true), "0:00");
        assert_eq!(audio_time(secs(12), secs(63)), "0:12 / 1:03");
        assert_eq!(clock(secs(3725)), "1:02:05");
    }

    #[test]
    fn progress_and_fractions_round_trip() {
        assert_eq!(progress(secs(25), secs(100)), 0.25);
        assert_eq!(progress(secs(250), secs(100)), 1.);
        assert_eq!(progress(secs(1), Duration::ZERO), 0.);
        assert_eq!(at_fraction(0.5, secs(100)), secs(50));
        assert_eq!(at_fraction(7., secs(100)), secs(100));
    }

    /// How often the picture changes when a player looks ten times a second.
    fn redraws(gauge: Gauge, length: Duration) -> usize {
        let ticks = length.as_millis() as u64 / 100;
        let at = |tick| {
            shown(
                gauge,
                Duration::from_millis(tick * 100),
                length,
                None,
                false,
            )
        };
        (1..=ticks).filter(|tick| at(*tick) != at(tick - 1)).count()
    }

    #[test]
    fn a_player_changes_with_the_second_it_shows() {
        let ms = Duration::from_millis;
        let line = Gauge::Line { pixels: 1 };
        let at = |position| shown(line, ms(position), secs(100), None, false);
        assert_eq!(at(1000), at(1900));
        assert_ne!(at(1900), at(2000));
        // A voice message counts down, so its second turns elsewhere when the
        // length is no whole number of seconds.
        let left = |position| shown(Gauge::Bars, ms(position), ms(100_500), None, false);
        assert_eq!(left(1600), left(2400));
        assert_ne!(left(2400), left(2600));
        // The length grows while an unknown track is decoded.
        assert_ne!(at(1000), shown(line, ms(1000), secs(101), None, false));
        // The output opening turns the spinner into the pause button.
        assert_ne!(at(0), shown(line, ms(0), secs(100), None, true));
    }

    #[test]
    fn a_player_changes_with_the_next_bar_or_pixel() {
        let ms = Duration::from_millis;
        assert!(!bar_played(0, 0.));
        assert!(bar_played(0, 0.0125));
        assert!(bar_played(BAR_COUNT - 1, 1.));
        // Bars of half a second each: the second bar is reached within a second.
        let voice = |position| shown(Gauge::Bars, ms(position), secs(20), None, false);
        assert_eq!(voice(300), voice(700));
        assert_ne!(voice(700), voice(800));
        // A pixel every 100 ms.
        let slider = |position| {
            shown(
                Gauge::Line { pixels: 200 },
                ms(position),
                secs(20),
                None,
                false,
            )
        };
        assert_eq!(slider(1020), slider(1040));
        assert_ne!(slider(1040), slider(1060));
        // A minute of voice message: a second or a bar, not every tick.
        assert_eq!(redraws(Gauge::Bars, secs(60)), 100);
        // A slider: its seconds, and its pixels between them.
        assert_eq!(redraws(Gauge::Line { pixels: 40 }, secs(200)), 240);
        assert_eq!(redraws(Gauge::Line { pixels: 400 }, secs(200)), 600);
        // Not painted yet: every look counts.
        assert_eq!(redraws(Gauge::Line { pixels: 0 }, secs(200)), 2000);
    }

    #[test]
    fn seeking_changes_a_player_only_where_it_shows() {
        let bars = |position, scrub| shown(Gauge::Bars, secs(position), secs(60), scrub, false);
        // A jump shows.
        assert_ne!(bars(10, None), bars(40, None));
        // A dragged pointer moves the bars, once it reaches the next one.
        assert_eq!(bars(10, Some(0.50)), bars(10, Some(0.51)));
        assert_ne!(bars(10, Some(0.50)), bars(10, Some(0.55)));
        // The slider and the time of a file follow the pointer, not the track.
        let file = |position, scrub| {
            let line = Gauge::Line { pixels: 200 };
            shown(line, secs(position), secs(60), scrub, false)
        };
        assert_eq!(file(10, Some(0.5)), file(11, Some(0.5)));
        assert_eq!(file(10, Some(0.5)), file(30, None));
        assert_ne!(file(10, Some(0.5)), file(10, Some(0.51)));
    }

    #[test]
    fn the_decoder_gets_a_hint() {
        assert_eq!(decode_hint("Voice message.OGG", None), "ogg");
        assert_eq!(decode_hint("song", Some("audio/mpeg")), "mp3");
        assert_eq!(decode_hint("clip.", Some("audio/mp4; codecs=mp4a")), "m4a");
        assert_eq!(decode_hint("a.verylongextension", None), "");
        assert_eq!(decode_hint("x", None), "");
    }

    #[test]
    fn ring_starts_at_the_top_and_goes_clockwise() {
        assert!(ring_points(0., 48).is_empty());
        assert!(ring_points(f32::NAN, 48).is_empty());
        let quarter = ring_points(0.25, 48);
        let (x, y) = quarter[0];
        assert!(x.abs() < 1e-5 && (y + 1.).abs() < 1e-5);
        let (x, y) = *quarter.last().unwrap();
        assert!((x - 1.).abs() < 1e-5 && y.abs() < 1e-5);
        let full = ring_points(2., 48);
        assert_eq!(full.len(), 49);
        let (x, y) = *full.last().unwrap();
        assert!(x.abs() < 1e-4 && (y + 1.).abs() < 1e-4);
    }

    #[test]
    fn a_track_being_decoded_shows_the_length_it_will_have() {
        let s = Duration::from_secs;
        let message = |length| Some(s(length));
        let exact = |length| Some(SoundLength::Exact(s(length)));
        let stated = |length| Some(SoundLength::Stated(s(length)));
        assert_eq!(track_length(message(30), None, s(2)), s(30));
        assert_eq!(track_length(None, None, s(2)), s(2));
        assert_eq!(track_length(message(30), stated(29), s(2)), s(30));
        assert_eq!(track_length(None, stated(29), s(2)), s(29));
        assert_eq!(track_length(message(30), exact(29), s(2)), s(29));
        assert_eq!(track_length(None, exact(29), s(29)), s(29));
        // Never less than what is decoded.
        assert_eq!(track_length(message(30), None, s(31)), s(31));
        assert_eq!(track_length(None, stated(30), s(31)), s(31));
        // Of a long track only a window is decoded: the length stays what is known of it.
        assert_eq!(track_length(None, stated(3600), s(180)), s(3600));
    }

    #[test]
    fn a_track_starts_once_some_sound_is_there() {
        let ms = Duration::from_millis;
        let start = |fraction, known, decoded, finished| {
            start_position(fraction, known, decoded, finished, false)
        };
        assert_eq!(start(None, None, ms(100), false), None);
        assert_eq!(start(None, None, ms(500), false), Some(ms(0)));
        assert_eq!(start(None, None, ms(100), true), Some(ms(0)));
        // Starting halfway needs the length and sound up to there.
        assert_eq!(start(Some(0.5), None, ms(9000), false), None);
        assert_eq!(start(Some(0.5), Some(ms(10_000)), ms(5200), false), None);
        assert_eq!(
            start(Some(0.5), Some(ms(10_000)), ms(5500), false),
            Some(ms(5000))
        );
        assert_eq!(start(Some(0.5), None, ms(8000), true), Some(ms(4000)));
    }

    #[test]
    fn a_start_far_into_a_long_track_decodes_from_there() {
        let (s, ms) = (Duration::from_secs, Duration::from_millis);
        // Halfway into an hour: not before the length is known, then where the decoder is to go.
        assert_eq!(start_target(Some(0.5), None), None);
        assert_eq!(start_target(None, Some(s(3600))), None);
        assert_eq!(start_target(Some(0.5), Some(s(3600))), Some(s(1800)));
        // While it gets there nothing lies ahead of it, so the start waits.
        let start =
            |decoded, finished| start_position(Some(0.5), Some(s(3600)), decoded, finished, false);
        assert_eq!(start(s(1800), false), None);
        assert_eq!(start(s(1800) + ms(400), false), None);
        assert_eq!(start(s(1800) + ms(600), false), Some(s(1800)));
        // A file that turns out shorter than it said starts where its end really is.
        assert_eq!(start(s(1000), true), Some(s(500)));
    }

    #[test]
    fn a_start_in_a_track_of_unknown_length_does_not_wait_for_its_end() {
        let s = Duration::from_secs;
        // The window is full: it does not get longer, whatever the length is.
        assert_eq!(
            start_position(Some(0.5), None, s(700), false, true),
            Some(s(350))
        );
        assert_eq!(
            start_position(Some(1.0), None, s(700), false, true),
            Some(s(700))
        );
        // Not yet: it waits for the length, or for sound.
        assert_eq!(start_position(Some(0.5), None, s(7), false, false), None);
        assert_eq!(start_position(None, None, s(7), false, true), Some(s(0)));
    }

    #[test]
    fn the_length_that_is_known_is_the_best_there_is() {
        let s = Duration::from_secs;
        assert_eq!(known_length(None, None), None);
        assert_eq!(
            known_length(Some(s(5)), Some(SoundLength::Stated(s(6)))),
            Some(s(5))
        );
        assert_eq!(
            known_length(None, Some(SoundLength::Stated(s(6)))),
            Some(s(6))
        );
        assert_eq!(
            known_length(Some(s(5)), Some(SoundLength::Exact(s(6)))),
            Some(s(6))
        );
    }
}
