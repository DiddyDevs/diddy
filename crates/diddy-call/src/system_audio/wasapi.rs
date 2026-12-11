//! System sound on Windows 10 version 2004 and later: the WASAPI process
//! loopback client, which records everything Windows plays except one process
//! tree, here Diddy's (the Windows helper of the previous client).

// The process loopback client is only reachable through COM calls, which the
// `windows` crate offers as `unsafe`.
#![allow(unsafe_code)]

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};
use tracing::warn;
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IAgileObject, IAgileObject_Impl,
};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface as _, Ref, implement};

use super::native::Output;
use crate::pcm::{SAMPLE_RATE, i16_to_f32};

const CHANNELS: u16 = super::CHANNELS as u16;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
/// The engine's buffer, in units of 100 ns: 20 ms.
const BUFFER_DURATION: i64 = 200_000;

/// The real build number of Windows (`GetVersionEx` answers what the
/// manifest claims).
pub(super) fn build_number() -> u32 {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a valid, correctly sized structure to write into.
    if unsafe { RtlGetVersion(&mut info) }.is_ok() {
        info.dwBuildNumber
    } else {
        0
    }
}

/// Captures until `stop`, handing the sound to `output`.
pub(super) fn run(output: &mut Output, stop: &AtomicBool, ready: &mut dyn FnMut()) -> Result<()> {
    // Declared first, so it is dropped after every COM object.
    let _com = Com::initialize()?;
    let (client, sample) = open(std::process::id())?;
    let event = Event::new()?;
    // SAFETY: the event handle outlives the client.
    unsafe { client.SetEventHandle(event.0) }.context("SetEventHandle failed")?;
    // SAFETY: the client is initialised.
    let packets: IAudioCaptureClient =
        unsafe { client.GetService() }.context("no capture service")?;
    // SAFETY: the client is initialised and has its event handle.
    unsafe { client.Start() }.context("could not start recording")?;
    ready();
    let result = record(&packets, sample, &event, output, stop);
    // SAFETY: the client was started.
    let _ = unsafe { client.Stop() };
    result
}

fn record(
    packets: &IAudioCaptureClient,
    sample: Sample,
    event: &Event,
    output: &mut Output,
    stop: &AtomicBool,
) -> Result<()> {
    let mut samples = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        // SAFETY: the handle is open while `event` lives.
        let woke = unsafe { WaitForSingleObject(event.0, 100) };
        if woke == WAIT_TIMEOUT {
            // Nothing plays: process loopback delivers no packets then.
            continue;
        }
        if woke != WAIT_OBJECT_0 {
            bail!("waiting for audio failed");
        }
        loop {
            // SAFETY: the capture client is valid.
            if unsafe { packets.GetNextPacketSize() }.context("the recording stopped")? == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0_u32;
            let mut flags = 0_u32;
            // SAFETY: all three are valid places to write to.
            unsafe { packets.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }
                .context("the recording stopped")?;
            let count = frames as usize * usize::from(CHANNELS);
            samples.clear();
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                samples.resize(count, 0.);
            } else {
                match sample {
                    // SAFETY: the buffer holds `frames` frames of the format
                    // the client was initialised with, until `ReleaseBuffer`.
                    Sample::Float => samples.extend_from_slice(unsafe {
                        std::slice::from_raw_parts(data.cast::<f32>(), count)
                    }),
                    Sample::Int16 => samples.extend(
                        // SAFETY: as above.
                        unsafe { std::slice::from_raw_parts(data.cast::<i16>(), count) }
                            .iter()
                            .map(|&s| i16_to_f32(s)),
                    ),
                }
            }
            // SAFETY: releases exactly the buffer just taken.
            unsafe { packets.ReleaseBuffer(frames) }.context("the recording stopped")?;
            if !output.push(&samples, SAMPLE_RATE) {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// COM on this thread, for as long as this lives.
struct Com;

impl Com {
    fn initialize() -> Result<Self> {
        // SAFETY: balanced by `CoUninitialize` in `drop`, on the same thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .context("could not initialise COM")?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: only made after a successful `CoInitializeEx`.
        unsafe { CoUninitialize() };
    }
}

/// An event handle, closed when dropped.
struct Event(HANDLE);

impl Event {
    fn new() -> Result<Self> {
        // SAFETY: an unnamed auto-reset event with default security.
        unsafe { CreateEventW(None, false, false, None) }
            .map(Self)
            .context("could not create an event")
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Signals the event once Windows has made the audio client. Agile: Windows
/// may call it on any thread.
#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Completion(HANDLE);

impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        // SAFETY: the activation waits on this handle before closing it.
        unsafe { SetEvent(self.0) }
    }
}

impl IAgileObject_Impl for Completion_Impl {}

/// An audio client for everything except `process` and its children.
fn activate(process: u32) -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: process,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // The parameters travel as a blob variant. It only borrows them, so it
    // must never be cleared.
    let blob = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw mut params).cast(),
                    },
                },
                ..Default::default()
            }),
        },
    });
    let done = Event::new()?;
    let handler: IActivateAudioInterfaceCompletionHandler = Completion(done.0).into();
    // SAFETY: `blob` and what it points to live until the call has returned,
    // which is when Windows has read them.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*blob),
            &handler,
        )
    }
    .context("could not ask for the system sound")?;
    // SAFETY: `done` is open.
    if unsafe { WaitForSingleObject(done.0, 10_000) } != WAIT_OBJECT_0 {
        bail!("the Windows audio service did not answer");
    }
    let mut result = HRESULT(0);
    let mut client: Option<IUnknown> = None;
    // SAFETY: the operation has completed and both are valid to write to.
    unsafe { operation.GetActivateResult(&mut result, &mut client) }
        .context("no result for the system sound")?;
    result.ok().context("Windows refused the system sound")?;
    client
        .ok_or_else(|| anyhow!("Windows returned no audio client"))?
        .cast::<IAudioClient>()
        .context("Windows returned no audio client")
}

#[derive(Clone, Copy)]
enum Sample {
    Float,
    Int16,
}

fn wave_format(tag: u16, bits: u16) -> WAVEFORMATEX {
    let align = CHANNELS * bits / 8;
    WAVEFORMATEX {
        wFormatTag: tag,
        nChannels: CHANNELS,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * u32::from(align),
        nBlockAlign: align,
        wBitsPerSample: bits,
        cbSize: 0,
    }
}

/// Process loopback has no format of its own: ask for float at 48 kHz, or
/// else 16 bit.
fn open(process: u32) -> Result<(IAudioClient, Sample)> {
    let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
        | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    let mut last = anyhow!("no audio format to try");
    for (sample, format) in [
        (Sample::Float, wave_format(WAVE_FORMAT_IEEE_FLOAT, 32)),
        (Sample::Int16, wave_format(WAVE_FORMAT_PCM, 16)),
    ] {
        // A client whose `Initialize` failed is not used again.
        let client = activate(process)?;
        // SAFETY: `format` is a complete wave format.
        let initialized = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                BUFFER_DURATION,
                0,
                &format,
                None,
            )
        };
        match initialized {
            Ok(()) => return Ok((client, sample)),
            Err(err) => {
                warn!("an audio format was refused: {err}");
                last = anyhow!(err).context("could not record the system sound");
            }
        }
    }
    Err(last)
}
