//! Rules of the audio and voice message players: waveform bars, seeking,
//! speeds and the time texts. Pure, so they are tested without a window.

use std::time::Duration;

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

/// `count` bar heights from 0.08 to 1 for a waveform; a missing waveform is a
/// flat line of small bars.
pub fn waveform_bars(waveform: &[u16], count: usize) -> Vec<f32> {
    if count == 0 {
        return Vec::new();
    }
    if waveform.is_empty() {
        return vec![0.15; count];
    }
    (0..count)
        .map(|i| {
            let from = i * waveform.len() / count;
            let to = ((i + 1) * waveform.len() / count)
                .max(from + 1)
                .min(waveform.len());
            let part = &waveform[from.min(to - 1)..to];
            let average = part.iter().map(|v| f32::from(*v)).sum::<f32>() / part.len() as f32;
            (average / WAVEFORM_MAX).clamp(0.08, 1.)
        })
        .collect()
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
    format!(
        "{} / {}",
        clock(position.min(duration.max(position))),
        clock(duration)
    )
}

/// A position as a share of the length, 0..1.
pub fn progress(position: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 0.;
    }
    (position.as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.)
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

/// The length of a track whose sound is still being decoded: what the
/// message says it is, else what is decoded so far, and the real length
/// once all of it is.
pub fn track_length(known: Option<Duration>, decoded: Duration, finished: bool) -> Duration {
    match known {
        _ if finished => decoded,
        Some(known) => known.max(decoded),
        None => decoded,
    }
}

/// Where a track starts playing at `fraction` of its length (from the
/// start without one), or `None` while that is not known or too little is
/// decoded there yet.
pub fn start_position(
    fraction: Option<f32>,
    known: Option<Duration>,
    decoded: Duration,
    finished: bool,
) -> Option<Duration> {
    let start = match fraction {
        None => Duration::ZERO,
        Some(fraction) if finished => at_fraction(fraction, decoded),
        Some(fraction) => at_fraction(fraction, known?),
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
    fn bars_average_the_waveform() {
        assert_eq!(waveform_bars(&[], 3), [0.15, 0.15, 0.15]);
        assert!(waveform_bars(&[1], 0).is_empty());
        let bars = waveform_bars(&[0, 1024, 512, 512], 2);
        assert_eq!(bars, [0.5, 0.5]);
        // Fewer values than bars: each value is stretched over several bars.
        let stretched = waveform_bars(&[1024], 4);
        assert_eq!(stretched, [1., 1., 1., 1.]);
        // Silence still draws a stub.
        assert_eq!(waveform_bars(&[0, 0], 2), [0.08, 0.08]);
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
        assert_eq!(track_length(Some(s(30)), s(2), false), s(30));
        assert_eq!(track_length(None, s(2), false), s(2));
        // The message can be wrong; the sound decides once decoded.
        assert_eq!(track_length(Some(s(30)), s(29), true), s(29));
        assert_eq!(track_length(Some(s(30)), s(31), false), s(31));
    }

    #[test]
    fn a_track_starts_once_some_sound_is_there() {
        let ms = Duration::from_millis;
        assert_eq!(start_position(None, None, ms(100), false), None);
        assert_eq!(start_position(None, None, ms(500), false), Some(ms(0)));
        assert_eq!(start_position(None, None, ms(100), true), Some(ms(0)));
        // Starting halfway needs the length and sound up to there.
        assert_eq!(start_position(Some(0.5), None, ms(9000), false), None);
        assert_eq!(
            start_position(Some(0.5), Some(ms(10_000)), ms(5200), false),
            None
        );
        assert_eq!(
            start_position(Some(0.5), Some(ms(10_000)), ms(5500), false),
            Some(ms(5000))
        );
        assert_eq!(
            start_position(Some(0.5), None, ms(8000), true),
            Some(ms(4000))
        );
    }
}
