//! AudioWorklet supplies mono samples. Encode incrementally with the same
//! Ogg/Opus writer as the native recorder. The handle can move through GPUI;
//! JS values stay on the one browser thread.
use crate::{
    AudioFailure,
    voice_encode::{LevelMeter, MIME_TYPE, OggOpusStream, SAMPLE_RATE},
};
use anyhow::{Context, Result};
use std::{cell::RefCell, collections::HashMap, time::Duration};
use wasm_bindgen::prelude::*;
/// A finished recording.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceRecording {
    /// An Ogg/Opus file.
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub duration: Duration,
    /// Loudness, 0..1, one value per 100 ms.
    pub levels: Vec<f32>,
}

/// Why the microphone was closed before the user sent or discarded the
/// recording. What was recorded until then is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The longest recording is reached.
    Limit,
    /// The microphone failed, with what the system said.
    Microphone(String),
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch,js_name=diddyRecord)]
    fn start_recording(
        device: Option<&str>,
        rate: u32,
        callback: &Closure<dyn Fn(Vec<f32>, bool) -> bool>,
    ) -> Result<u32, JsValue>;
    #[wasm_bindgen(js_name=diddyStopRecording)]
    fn release(id: u32);
    #[wasm_bindgen(js_name=diddyStopRecording)]
    async fn stop_recording(id: u32, flush: bool);
}
struct Recording {
    encoder: OggOpusStream,
    meter: LevelMeter,
    levels: Vec<f32>,
    stopped: Option<Stopped>,
    failed: bool,
    _callback: Closure<dyn Fn(Vec<f32>, bool) -> bool>,
}
thread_local! {
    static ACTIVE:RefCell<HashMap<u32,Recording>>=RefCell::default();
}
pub struct VoiceRecorder(u32);
impl VoiceRecorder {
    pub fn start(device: Option<&str>, max: Duration) -> Result<Self> {
        let encoder = OggOpusStream::new()?;
        let limit = (max.as_secs_f64() * f64::from(SAMPLE_RATE)) as u64;
        let key = std::rc::Rc::new(std::cell::Cell::new(0));
        let id = key.clone();
        let callback = Closure::new(move |mut samples: Vec<f32>, failed: bool| {
            ACTIVE.with_borrow_mut(|active| {
                let Some(rec) = active.get_mut(&id.get()) else {
                    return false;
                };
                if failed {
                    rec.stopped = Some(Stopped::Microphone("Microphone unavailable".into()));
                    return false;
                }
                samples.truncate(limit.saturating_sub(rec.encoder.samples()) as usize);
                rec.meter.push(&samples, &mut rec.levels);
                if rec.encoder.push(&samples).is_err() {
                    rec.failed = true;
                    rec.stopped = Some(Stopped::Microphone("Recording failed".into()));
                } else if rec.encoder.samples() >= limit {
                    rec.stopped = Some(Stopped::Limit);
                }
                rec.stopped.is_none()
            })
        });
        let id = start_recording(device, SAMPLE_RATE, &callback)
            .map_err(|_| AudioFailure::NoMicrophone)?;
        key.set(id);
        ACTIVE.with_borrow_mut(|active| {
            active.insert(
                id,
                Recording {
                    encoder,
                    meter: Default::default(),
                    levels: vec![],
                    stopped: None,
                    failed: false,
                    _callback: callback,
                },
            )
        });
        Ok(Self(id))
    }
    pub fn elapsed(&self) -> Duration {
        ACTIVE.with_borrow(|a| {
            Duration::from_millis(a[&self.0].encoder.samples() * 1000 / u64::from(SAMPLE_RATE))
        })
    }
    pub fn stopped(&self) -> Option<Stopped> {
        ACTIVE.with_borrow(|a| a[&self.0].stopped.clone())
    }
    pub fn recent_levels(&self, count: usize) -> Vec<f32> {
        ACTIVE.with_borrow(|a| {
            let levels = &a[&self.0].levels;
            levels[levels.len().saturating_sub(count)..].to_vec()
        })
    }
    pub async fn stop(self) -> Result<VoiceRecording> {
        stop_recording(self.0, true).await;
        let duration = self.elapsed();
        let recording = ACTIVE
            .with_borrow_mut(|a| a.remove(&self.0))
            .context(AudioFailure::RecordingFailed)?;
        if recording.failed || duration.is_zero() {
            anyhow::bail!(AudioFailure::RecordingFailed)
        }
        Ok(VoiceRecording {
            bytes: recording.encoder.finish()?,
            duration,
            mime_type: MIME_TYPE.into(),
            levels: recording.levels,
        })
    }
}
impl Drop for VoiceRecorder {
    fn drop(&mut self) {
        release(self.0);
        ACTIVE.with_borrow_mut(|a| a.remove(&self.0));
    }
}
