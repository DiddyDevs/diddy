//! System sound on macOS 14.2 and later: a Core Audio process tap that records
//! everything except Diddy's own processes (`audio_tap.rs` of the previous
//! client).
//!
//! A private global stereo tap, a private aggregate device holding only that
//! tap, and an IOProc on the device. Property listeners notice new processes
//! of ours (excluded in the running tap) and a changed output device (tap and
//! aggregate are rebuilt). macOS asks for the "System Audio Recording"
//! permission (`NSAudioCaptureUsageDescription` in Info.plist).
//!
//! The two tap functions only exist from macOS 14.2, so they are looked up at
//! runtime: linking them would keep Diddy from starting on anything older.

// Core Audio is a C interface and the tap description an Objective-C class.
#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::{CStr, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{Message as _, msg_send, sel};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSProcessInfo, NSString};
use tracing::{debug, warn};

use super::native::Output;
use super::tap_rules::{self, OutputState, Settle};

type AudioObjectID = u32;
type OSStatus = i32;
type AudioDeviceIOProcID = *mut c_void;

#[repr(C)]
struct AudioObjectPropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[repr(C)]
struct AudioBuffer {
    number_channels: u32,
    data_byte_size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    number_buffers: u32,
    /// As many as `number_buffers`.
    buffers: [AudioBuffer; 1],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

type AudioDeviceIOProc = extern "C" fn(
    device: AudioObjectID,
    now: *const c_void,
    input: *const AudioBufferList,
    input_time: *const c_void,
    output: *mut AudioBufferList,
    output_time: *const c_void,
    client: *mut c_void,
) -> OSStatus;

type AudioObjectPropertyListenerProc = extern "C" fn(
    object: AudioObjectID,
    count: u32,
    addresses: *const AudioObjectPropertyAddress,
    client: *mut c_void,
) -> OSStatus;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> OSStatus;
    fn AudioObjectGetPropertyData(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> OSStatus;
    fn AudioObjectSetPropertyData(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> OSStatus;
    fn AudioObjectAddPropertyListener(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        listener: AudioObjectPropertyListenerProc,
        client: *mut c_void,
    ) -> OSStatus;
    fn AudioObjectRemovePropertyListener(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        listener: AudioObjectPropertyListenerProc,
        client: *mut c_void,
    ) -> OSStatus;
    fn AudioHardwareCreateAggregateDevice(
        description: *const c_void,
        device: *mut AudioObjectID,
    ) -> OSStatus;
    fn AudioHardwareDestroyAggregateDevice(device: AudioObjectID) -> OSStatus;
    fn AudioDeviceCreateIOProcID(
        device: AudioObjectID,
        io_proc: AudioDeviceIOProc,
        client: *mut c_void,
        id: *mut AudioDeviceIOProcID,
    ) -> OSStatus;
    fn AudioDeviceDestroyIOProcID(device: AudioObjectID, id: AudioDeviceIOProcID) -> OSStatus;
    fn AudioDeviceStart(device: AudioObjectID, id: AudioDeviceIOProcID) -> OSStatus;
    fn AudioDeviceStop(device: AudioObjectID, id: AudioDeviceIOProcID) -> OSStatus;
}

unsafe extern "C" {
    /// libproc: PIDs by filter. Returns the bytes written, or with a null
    /// buffer the bytes needed.
    fn proc_listpids(kind: u32, typeinfo: u32, buffer: *mut c_void, buffersize: i32) -> i32;
    /// The app macOS holds responsible for `pid`.
    fn responsibility_get_pid_responsible_for_pid(pid: i32) -> i32;
}

type CreateTap = unsafe extern "C" fn(*mut AnyObject, *mut AudioObjectID) -> OSStatus;
type DestroyTap = unsafe extern "C" fn(AudioObjectID) -> OSStatus;

/// The functions of macOS 14.2.
#[derive(Clone, Copy)]
struct TapApi {
    create: CreateTap,
    destroy: DestroyTap,
}

fn tap_api() -> Option<TapApi> {
    let find = |name: &CStr| {
        // SAFETY: looks a symbol up by a zero-terminated name.
        let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        (!symbol.is_null()).then_some(symbol)
    };
    let create = find(c"AudioHardwareCreateProcessTap")?;
    let destroy = find(c"AudioHardwareDestroyProcessTap")?;
    // SAFETY: these are the signatures of the two functions in CoreAudio's
    // `AudioHardwareTapping.h`.
    unsafe {
        Some(TapApi {
            create: std::mem::transmute::<*mut c_void, CreateTap>(create),
            destroy: std::mem::transmute::<*mut c_void, DestroyTap>(destroy),
        })
    }
}

/// Whether this macOS has process taps.
pub(super) fn supported() -> bool {
    let version = NSProcessInfo::processInfo().operatingSystemVersion();
    super::macos_has_taps(version.majorVersion as i64, version.minorVersion as i64)
        && tap_api().is_some()
}

const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const SYSTEM_OBJECT: AudioObjectID = 1;
const SCOPE_GLOBAL: u32 = fourcc(b"glob");
const ELEMENT_MAIN: u32 = 0;
const PROCESS_OBJECT_LIST: u32 = fourcc(b"prs#");
const PROCESS_PID: u32 = fourcc(b"ppid");
const DEFAULT_OUTPUT_DEVICE: u32 = fourcc(b"dOut");
const TAP_FORMAT: u32 = fourcc(b"tfmt");
const DEVICE_IS_ALIVE: u32 = fourcc(b"livn");
const NOMINAL_SAMPLE_RATE: u32 = fourcc(b"nsrt");
const TAP_DESCRIPTION: u32 = fourcc(b"tdsc");
const HARDWARE_RUN_LOOP: u32 = fourcc(b"rnlp");
/// libproc's `PROC_PPID_ONLY`: the children of a process.
const PROC_PPID_ONLY: u32 = 6;

fn address(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        selector,
        scope: SCOPE_GLOBAL,
        element: ELEMENT_MAIN,
    }
}

fn check(status: OSStatus, what: &str) -> Result<()> {
    if status != 0 {
        bail!("{what} failed ({status})");
    }
    Ok(())
}

/// Reads a property whose value is plain data.
fn property<T: Copy + Default>(id: AudioObjectID, selector: u32, what: &str) -> Result<T> {
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    // SAFETY: `value` has room for `size` bytes of a plain `T`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            &address(selector),
            0,
            ptr::null(),
            &mut size,
            (&raw mut value).cast(),
        )
    };
    check(status, what)?;
    Ok(value)
}

// Property listeners. Core Audio gets a number as client data, and the
// callback looks the handler up: a notification that races with the removal
// finds nothing, and never touches freed memory.

type Handler = Arc<dyn Fn(u32) + Send + Sync>;

static HANDLERS: Mutex<BTreeMap<usize, Handler>> = Mutex::new(BTreeMap::new());
static NEXT_HANDLER: AtomicUsize = AtomicUsize::new(1);

extern "C" fn property_listener(
    _object: AudioObjectID,
    count: u32,
    addresses: *const AudioObjectPropertyAddress,
    client: *mut c_void,
) -> OSStatus {
    if addresses.is_null() {
        return 0;
    }
    let handler = HANDLERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&(client as usize))
        .cloned();
    let Some(handler) = handler else { return 0 };
    // SAFETY: Core Audio passes `count` addresses.
    let addresses = unsafe { std::slice::from_raw_parts(addresses, count as usize) };
    for changed in addresses {
        handler(changed.selector);
    }
    0
}

/// Core Audio would deliver notifications on the main run loop, which should
/// not wait for it: let it use its own thread.
fn use_own_notification_thread() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let run_loop: *const c_void = ptr::null();
        // SAFETY: the property takes a `CFRunLoopRef`, and null means "your
        // own thread".
        let status = unsafe {
            AudioObjectSetPropertyData(
                SYSTEM_OBJECT,
                &address(HARDWARE_RUN_LOOP),
                0,
                ptr::null(),
                size_of::<*const c_void>() as u32,
                (&raw const run_loop).cast(),
            )
        };
        if status != 0 {
            debug!("setting up Core Audio's notification thread failed ({status})");
        }
    });
}

/// The listeners of one tap. Dropping it removes them.
struct Watch {
    id: usize,
    registered: Vec<(AudioObjectID, u32)>,
}

impl Watch {
    fn new(handler: Handler) -> Self {
        use_own_notification_thread();
        let id = NEXT_HANDLER.fetch_add(1, Ordering::SeqCst);
        HANDLERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, handler);
        Self {
            id,
            registered: Vec::new(),
        }
    }

    fn add(&mut self, object: AudioObjectID, selector: u32) -> Result<()> {
        // SAFETY: the client data is a number, not a pointer to anything.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                object,
                &address(selector),
                property_listener,
                self.id as *mut c_void,
            )
        };
        check(status, "adding a Core Audio listener")?;
        self.registered.push((object, selector));
        Ok(())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for (object, selector) in self.registered.drain(..) {
            // SAFETY: removes exactly what `add` registered.
            unsafe {
                AudioObjectRemovePropertyListener(
                    object,
                    &address(selector),
                    property_listener,
                    self.id as *mut c_void,
                );
            }
        }
        HANDLERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// The Core Audio objects of all processes that use audio.
fn process_objects() -> Result<Vec<AudioObjectID>> {
    let mut size = 0_u32;
    // SAFETY: only writes the size.
    check(
        unsafe {
            AudioObjectGetPropertyDataSize(
                SYSTEM_OBJECT,
                &address(PROCESS_OBJECT_LIST),
                0,
                ptr::null(),
                &mut size,
            )
        },
        "reading the process list",
    )?;
    let mut objects = vec![0; size as usize / size_of::<AudioObjectID>()];
    // SAFETY: `objects` has room for `size` bytes, and Core Audio writes no
    // more than that.
    check(
        unsafe {
            AudioObjectGetPropertyData(
                SYSTEM_OBJECT,
                &address(PROCESS_OBJECT_LIST),
                0,
                ptr::null(),
                &mut size,
                objects.as_mut_ptr().cast(),
            )
        },
        "reading the process list",
    )?;
    objects.truncate(size as usize / size_of::<AudioObjectID>());
    Ok(objects)
}

/// The direct children of `pid`.
fn child_pids(pid: i32) -> Vec<i32> {
    if pid <= 0 {
        return Vec::new();
    }
    // SAFETY: a null buffer asks for the size needed.
    let needed = unsafe { proc_listpids(PROC_PPID_ONLY, pid as u32, ptr::null_mut(), 0) };
    if needed <= 0 {
        return Vec::new();
    }
    // Some room for children that start between the two calls.
    let mut pids = vec![0_i32; needed as usize / size_of::<i32>() + 16];
    // SAFETY: the size passed is the size of the buffer.
    let written = unsafe {
        proc_listpids(
            PROC_PPID_ONLY,
            pid as u32,
            pids.as_mut_ptr().cast(),
            (pids.len() * size_of::<i32>()) as i32,
        )
    };
    pids.truncate(written.max(0) as usize / size_of::<i32>());
    pids.retain(|&pid| pid > 0);
    pids
}

/// The audio objects of Diddy's processes, sorted.
fn our_processes(diddy: i32) -> Result<Vec<AudioObjectID>> {
    let tree = tap_rules::descendants(diddy, child_pids);
    let mut ours: Vec<AudioObjectID> = process_objects()?
        .into_iter()
        .filter(|&object| {
            let Ok(pid) = property::<i32>(object, PROCESS_PID, "reading a process id") else {
                return false;
            };
            // SAFETY: takes any PID.
            let responsible = unsafe { responsibility_get_pid_responsible_for_pid(pid) };
            tap_rules::is_ours(pid, responsible, diddy, &tree)
        })
        .collect();
    ours.sort_unstable();
    Ok(ours)
}

fn current_output(tap: AudioObjectID) -> Option<OutputState> {
    let device: AudioObjectID =
        property(SYSTEM_OBJECT, DEFAULT_OUTPUT_DEVICE, "the default output").ok()?;
    let device_rate: f64 = property(device, NOMINAL_SAMPLE_RATE, "the output rate").ok()?;
    let format: AudioStreamBasicDescription = property(tap, TAP_FORMAT, "the tap's format").ok()?;
    Some(OutputState {
        device,
        device_rate,
        tap_rate: format.sample_rate,
    })
}

/// Set by the listeners, taken by the capture loop.
#[derive(Default)]
struct Changes {
    /// A new or restarted process of ours may need excluding.
    processes: AtomicBool,
    /// The output device, its rate or the tap's format changed.
    output: AtomicBool,
}

extern "C" fn io_proc(
    _device: AudioObjectID,
    _now: *const c_void,
    input: *const AudioBufferList,
    _input_time: *const c_void,
    _output: *mut AudioBufferList,
    _output_time: *const c_void,
    client: *mut c_void,
) -> OSStatus {
    if input.is_null() || client.is_null() {
        return 0;
    }
    // SAFETY: the client data is the sender `Tap::start` boxed, freed only
    // after the IOProc is gone.
    let sender = unsafe { &*client.cast::<SyncSender<Vec<f32>>>() };
    // SAFETY: the list holds `number_buffers` buffers one after another; the
    // Rust type only names the first, so go through raw pointers.
    let buffers = unsafe {
        let count = (&raw const (*input).number_buffers).read() as usize;
        std::slice::from_raw_parts((&raw const (*input).buffers).cast::<AudioBuffer>(), count)
    };
    let channels: Vec<(u32, &[f32])> = buffers
        .iter()
        .map(|buffer| {
            let samples: &[f32] = if buffer.data.is_null() {
                &[]
            } else {
                // SAFETY: a tap delivers 32 bit floats.
                unsafe {
                    std::slice::from_raw_parts(
                        buffer.data.cast::<f32>(),
                        buffer.data_byte_size as usize / size_of::<f32>(),
                    )
                }
            };
            (buffer.number_channels, samples)
        })
        .collect();
    // Never block the real-time thread: a full queue drops the chunk.
    let _ = sender.try_send(tap_rules::to_stereo(&channels));
    0
}

/// A running tap. Dropping it destroys tap and aggregate device; macOS shows
/// its recording indicator for as long as the tap exists.
struct Tap {
    api: TapApi,
    /// Kept to change the excluded processes of the running tap.
    description: Retained<AnyObject>,
    tap: AudioObjectID,
    /// The aggregate device, 0 until made.
    device: AudioObjectID,
    /// Null until made.
    io_proc: AudioDeviceIOProcID,
    /// What the IOProc sends into, null until made.
    sender: *mut SyncSender<Vec<f32>>,
    watch: Option<Watch>,
    changes: Arc<Changes>,
    excluded: Vec<AudioObjectID>,
    output: OutputState,
}

impl Tap {
    /// Starts recording everything except `diddy` and its helpers.
    fn start(sender: &SyncSender<Vec<f32>>, diddy: i32) -> Result<Self> {
        let api = tap_api().context("Sharing the system sound needs macOS 14.2 or later.")?;
        let class = AnyClass::get(c"CATapDescription")
            .context("Sharing the system sound needs macOS 14.2 or later.")?;
        let excluded = our_processes(diddy)?;
        let list = number_array(&excluded);
        // SAFETY: `initStereoGlobalTapButExcludeProcesses:` takes an array of
        // numbers, and may return nil.
        let description: Option<Retained<AnyObject>> = unsafe {
            let allocated: Allocated<AnyObject> = msg_send![class, alloc];
            msg_send![allocated, initStereoGlobalTapButExcludeProcesses: &*list]
        };
        let description = description.context("could not describe the audio tap")?;
        // An unknown selector raises an Objective-C exception, which would end
        // the app, so every setter is checked first.
        let responds = |selector: Sel| description.class().responds_to(selector);
        if responds(sel!(setPrivate:)) {
            // SAFETY: takes a BOOL.
            let _: () = unsafe { msg_send![&*description, setPrivate: true] };
        }
        if responds(sel!(setName:)) {
            let name = NSString::from_str("Diddy screen share audio");
            // SAFETY: takes a string.
            let _: () = unsafe { msg_send![&*description, setName: &*name] };
        }
        if !responds(sel!(UUID)) {
            bail!("the audio tap has no identifier");
        }
        // SAFETY: `UUID` returns an NSUUID, whose `UUIDString` is a string.
        let uid: Option<Retained<NSString>> = unsafe {
            let uuid: Option<Retained<AnyObject>> = msg_send![&*description, UUID];
            match uuid {
                Some(uuid) => msg_send![&*uuid, UUIDString],
                None => None,
            }
        };
        let uid = uid.context("the audio tap has no identifier")?;

        let mut tap = 0;
        // SAFETY: a valid tap description and a place for the tap's ID.
        check(
            unsafe { (api.create)(Retained::as_ptr(&description).cast_mut(), &mut tap) },
            "creating the audio tap",
        )?;
        // From here on `Drop` cleans up whatever has been made.
        let mut this = Self {
            api,
            description,
            tap,
            device: 0,
            io_proc: ptr::null_mut(),
            sender: ptr::null_mut(),
            watch: None,
            changes: Arc::new(Changes::default()),
            excluded,
            output: OutputState {
                device: 0,
                device_rate: 0.,
                tap_rate: 0.,
            },
        };
        let format: AudioStreamBasicDescription = property(tap, TAP_FORMAT, "the tap's format")?;
        let output_device: AudioObjectID =
            property(SYSTEM_OBJECT, DEFAULT_OUTPUT_DEVICE, "the default output")?;
        this.output = OutputState {
            device: output_device,
            device_rate: property(output_device, NOMINAL_SAMPLE_RATE, "the output rate")
                .unwrap_or(0.),
            tap_rate: format.sample_rate,
        };
        this.device = create_aggregate(&uid)?;
        this.sender = Box::into_raw(Box::new(sender.clone()));
        // SAFETY: the sender stays alive until the IOProc is destroyed.
        check(
            unsafe {
                AudioDeviceCreateIOProcID(
                    this.device,
                    io_proc,
                    this.sender.cast(),
                    &mut this.io_proc,
                )
            },
            "creating the audio callback",
        )?;
        this.watch = Some(watch(&this.changes, tap, output_device)?);
        // Anything that changed before the listeners ran is flagged by hand.
        if tap_rules::output_moved(this.output, current_output(tap)) {
            this.changes.output.store(true, Ordering::SeqCst);
        }
        if our_processes(diddy).ok().as_ref() != Some(&this.excluded) {
            this.changes.processes.store(true, Ordering::SeqCst);
        }
        // SAFETY: the device and its IOProc exist.
        check(
            unsafe { AudioDeviceStart(this.device, this.io_proc) },
            "starting the audio tap",
        )?;
        Ok(this)
    }

    fn sample_rate(&self) -> u32 {
        self.output.tap_rate.round() as u32
    }

    fn output_moved(&self) -> bool {
        tap_rules::output_moved(self.output, current_output(self.tap))
    }

    /// Excludes processes of ours that started audio after the tap was made.
    /// An error means the running tap cannot be changed.
    fn update_exclusions(&mut self, diddy: i32) -> Result<()> {
        let ours = our_processes(diddy)?;
        if ours == self.excluded {
            return Ok(());
        }
        if !self.description.class().responds_to(sel!(setProcesses:)) {
            return Err(anyhow!("the audio tap cannot change its processes"));
        }
        let list = number_array(&ours);
        // SAFETY: takes an array of numbers.
        let _: () = unsafe { msg_send![&*self.description, setProcesses: &*list] };
        let description = Retained::as_ptr(&self.description);
        // SAFETY: the property takes a pointer to the tap description.
        check(
            unsafe {
                AudioObjectSetPropertyData(
                    self.tap,
                    &address(TAP_DESCRIPTION),
                    0,
                    ptr::null(),
                    size_of::<*const AnyObject>() as u32,
                    (&raw const description).cast(),
                )
            },
            "updating the audio tap",
        )?;
        self.excluded = ours;
        Ok(())
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // No notification may arrive for a tap that is going away.
        self.watch = None;
        let mut callback_gone = true;
        if !self.io_proc.is_null() {
            // SAFETY: the IOProc belongs to this device.
            unsafe {
                AudioDeviceStop(self.device, self.io_proc);
                callback_gone = AudioDeviceDestroyIOProcID(self.device, self.io_proc) == 0;
            }
        }
        // Without Core Audio's word that the callback is gone, leaking the
        // sender is better than freeing it under the real-time thread.
        if !self.sender.is_null() && callback_gone {
            // SAFETY: made by `Box::into_raw` and freed only here.
            drop(unsafe { Box::from_raw(self.sender) });
        }
        // SAFETY: both were made by us and are destroyed once.
        unsafe {
            if self.device != 0 {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            (self.api.destroy)(self.tap);
        }
    }
}

fn number_array(objects: &[AudioObjectID]) -> Retained<NSArray<NSNumber>> {
    let numbers: Vec<Retained<NSNumber>> = objects.iter().map(|&o| NSNumber::new_u32(o)).collect();
    NSArray::from_retained_slice(&numbers)
}

/// Listens for new audio processes and for changes of the output. The
/// callbacks only set flags; the capture loop does the work.
fn watch(changes: &Arc<Changes>, tap: AudioObjectID, output: AudioObjectID) -> Result<Watch> {
    let flags = changes.clone();
    let mut watch = Watch::new(Arc::new(move |selector| {
        if selector == PROCESS_OBJECT_LIST {
            flags.processes.store(true, Ordering::SeqCst);
        } else {
            flags.output.store(true, Ordering::SeqCst);
        }
    }));
    // Without this one a helper of ours started later would be recorded and
    // echo the call back. The others only cost a rebuild.
    watch.add(SYSTEM_OBJECT, PROCESS_OBJECT_LIST)?;
    for (object, selector) in [
        (SYSTEM_OBJECT, DEFAULT_OUTPUT_DEVICE),
        (output, NOMINAL_SAMPLE_RATE),
        (output, DEVICE_IS_ALIVE),
        (tap, TAP_FORMAT),
    ] {
        if let Err(err) = watch.add(object, selector) {
            debug!("{err:#}");
        }
    }
    Ok(watch)
}

/// A private aggregate device holding only the tap. With the output device in
/// it, a headset's microphone would show up in the recording too.
fn create_aggregate(tap_uid: &NSString) -> Result<AudioObjectID> {
    static AGGREGATES: AtomicU32 = AtomicU32::new(0);
    let string = NSString::from_str;
    let yes = NSNumber::new_bool(true);
    let no = NSNumber::new_bool(false);
    // SAFETY (all casts): every Objective-C object is an `AnyObject`.
    let any_string = |value: &NSString| -> Retained<AnyObject> {
        unsafe { Retained::cast_unchecked(value.retain()) }
    };
    let any_number = |value: &NSNumber| -> Retained<AnyObject> {
        unsafe { Retained::cast_unchecked(value.retain()) }
    };
    let tap_entry: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_retained_objects(
            &[&*string("uid"), &*string("drift")],
            &[any_string(tap_uid), any_number(&yes)],
        );
    let taps = NSArray::from_retained_slice(&[tap_entry]);
    let no_devices: Retained<NSArray<AnyObject>> = NSArray::from_retained_slice(&[]);
    // Unique per process and rebuild, so one still being torn down never
    // collides with its successor.
    let uid = string(&format!(
        "app.diddy.tap.{}.{}",
        std::process::id(),
        AGGREGATES.fetch_add(1, Ordering::SeqCst)
    ));
    let description: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_retained_objects(
            &[
                &*string("name"),
                &*string("uid"),
                &*string("private"),
                &*string("stacked"),
                &*string("tapautostart"),
                &*string("subdevices"),
                &*string("taps"),
            ],
            &[
                any_string(&string("Diddy screen share audio")),
                any_string(&uid),
                any_number(&yes),
                any_number(&no),
                any_number(&yes),
                unsafe { Retained::cast_unchecked(no_devices) },
                unsafe { Retained::cast_unchecked(taps) },
            ],
        );
    let mut device = 0;
    // SAFETY: an NSDictionary is a CFDictionary, which this takes.
    check(
        unsafe {
            AudioHardwareCreateAggregateDevice(Retained::as_ptr(&description).cast(), &mut device)
        },
        "creating the audio device for the tap",
    )?;
    Ok(device)
}

/// A device that is just connecting may not be ready, so try a few times.
fn rebuild(sender: &SyncSender<Vec<f32>>, diddy: i32) -> Result<Tap> {
    let mut last = anyhow!("no attempt");
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(300));
        }
        match Tap::start(sender, diddy) {
            Ok(tap) => return Ok(tap),
            Err(err) => last = err,
        }
    }
    Err(last.context("the system sound stopped after the audio device changed"))
}

/// Captures until `stop`, handing the sound to `output`.
pub(super) fn run(output: &mut Output, stop: &AtomicBool, ready: &mut dyn FnMut()) -> Result<()> {
    let diddy = std::process::id() as i32;
    let (sender, audio) = mpsc::sync_channel::<Vec<f32>>(64);
    let mut tap = Tap::start(&sender, diddy)?;
    ready();
    // While a new process of ours may not be excluded yet, nothing is sent,
    // so it cannot echo the call.
    let mut processes = Settle::capped(Duration::from_millis(200), Duration::from_millis(500));
    let mut moved = Settle::new(Duration::from_millis(400));
    let flush = |output: &mut Output| {
        while audio.try_recv().is_ok() {}
        output.clear();
    };
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if tap.changes.processes.swap(false, Ordering::SeqCst) {
            processes.note(now);
            flush(output);
        }
        if tap.changes.output.swap(false, Ordering::SeqCst) {
            moved.note(now);
        }
        if let Ok(samples) = audio.recv_timeout(Duration::from_millis(100))
            && !processes.is_pending()
            && !tap.changes.processes.load(Ordering::SeqCst)
            && !output.push(&samples, tap.sample_rate())
        {
            break;
        }
        let now = Instant::now();
        let mut broken = moved.due(now) && tap.output_moved();
        if !broken && processes.due(now) {
            match tap.update_exclusions(diddy) {
                // What was recorded before the new list applied is dropped.
                Ok(()) => flush(output),
                Err(err) => {
                    warn!("{err:#}");
                    broken = true;
                }
            }
        }
        if broken {
            drop(tap);
            tap = rebuild(&sender, diddy)?;
            flush(output);
            processes.clear();
            moved.clear();
        }
    }
    Ok(())
}
