//! Voice messages: an `m.audio` event marked with `org.matrix.msc3245.voice`
//! and carrying `org.matrix.msc1767.audio` (duration and waveform), the shape
//! Element and the previous client send and play.
//!
//! The recording itself happens on the desktop side (`diddy-audio`); this
//! module only turns a finished clip into a message. matrix-sdk builds the
//! voice fields itself from [`AttachmentInfo::Voice`], so what is left here is
//! normalising the waveform and naming the file, as pure functions.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use matrix_sdk::attachment::{AttachmentInfo, BaseAudioInfo};
use matrix_sdk::ruma::{EventId, RoomId, UInt};
use matrix_sdk_ui::timeline::{AttachmentConfig, AttachmentSource};

use crate::media_message::{MediaKind, check_upload_size, kind_for_mime};
use crate::service::{Core, CoreFuture};

/// Largest waveform value (MSC1767 amplitudes run from 0 to 1024).
pub const WAVEFORM_MAX: u16 = 1024;
/// Bars a recorded waveform is averaged into, as the previous client does.
pub const WAVEFORM_BINS: usize = 64;
/// Longest waveform sent; longer ones are averaged down to this.
pub const MAX_WAVEFORM_LENGTH: usize = 256;
/// Recordings shorter than this are a slip of the finger, not a message.
pub const VOICE_MIN_MS: u64 = 500;
/// Recording stops at this length (15 minutes, like the previous client).
pub const VOICE_MAX_MS: u64 = 15 * 60 * 1000;

/// What a received voice message adds to an audio message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceDetails {
    /// Amplitudes (0..=1024), at most [`MAX_WAVEFORM_LENGTH`]; empty if the
    /// sender gave none.
    pub waveform: Vec<u16>,
}

/// The voice details of an audio message, or `None` for a plain audio file.
/// The fields come from the network, so the waveform is cut and clamped.
pub fn voice_details(
    is_voice: bool,
    audio: Option<&matrix_sdk::ruma::events::room::message::UnstableAudioDetailsContentBlock>,
) -> Option<VoiceDetails> {
    if !is_voice {
        return None;
    }
    let waveform = audio
        .map(|audio| {
            audio
                .waveform
                .iter()
                .take(MAX_WAVEFORM_LENGTH)
                .map(|amplitude| {
                    u16::try_from(u64::from(amplitude.get()))
                        .map_or(WAVEFORM_MAX, |v| v.min(WAVEFORM_MAX))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(VoiceDetails { waveform })
}

/// A recorded voice message, ready to upload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceClip {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub duration_ms: u64,
    /// Amplitude samples (0..=1024) for the waveform.
    pub waveform: Vec<u16>,
}

/// Averages loudness levels (0..1, one per short window of the recording)
/// into `bins` values 0..=1024, the loudest bin at 1024. Same rule as the
/// previous client, so both draw a recording alike.
pub fn waveform_from_levels(levels: &[f32], bins: usize) -> Vec<u16> {
    if levels.is_empty() || bins == 0 {
        return Vec::new();
    }
    let clean: Vec<f32> = levels
        .iter()
        .map(|l| {
            if l.is_finite() {
                l.clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .collect();
    let averaged = average_bins(&clean, bins);
    let peak = averaged.iter().copied().fold(0.0f32, f32::max);
    if peak <= 0.0 {
        return vec![0; averaged.len()];
    }
    averaged
        .iter()
        .map(|v| (v / peak * f32::from(WAVEFORM_MAX)).round() as u16)
        .collect()
}

/// `values` averaged into `bins` consecutive groups; fewer values than bins
/// repeat, like stretching a short recording over the full width.
fn average_bins(values: &[f32], bins: usize) -> Vec<f32> {
    let len = values.len();
    (0..bins)
        .map(|i| {
            let from = (i * len / bins).min(len - 1);
            let to = ((i + 1) * len / bins).max(from + 1).min(len);
            let part = &values[from..to];
            part.iter().sum::<f32>() / part.len() as f32
        })
        .collect()
}

/// The waveform as matrix-sdk wants it: values clamped to 1024, at most
/// [`MAX_WAVEFORM_LENGTH`] of them, scaled to 0..1. The SDK scales back to
/// 0..=1024 when it writes the event; the scale is a power of two, so the
/// values arrive unchanged.
pub fn sdk_waveform(waveform: &[u16]) -> Vec<f32> {
    let clamped: Vec<f32> = waveform
        .iter()
        .map(|v| f32::from((*v).min(WAVEFORM_MAX)))
        .collect();
    let fitted = if clamped.len() > MAX_WAVEFORM_LENGTH {
        average_bins(&clamped, MAX_WAVEFORM_LENGTH)
            .into_iter()
            .map(f32::round)
            .collect()
    } else {
        clamped
    };
    fitted
        .into_iter()
        .map(|v| v / f32::from(WAVEFORM_MAX))
        .collect()
}

/// The file extension for a recording's MIME type.
pub fn extension_for_mime(mime: &str) -> &'static str {
    let essence = mime.split(';').next().unwrap_or(mime).trim();
    match essence.to_ascii_lowercase().as_str() {
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/webm" => "webm",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/mpeg" => "mp3",
        _ => "audio",
    }
}

/// `Voice message 2026-12-10-14-03-59.ogg`: the previous client's file name,
/// with the UTC time of `unix_seconds`.
pub fn voice_filename(mime: &str, unix_seconds: u64) -> String {
    let days = (unix_seconds / 86_400) as i64;
    let secs = unix_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "Voice message {year:04}-{month:02}-{day:02}-{:02}-{:02}-{:02}.{}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        extension_for_mime(mime)
    )
}

/// Year, month and day of a count of days since 1970-01-01 (proleptic
/// Gregorian; Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Rejects clips that cannot be a voice message. The texts are shown to the user.
pub fn check_clip(clip: &VoiceClip) -> Result<()> {
    if clip.bytes.is_empty() {
        bail!("The recording is empty.");
    }
    if kind_for_mime(&clip.mime_type) != MediaKind::Audio {
        bail!("The recording is not audio ({}).", clip.mime_type);
    }
    if clip.duration_ms < VOICE_MIN_MS {
        bail!("The recording is too short.");
    }
    Ok(())
}

/// The attachment metadata matrix-sdk turns into the voice message fields.
pub fn voice_info(clip: &VoiceClip) -> AttachmentInfo {
    AttachmentInfo::Voice(BaseAudioInfo {
        duration: Some(Duration::from_millis(clip.duration_ms)),
        size: UInt::new(clip.bytes.len() as u64),
        waveform: Some(sdk_waveform(&clip.waveform)),
    })
}

impl Core {
    /// Uploads a recorded clip and sends it as a voice message, encrypted in
    /// encrypted rooms and as a reply to `reply_to` if given. Like other
    /// attachments it shows up as a local echo with upload progress.
    pub fn send_voice_message(
        &self,
        room_id: String,
        clip: VoiceClip,
        reply_to: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            let in_reply_to = reply_to.map(EventId::parse).transpose()?;
            check_clip(&clip)?;
            let max = core.max_upload_size().await.ok().flatten();
            check_upload_size(clip.bytes.len() as u64, max)?;
            let mime: mime::Mime = clip
                .mime_type
                .parse()
                .context("the recording has an invalid MIME type")?;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let filename = voice_filename(&clip.mime_type, now);
            let config = AttachmentConfig {
                info: Some(voice_info(&clip)),
                in_reply_to,
                ..Default::default()
            };
            let (timeline, _) = core.timeline_for(&room_id).await?;
            timeline
                .send_attachment(
                    AttachmentSource::Data {
                        bytes: clip.bytes,
                        filename,
                    },
                    mime,
                    config,
                )
                .use_send_queue()
                .await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> VoiceClip {
        VoiceClip {
            bytes: vec![1, 2, 3],
            mime_type: "audio/ogg".into(),
            duration_ms: 2_500,
            waveform: vec![0, 512, 1024],
        }
    }

    #[test]
    fn waveform_is_normalised_to_the_loudest_bin() {
        let levels = [0.1, 0.1, 0.2, 0.2, 0.4, 0.4, 0.0, 0.0];
        assert_eq!(waveform_from_levels(&levels, 4), vec![256, 512, 1024, 0]);
    }

    #[test]
    fn waveform_of_silence_and_garbage_is_flat() {
        assert_eq!(waveform_from_levels(&[0.0, -1.0, f32::NAN], 3), vec![0; 3]);
        assert!(waveform_from_levels(&[], 64).is_empty());
        assert!(waveform_from_levels(&[0.5], 0).is_empty());
    }

    #[test]
    fn short_recordings_stretch_over_all_bins() {
        let waveform = waveform_from_levels(&[0.5, 1.0], 4);
        assert_eq!(waveform, vec![512, 512, 1024, 1024]);
    }

    #[test]
    fn levels_above_one_are_clamped() {
        assert_eq!(waveform_from_levels(&[2.0, 0.5], 2), vec![1024, 512]);
    }

    #[test]
    fn sdk_waveform_round_trips_through_the_sdk_scale() {
        let waveform = vec![0, 1, 333, 1023, 1024, 4000];
        let scaled = sdk_waveform(&waveform);
        // The SDK writes `(v * 1024) as u16`.
        let back: Vec<u16> = scaled.iter().map(|v| (v * 1024.0) as u16).collect();
        assert_eq!(back, vec![0, 1, 333, 1023, 1024, 1024]);
        assert!(scaled.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn long_waveforms_are_averaged_to_the_msc_length() {
        let waveform: Vec<u16> = (0..1000).map(|i| (i % 2) * 1024).collect();
        let scaled = sdk_waveform(&waveform);
        assert_eq!(scaled.len(), MAX_WAVEFORM_LENGTH);
        assert!(scaled.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn file_names_follow_the_previous_client() {
        // 2026-12-10 14:03:59 UTC
        assert_eq!(
            voice_filename("audio/ogg; codecs=opus", 1_796_911_439),
            "Voice message 2026-12-10-14-03-59.ogg"
        );
        assert_eq!(
            voice_filename("audio/wav", 0),
            "Voice message 1970-01-01-00-00-00.wav"
        );
        assert_eq!(
            voice_filename("audio/x-unknown", 951_782_400),
            "Voice message 2000-02-29-00-00-00.audio"
        );
    }

    #[test]
    fn clips_are_checked_before_upload() {
        assert!(check_clip(&clip()).is_ok());
        let empty = VoiceClip {
            bytes: Vec::new(),
            ..clip()
        };
        assert_eq!(
            check_clip(&empty).unwrap_err().to_string(),
            "The recording is empty."
        );
        let short = VoiceClip {
            duration_ms: 100,
            ..clip()
        };
        assert_eq!(
            check_clip(&short).unwrap_err().to_string(),
            "The recording is too short."
        );
        let text = VoiceClip {
            mime_type: "text/plain".into(),
            ..clip()
        };
        assert!(check_clip(&text).is_err());
    }

    #[test]
    fn voice_info_marks_the_attachment_as_voice() {
        let AttachmentInfo::Voice(info) = voice_info(&clip()) else {
            panic!("not a voice attachment");
        };
        assert_eq!(info.duration, Some(Duration::from_millis(2_500)));
        assert_eq!(info.size, UInt::new(3));
        assert_eq!(info.waveform, Some(vec![0.0, 0.5, 1.0]));
    }

    #[test]
    fn received_voice_messages_keep_a_clamped_waveform() {
        use matrix_sdk::ruma::events::room::message::{
            UnstableAmplitude, UnstableAudioDetailsContentBlock,
        };
        let amplitudes = (0..300).map(|i| UnstableAmplitude::new(if i == 1 { 60_000 } else { 10 }));
        let audio =
            UnstableAudioDetailsContentBlock::new(Duration::from_secs(3), amplitudes.collect());
        let voice = voice_details(true, Some(&audio)).expect("a voice message");
        assert_eq!(voice.waveform.len(), MAX_WAVEFORM_LENGTH);
        assert_eq!(voice.waveform[1], WAVEFORM_MAX);
        assert_eq!(voice.waveform[0], 10);
        // Without the flag it is a plain audio file, whatever else is there.
        assert_eq!(voice_details(false, Some(&audio)), None);
        // A voice message without details still plays.
        assert_eq!(voice_details(true, None), Some(VoiceDetails::default()));
    }
}
