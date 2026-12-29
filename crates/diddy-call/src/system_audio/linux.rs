//! System sound on Linux, over the PulseAudio protocol (which `pipewire-pulse`
//! speaks too).
//!
//! Every application's playback stream is recorded on its own, through the
//! monitor of its output device, and mixed here; the streams of Diddy's own
//! process tree are left out ([`super::ownership`]). Nothing about the sound
//! server is changed: no virtual devices, no moved streams.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::io::{BufReader, Cursor, ErrorKind, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use pulseaudio::protocol::{
    self, Command, CommandReply, Descriptor, Prop, Props, PulseError, TagStructReader,
};
use tracing::{debug, info, warn};

use super::mix::{Clock, Jitter};
use super::ownership::{self, CAPTURE_APP_ID, Diddy, Owner, Place, Processes};
use super::{BLOCK_SAMPLES, CHANNELS, SystemAudioCapture};
use crate::pcm::{SAMPLE_RATE, f32_to_i16};

/// How long one look at the socket waits, so the mixer clock stays on time.
const POLL: Duration = Duration::from_millis(5);
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Blocks waiting to be sent: 200 ms.
const QUEUED_BLOCKS: usize = 20;
/// A stream that cannot be recorded this often is left alone, or every change
/// of it would start over.
const GIVE_UP_AFTER: u32 = 3;
const NO_SERVER: crate::CallFailure = crate::CallFailure::NoSoundServer;

pub(super) struct PulseCapture {
    blocks: async_channel::Receiver<Vec<i16>>,
    failure: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PulseCapture {
    /// Connects to the sound server and records on a thread of its own.
    pub(super) fn start() -> Result<Self> {
        let server = Server::connect()?;
        let (sender, blocks) = async_channel::bounded(QUEUED_BLOCKS);
        let failure = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_failure, thread_stop) = (failure.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("diddy-system-audio".into())
            .spawn(move || {
                if let Err(err) = Recorder::new(server).run(&sender, &thread_stop) {
                    warn!("capturing the system sound failed: {err:#}");
                    *thread_failure
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(format!("{err:#}"));
                }
                // Only now: whoever sees the channel close reads the failure.
                drop(sender);
            })
            .context("could not start the system sound thread")?;
        info!("capturing the system sound");
        Ok(Self {
            blocks,
            failure,
            stop,
            thread: Some(thread),
        })
    }
}

impl SystemAudioCapture for PulseCapture {
    fn blocks(&self) -> async_channel::Receiver<Vec<i16>> {
        self.blocks.clone()
    }

    fn failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for PulseCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A connection to the sound server.
struct Server {
    socket: UnixStream,
    version: u16,
    sequence: u32,
    /// Bytes of a message that has not arrived completely.
    incoming: Vec<u8>,
}

impl Server {
    fn connect() -> Result<Self> {
        let path = pulseaudio::socket_path_from_env().context(NO_SERVER)?;
        let socket = UnixStream::connect(path).context(NO_SERVER)?;
        socket.set_read_timeout(Some(REPLY_TIMEOUT))?;
        socket.set_write_timeout(Some(REPLY_TIMEOUT))?;
        let mut server = Self {
            socket,
            version: protocol::MAX_VERSION,
            sequence: 0,
            incoming: Vec::new(),
        };
        let cookie = pulseaudio::cookie_path_from_env()
            .and_then(|path| std::fs::read(path).ok())
            .unwrap_or_default();
        server.send(&Command::Auth(protocol::AuthParams {
            version: protocol::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie,
        }))?;
        let auth: protocol::AuthReply = server.reply()?;
        server.version = auth.version.min(protocol::MAX_VERSION);

        let mut props = Props::new();
        props.set(Prop::ApplicationName, c"Diddy system sound");
        props.set(Prop::ApplicationId, CString::new(CAPTURE_APP_ID)?);
        server.send(&Command::SetClientName(props))?;
        let _: protocol::SetClientNameReply = server.reply()?;
        Ok(server)
    }

    /// Sends `command` and returns the number its reply will carry.
    fn send(&mut self, command: &Command) -> Result<u32> {
        self.sequence += 1;
        let mut message = Vec::new();
        protocol::write_command_message(&mut message, self.sequence, command, self.version)?;
        self.socket
            .write_all(&message)
            .context("the sound server stopped answering")?;
        Ok(self.sequence)
    }

    /// Waits for the reply to the command just sent. Only for the handshake,
    /// before the server sends anything by itself.
    fn reply<T: CommandReply>(&mut self) -> Result<T> {
        let mut reader = BufReader::new(&self.socket);
        let (_, reply) = protocol::read_reply_message(&mut reader, self.version)
            .context("the sound server refused the connection")?;
        Ok(reply)
    }

    /// Waits a moment for data and returns the messages that are complete.
    fn receive(&mut self) -> Result<Vec<(Descriptor, Vec<u8>)>> {
        let mut chunk = [0; 64 * 1024];
        match self.socket.read(&mut chunk) {
            Ok(0) => bail!("The sound server closed the connection."),
            Ok(read) => self.incoming.extend_from_slice(&chunk[..read]),
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(err) => return Err(err).context("The connection to the sound server broke."),
        }
        take_messages(&mut self.incoming)
    }
}

/// Splits the complete messages off `buffer`: a header, then the payload.
fn take_messages(buffer: &mut Vec<u8>) -> Result<Vec<(Descriptor, Vec<u8>)>> {
    let mut messages = Vec::new();
    let mut start = 0;
    while buffer.len() - start >= protocol::DESCRIPTOR_SIZE {
        let header = &buffer[start..start + protocol::DESCRIPTOR_SIZE];
        let descriptor = protocol::read_descriptor(&mut Cursor::new(header))?;
        let length = descriptor.length as usize;
        if length > protocol::MAX_MEMBLOCKQ_LENGTH {
            bail!("The sound server sent a message that is too large.");
        }
        let body = start + protocol::DESCRIPTOR_SIZE;
        let Some(payload) = buffer.get(body..body + length) else {
            break;
        };
        messages.push((descriptor, payload.to_vec()));
        start = body + length;
    }
    buffer.drain(..start);
    Ok(messages)
}

/// What we asked the server and wait for.
enum Request {
    AllStreams,
    Stream,
    /// The client of a stream, which says more about its process.
    Client(Box<protocol::SinkInputInfo>),
    /// The output device of a stream, for the name of its monitor.
    Device {
        stream: u32,
        device: u32,
    },
    Recording {
        stream: u32,
        device: u32,
    },
}

/// One application stream being recorded.
struct Recording {
    /// The output device it plays on.
    device: u32,
    /// Where its samples arrive, once the server has set the recording up.
    channel: Option<u32>,
    samples: Jitter,
}

struct Recorder {
    server: Server,
    diddy: Diddy,
    processes: Proc,
    requests: HashMap<u32, Request>,
    /// By the index of the application's playback stream.
    recordings: HashMap<u32, Recording>,
    failures: HashMap<u32, u32>,
    /// Streams already logged as left out.
    left_out: HashSet<u32>,
}

impl Recorder {
    fn new(server: Server) -> Self {
        Self {
            server,
            diddy: this_process(),
            processes: Proc {
                root: std::process::id(),
            },
            requests: HashMap::new(),
            recordings: HashMap::new(),
            failures: HashMap::new(),
            left_out: HashSet::new(),
        }
    }

    fn run(mut self, blocks: &async_channel::Sender<Vec<i16>>, stop: &AtomicBool) -> Result<()> {
        self.server.socket.set_read_timeout(Some(POLL))?;
        self.server
            .send(&Command::Subscribe(protocol::SubscriptionMask::SINK_INPUT))?;
        self.ask(&Command::GetSinkInputInfoList, Request::AllStreams)?;
        let mut clock = Clock::starting(Instant::now());
        while !stop.load(Ordering::Relaxed) {
            for (descriptor, payload) in self.server.receive()? {
                self.message(descriptor, &payload)?;
            }
            for _ in 0..clock.blocks_due(Instant::now()) {
                if let Err(async_channel::TrySendError::Closed(_)) = blocks.try_send(self.mix()) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// The next 10 ms of all recordings together.
    fn mix(&mut self) -> Vec<i16> {
        let mut block = [0.0; BLOCK_SAMPLES];
        for recording in self.recordings.values_mut() {
            recording.samples.mix_into(&mut block);
        }
        block.into_iter().map(f32_to_i16).collect()
    }

    fn ask(&mut self, command: &Command, request: Request) -> Result<()> {
        let sequence = self.server.send(command)?;
        self.requests.insert(sequence, request);
        Ok(())
    }

    fn message(&mut self, descriptor: Descriptor, payload: &[u8]) -> Result<()> {
        // A channel of its own: samples of a recording.
        if descriptor.channel != u32::MAX {
            if let Some(recording) = self
                .recordings
                .values_mut()
                .find(|recording| recording.channel == Some(descriptor.channel))
            {
                let (samples, _) = payload.as_chunks::<4>();
                recording
                    .samples
                    .push(samples.iter().map(|&bytes| f32::from_le_bytes(bytes)));
            }
            return Ok(());
        }
        let mut reader = Cursor::new(payload);
        let (sequence, command) = match Command::read_tag_prefixed(&mut reader, self.server.version)
        {
            Ok(message) => message,
            Err(err) => {
                debug!("unreadable message from the sound server: {err}");
                return Ok(());
            }
        };
        match command {
            Command::Reply => {
                if let Some(request) = self.requests.remove(&sequence) {
                    self.answered(request, &mut reader)?;
                }
            }
            Command::Error(error) => {
                if let Some(request) = self.requests.remove(&sequence) {
                    self.refused(request, error)?;
                }
            }
            Command::SubscribeEvent(event) => {
                use protocol::{SubscriptionEventFacility, SubscriptionEventType};
                if event.event_facility == SubscriptionEventFacility::SinkInput
                    && let Some(stream) = event.index
                {
                    if event.event_type == SubscriptionEventType::Removed {
                        self.forget(stream)?;
                        self.failures.remove(&stream);
                        self.left_out.remove(&stream);
                    } else {
                        self.ask(&Command::GetSinkInputInfo(stream), Request::Stream)?;
                    }
                }
            }
            Command::RecordStreamKilled(channel) => {
                let stream = self
                    .recordings
                    .iter()
                    .find(|(_, recording)| recording.channel == Some(channel))
                    .map(|(&stream, _)| stream);
                if let Some(stream) = stream {
                    self.recordings.remove(&stream);
                    self.ask(&Command::GetSinkInputInfo(stream), Request::Stream)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn answered(&mut self, request: Request, reader: &mut Cursor<&[u8]>) -> Result<()> {
        let version = self.server.version;
        match request {
            Request::AllStreams => {
                let streams: Vec<protocol::SinkInputInfo> = read(reader, version)?;
                for stream in streams {
                    self.found(stream)?;
                }
            }
            Request::Stream => self.found(read(reader, version)?)?,
            Request::Client(stream) => {
                let client: protocol::ClientInfo = read(reader, version)?;
                self.consider(&stream, Some(&client.props))?;
            }
            Request::Device { stream, .. } => {
                let device: protocol::SinkInfo = read(reader, version)?;
                self.record(stream, device)?;
            }
            Request::Recording { stream, device } => {
                let reply: protocol::CreateRecordStreamReply = read(reader, version)?;
                match self.recordings.get_mut(&stream) {
                    Some(recording)
                        if recording.device == device && recording.channel.is_none() =>
                    {
                        recording.channel = Some(reply.channel);
                    }
                    // The stream ended or moved while we asked.
                    _ => {
                        self.server
                            .send(&Command::DeleteRecordStream(reply.channel))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn refused(&mut self, request: Request, error: PulseError) -> Result<()> {
        match request {
            Request::AllStreams => bail!("The sound server did not list what is playing."),
            // The stream is gone already.
            Request::Stream => {}
            Request::Client(stream) => self.consider(&stream, None)?,
            // One application that cannot be recorded must not end the rest.
            Request::Device { stream, device } | Request::Recording { stream, device } => {
                if !self
                    .recordings
                    .get(&stream)
                    .is_some_and(|r| r.device == device && r.channel.is_none())
                {
                    return Ok(());
                }
                self.recordings.remove(&stream);
                let failures = self.failures.entry(stream).or_default();
                *failures += 1;
                warn!("could not record playback stream {stream}: {error:?}");
                if *failures < GIVE_UP_AFTER {
                    self.ask(&Command::GetSinkInputInfo(stream), Request::Stream)?;
                }
            }
        }
        Ok(())
    }

    /// A playback stream exists or changed: first look up its client.
    fn found(&mut self, stream: protocol::SinkInputInfo) -> Result<()> {
        match stream.client_index {
            Some(client) => self.ask(
                &Command::GetClientInfo(client),
                Request::Client(Box::new(stream)),
            ),
            None => self.consider(&stream, None),
        }
    }

    /// Records the stream unless it is ours.
    fn consider(&mut self, stream: &protocol::SinkInputInfo, client: Option<&Props>) -> Result<()> {
        let either = |key: &CStr| {
            text(&stream.props, key).or_else(|| client.and_then(|props| text(props, key)))
        };
        let owner = Owner {
            // Only the stream's own: a client may hold streams of several kinds.
            app_id: text(&stream.props, c"application.id"),
            pid: either(c"application.process.id"),
            sec_pid: either(c"pipewire.sec.pid"),
            binary: either(c"application.process.binary"),
            machine_id: either(c"application.process.machine_id"),
            host: either(c"application.process.host"),
            access: either(c"pipewire.client.access"),
            portal_app: either(c"pipewire.access.portal.app_id"),
        };
        let index = stream.index;
        if let Some(reason) = ownership::exclusion(&owner, &self.diddy, &self.processes) {
            if self.left_out.insert(index) {
                debug!("not sharing playback stream {index}: {reason}");
            }
            return self.forget(index);
        }
        let known = self.recordings.get(&index).map(|r| r.device);
        if known == Some(stream.sink_index)
            || self.failures.get(&index).copied().unwrap_or(0) >= GIVE_UP_AFTER
        {
            return Ok(());
        }
        // New, or moved to another device.
        self.forget(index)?;
        self.recordings.insert(
            index,
            Recording {
                device: stream.sink_index,
                channel: None,
                samples: Jitter::default(),
            },
        );
        self.ask(
            &Command::GetSinkInfo(protocol::GetSinkInfo {
                index: Some(stream.sink_index),
                name: None,
            }),
            Request::Device {
                stream: index,
                device: stream.sink_index,
            },
        )
    }

    /// Records `stream` from the monitor of the device it plays on.
    fn record(&mut self, stream: u32, device: protocol::SinkInfo) -> Result<()> {
        let waiting = self
            .recordings
            .get(&stream)
            .is_some_and(|r| r.device == device.index && r.channel.is_none());
        if !waiting {
            return Ok(());
        }
        let Some(monitor) = device.monitor_source_name else {
            self.recordings.remove(&stream);
            return Ok(());
        };
        let mut props = Props::new();
        props.set(Prop::MediaName, c"Diddy shared system sound");
        props.set(Prop::ApplicationId, CString::new(CAPTURE_APP_ID)?);
        let params = protocol::RecordStreamParams {
            sample_spec: protocol::SampleSpec {
                format: protocol::SampleFormat::Float32Le,
                channels: CHANNELS as u8,
                sample_rate: SAMPLE_RATE,
            },
            channel_map: protocol::ChannelMap::stereo(),
            source_name: Some(monitor),
            // Only this application, not everything the device plays.
            direct_on_input_index: Some(stream),
            buffer_attr: protocol::stream::BufferAttr {
                max_length: u32::MAX,
                fragment_size: (BLOCK_SAMPLES * size_of::<f32>()) as u32,
                ..Default::default()
            },
            flags: protocol::stream::StreamFlags {
                no_move: true,
                adjust_latency: true,
                ..Default::default()
            },
            props,
            ..Default::default()
        };
        self.ask(
            &Command::CreateRecordStream(params),
            Request::Recording {
                stream,
                device: device.index,
            },
        )
    }

    /// Stops recording `stream`, if we were.
    fn forget(&mut self, stream: u32) -> Result<()> {
        if let Some(channel) = self.recordings.remove(&stream).and_then(|r| r.channel) {
            self.server.send(&Command::DeleteRecordStream(channel))?;
        }
        Ok(())
    }
}

fn read<T: CommandReply>(reader: &mut Cursor<&[u8]>, version: u16) -> Result<T> {
    TagStructReader::new(reader, version)
        .read()
        .context("unreadable answer from the sound server")
}

/// A property as text, without its closing zero byte.
fn text<'a>(props: &'a Props, key: &CStr) -> Option<&'a str> {
    let bytes = props.get_bytes(key)?;
    std::str::from_utf8(bytes.strip_suffix(&[0]).unwrap_or(bytes)).ok()
}

/// Diddy as the sound server would describe it.
fn this_process() -> Diddy {
    let read = |path: &str| {
        std::fs::read_to_string(path)
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    };
    let binary = std::fs::read_link("/proc/self/exe")
        .ok()
        .and_then(|path| binary_name(&path.to_string_lossy()).map(str::to_owned))
        .unwrap_or_default();
    let mut machine_id = read("/etc/machine-id");
    if machine_id.is_empty() {
        machine_id = read("/var/lib/dbus/machine-id");
    }
    Diddy {
        binary,
        machine_id,
        host: read("/proc/sys/kernel/hostname"),
        credentials: ownership::namespace_levels(&read("/proc/self/status"))
            .map(|levels| levels == 1),
    }
}

/// The file name of what `/proc/<pid>/exe` points to. A binary that was
/// replaced on disk reads `<path> (deleted)`.
fn binary_name(target: &str) -> Option<&str> {
    let target = target.strip_suffix(" (deleted)").unwrap_or(target);
    target.rsplit('/').next().filter(|name| !name.is_empty())
}

/// The processes of this machine, from `/proc`.
struct Proc {
    /// Diddy.
    root: u32,
}

impl Processes for Proc {
    fn place(&self, mut pid: u32) -> Place {
        // Walks up the parents.
        for _ in 0..128 {
            if pid == self.root {
                return Place::InTree;
            }
            if pid <= 1 {
                return Place::Outside;
            }
            let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
                break;
            };
            match ownership::parent_pid(&status) {
                // A process at the root of this PID namespace.
                Some(0) => return Place::Outside,
                Some(parent) if parent != pid => pid = parent,
                _ => break,
            }
        }
        Place::Unknown
    }

    fn runs(&self, pid: u32, binary: &str) -> Option<bool> {
        if let Ok(target) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            return Some(binary_name(&target.to_string_lossy()) == Some(binary));
        }
        // The name in `comm` is cut off after 15 bytes.
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        let cut = |name: &str| name.bytes().take(15).collect::<Vec<_>>();
        Some(cut(comm.trim_end_matches('\n')) == cut(binary))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_refusal_leaves_the_new_recording_alone() {
        let (socket, _peer) = UnixStream::pair().unwrap();
        let mut recorder = Recorder::new(Server {
            socket,
            version: 35,
            sequence: 0,
            incoming: vec![],
        });
        recorder.recordings.insert(
            1,
            Recording {
                device: 3,
                channel: None,
                samples: Jitter::default(),
            },
        );
        recorder
            .refused(
                Request::Recording {
                    stream: 1,
                    device: 2,
                },
                PulseError::AccessDenied,
            )
            .unwrap();
        recorder
            .refused(
                Request::Device {
                    stream: 1,
                    device: 2,
                },
                PulseError::AccessDenied,
            )
            .unwrap();
        assert!(recorder.recordings.contains_key(&1));
        assert!(recorder.failures.is_empty());
    }

    fn message(channel: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        protocol::write_memblock(&mut bytes, channel, payload, 0).expect("writes to a Vec");
        bytes
    }

    #[test]
    fn messages_are_taken_once_they_are_complete() {
        let mut stream = message(1, &[1, 2, 3, 4]);
        stream.extend(message(2, &[5, 6]));
        let (first, rest) = stream.split_at(protocol::DESCRIPTOR_SIZE + 4 + 7);
        let mut buffer = first.to_vec();
        let messages = take_messages(&mut buffer).expect("well formed");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].0.channel, 1);
        assert_eq!(messages[0].1, [1, 2, 3, 4]);
        buffer.extend_from_slice(rest);
        let messages = take_messages(&mut buffer).expect("well formed");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].1, [5, 6]);
        assert!(buffer.is_empty());
    }

    #[test]
    fn an_absurdly_long_message_is_refused() {
        let mut buffer = vec![0xff; protocol::DESCRIPTOR_SIZE];
        assert!(take_messages(&mut buffer).is_err());
    }

    #[test]
    fn binary_names_survive_an_update_on_disk() {
        assert_eq!(binary_name("/usr/bin/diddy"), Some("diddy"));
        assert_eq!(binary_name("/opt/diddy/diddy (deleted)"), Some("diddy"));
        assert_eq!(binary_name("/"), None);
    }

    #[test]
    fn the_process_tree_is_read_from_proc() {
        let this = std::process::id();
        let ours = Proc { root: this };
        assert_eq!(ours.place(this), Place::InTree);
        assert_eq!(ours.place(1), Place::Outside);
        assert_eq!(ours.place(0x7fff_fff0), Place::Unknown);
        let parents = Proc {
            root: std::os::unix::process::parent_id(),
        };
        assert_eq!(parents.place(this), Place::InTree);
        assert_eq!(ours.runs(this, "definitely-not-this-binary"), Some(false));
    }
}
