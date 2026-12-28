use std::f32::consts::TAU;

use rodio::buffer::SamplesBuffer;

use crate::AppSound;
use crate::decode::PcmClip;

#[cfg(test)]
pub(crate) const SOUNDS: [AppSound; 23] = [
    AppSound::Message,
    AppSound::Mention,
    AppSound::Notification,
    AppSound::CallRinging,
    AppSound::CallJoin,
    AppSound::CallLeave,
    AppSound::Mute,
    AppSound::Unmute,
    AppSound::Deafen,
    AppSound::Undeafen,
    AppSound::Invitation,
    AppSound::CallRingback,
    AppSound::CallDeclined,
    AppSound::ConnectionLost,
    AppSound::CameraOn,
    AppSound::CameraOff,
    AppSound::ScreenShareOn,
    AppSound::ScreenShareOff,
    AppSound::PushToTalkOn,
    AppSound::PushToTalkOff,
    AppSound::MicrophoneChanged,
    AppSound::ParticipantJoin,
    AppSound::ParticipantLeave,
];

const SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Copy)]
enum Wave {
    Sine,
    Triangle,
}

pub(crate) fn clip(sound: AppSound) -> PcmClip {
    PcmClip {
        sample_rate: SAMPLE_RATE,
        channels: 1,
        samples: synthesize(sound),
    }
}

pub(crate) fn buffer(sound: AppSound) -> SamplesBuffer {
    let (channels, rate) = crate::rodio_format(1, SAMPLE_RATE);
    SamplesBuffer::new(channels, rate, synthesize(sound))
}

fn synthesize(sound: AppSound) -> Vec<f32> {
    let (notes, note_ms, gap_ms, tail_ms, wave): (&[u8], _, _, _, _) = match sound {
        AppSound::Message => (&[76, 81], 75, 12, 0, Wave::Sine),
        AppSound::Mention => (&[79, 83, 86], 85, 10, 0, Wave::Triangle),
        AppSound::Notification => (&[81], 125, 0, 0, Wave::Sine),
        AppSound::CallRinging => (&[72, 76, 79], 145, 35, 1_150, Wave::Sine),
        AppSound::CallJoin => (&[64, 69], 95, 10, 0, Wave::Sine),
        AppSound::CallLeave => (&[69, 64], 95, 10, 0, Wave::Sine),
        AppSound::Mute => (&[72, 65], 55, 8, 0, Wave::Triangle),
        AppSound::Unmute => (&[65, 72], 55, 8, 0, Wave::Triangle),
        AppSound::Deafen => (&[71, 67, 60], 55, 8, 0, Wave::Triangle),
        AppSound::Undeafen => (&[60, 67, 71], 55, 8, 0, Wave::Triangle),
        AppSound::Invitation => (&[72, 79, 84], 70, 10, 0, Wave::Sine),
        AppSound::CallRingback => (&[69, 69], 400, 200, 2_400, Wave::Sine),
        AppSound::CallDeclined => (&[67, 62], 110, 20, 0, Wave::Sine),
        AppSound::ConnectionLost => (&[64, 60, 55], 130, 25, 0, Wave::Triangle),
        AppSound::CameraOn => (&[67, 74], 60, 8, 0, Wave::Sine),
        AppSound::CameraOff => (&[74, 67], 60, 8, 0, Wave::Sine),
        AppSound::ScreenShareOn => (&[62, 69, 74], 65, 8, 0, Wave::Sine),
        AppSound::ScreenShareOff => (&[74, 69, 62], 65, 8, 0, Wave::Sine),
        AppSound::PushToTalkOn => (&[84], 35, 0, 0, Wave::Triangle),
        AppSound::PushToTalkOff => (&[79], 35, 0, 0, Wave::Triangle),
        AppSound::MicrophoneChanged => (&[72, 76], 60, 8, 0, Wave::Sine),
        AppSound::ParticipantJoin => (&[67, 71], 70, 10, 0, Wave::Sine),
        AppSound::ParticipantLeave => (&[71, 67], 70, 10, 0, Wave::Sine),
    };

    let frames_per_ms = SAMPLE_RATE as usize / 1_000;
    let note_frames = note_ms * frames_per_ms;
    let gap_frames = gap_ms * frames_per_ms;
    let mut samples = Vec::new();
    for (index, note) in notes.iter().enumerate() {
        if index > 0 {
            samples.resize(samples.len() + gap_frames, 0.0);
        }
        let frequency = 440.0 * 2.0_f32.powf((f32::from(*note) - 69.0) / 12.0);
        for frame in 0..note_frames {
            let phase = frame as f32 * frequency / SAMPLE_RATE as f32;
            let tone = match wave {
                Wave::Sine => (phase * TAU).sin(),
                Wave::Triangle => 1.0 - 4.0 * (phase.fract() - 0.5).abs(),
            };
            let position = frame as f32 / (note_frames - 1) as f32;
            samples.push(0.28 * envelope(position) * tone);
        }
    }
    samples.resize(samples.len() + tail_ms * frames_per_ms, 0.0);
    samples
}

fn envelope(position: f32) -> f32 {
    match position {
        p if p < 0.08 => p / 0.08,
        p if p < 0.32 => 1.0 - 0.38 * (p - 0.08) / 0.24,
        p if p < 0.55 => 0.62,
        p => 0.62 * (1.0 - p) / 0.45,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_have_the_expected_length_and_no_clipping() {
        let durations_ms = [
            162, 275, 125, 1_655, 200, 200, 118, 118, 181, 181, 230, 3_400, 240, 440, 128, 128,
            211, 211, 35, 35, 128, 150, 150,
        ];
        for (sound, duration) in SOUNDS.into_iter().zip(durations_ms) {
            let samples = synthesize(sound);
            assert_eq!(samples.len(), duration * SAMPLE_RATE as usize / 1_000);
            assert!(samples.iter().all(|sample| sample.abs() <= 1.0));
            assert!(samples.iter().any(|sample| *sample != 0.0));
            assert_eq!(samples.first(), Some(&0.0));
            assert_eq!(samples.last(), Some(&0.0));
        }
    }

    #[test]
    fn release_fades_to_silence() {
        assert!(envelope(0.60) > envelope(0.90));
        assert!(envelope(0.90) > envelope(0.99));
        assert_eq!(envelope(1.0), 0.0);
    }
}
