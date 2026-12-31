//! Which process has the profile, and how the others reach it.
//!
//! The stores of an account have one client at a time (`diddy_core::profile_lock`), so one process
//! has the profile: the desktop app, or without it a process without a window that the command
//! line starts ([`crate::host`]). It listens on the loopback interface and writes the port and a
//! token to the file `instance` in the profile, which only the user can read.
//!
//! A connection starts with the token, and then either
//! - the arguments of another start of the desktop app, one per line, to the end; the answer is
//!   `ok`, or `leaving` from a process without a window, which makes room for the app; or
//! - the line [`CONTROL`]; the answer is `ok` and the talk goes on as in [`crate::wire`].

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use diddy_core::profile_lock::{self, Claim};

/// Bound native threads waiting for a token while allowing simultaneous starts.
const MAX_HANDSHAKES: usize = 8;
/// How long a second start waits for the running Diddy's answer.
const TIMEOUT: Duration = Duration::from_secs(2);
/// How long it waits for the connection. The system makes that one at once,
/// also for a Diddy that is busy. Where nobody listens, as after a crash that
/// left the instance file behind, Windows keeps trying for about two seconds.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
/// How long a start waits for a Diddy that has the profile and does not
/// answer: one that is just starting, or just closing.
const BUSY_WAIT: Duration = Duration::from_secs(15);
/// The running Diddy has taken what it was sent.
const ACK: &str = "ok";
/// It ends and leaves the profile to who asked.
const LEAVING: &str = "leaving";
/// Asks for commands. No argument of a start looks like this.
const CONTROL: &str = "\u{1}diddy-control";
/// Maximum bytes of a start on the wire, including the token and line endings.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// What the instance file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub port: u16,
    pub token: String,
}

impl Endpoint {
    pub fn format(&self) -> String {
        format!("{} {}\n", self.port, self.token)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let (port, token) = raw.trim().split_once(' ')?;
        let token = token.trim();
        let port = port.parse().ok()?;
        (!token.is_empty() && !token.contains(char::is_whitespace)).then(|| Self {
            port,
            token: token.to_owned(),
        })
    }

    fn read(dir: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(dir.join("instance")).ok()?;
        Self::parse(&raw)
    }
}

/// What a second start sends: the token, then one argument per line.
fn request(token: &str, args: &[String]) -> String {
    let mut message = format!("{token}\n");
    for arg in args {
        // An argument cannot span lines; a newline in one is dropped.
        message.push_str(&arg.replace(['\r', '\n'], ""));
        message.push('\n');
    }
    message
}

/// Compares in time that does not depend on where the tokens differ, so
/// the answer time gives nothing of the token away.
pub(crate) fn same_token(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given
            .bytes()
            .zip(token.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

pub enum Start {
    /// The profile is this process's: listen for the others.
    First(TcpListener, String),
    /// Another Diddy has the profile and took the arguments.
    Handed,
    /// Another Diddy holds the profile, but the request cannot be forwarded.
    TooLarge,
    /// Another Diddy has the profile and does not answer: this one must not
    /// open its stores.
    Busy,
}

/// Who wants the profile.
#[derive(Clone, Copy, Debug)]
pub enum Who<'a> {
    /// The desktop app, started with these arguments: a process without a window leaves for it.
    App(&'a [String]),
    /// A process without a window: whoever is there is as good.
    Background,
}

/// Claims the profile in `dir`, or hands over to who has it.
pub fn claim(dir: &Path, who: Who<'_>) -> std::io::Result<Start> {
    claim_within(dir, who, BUSY_WAIT)
}

fn claim_within(dir: &Path, who: Who<'_>, wait: Duration) -> std::io::Result<Start> {
    let deadline = Instant::now() + wait;
    loop {
        let mut too_large = false;
        if let Some(endpoint) = Endpoint::read(dir) {
            let answer = match who {
                Who::App(args) => {
                    let message = request(&endpoint.token, args);
                    too_large = message.len() > MAX_REQUEST_BYTES;
                    if too_large {
                        Err(std::io::ErrorKind::InvalidInput.into())
                    } else {
                        hand_over(&endpoint, &message)
                    }
                }
                Who::Background => control_at(&endpoint).map(|_| Answer::Taken),
            };
            if matches!(answer, Ok(Answer::Taken)) {
                return Ok(Start::Handed);
            }
        }
        // Two starts at once both find nobody to hand over to; the lock on the
        // profile lets one of them through.
        if profile_lock::claim(dir) != Claim::Taken {
            break;
        }
        if too_large {
            return Ok(Start::TooLarge);
        }
        if Instant::now() >= deadline {
            return Ok(Start::Busy);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let endpoint = Endpoint {
        port: listener.local_addr()?.port(),
        token: random_token(),
    };
    // Only the user may read the token.
    diddy_core::private_file::write(&dir.join("instance"), endpoint.format())?;
    Ok(Start::First(listener, endpoint.token))
}

/// Removes the instance file when Diddy ends, so its token does not outlive
/// it. Left alone if another Diddy has written its own file since.
pub fn release(dir: &Path, token: &str) {
    if Endpoint::read(dir).is_some_and(|endpoint| same_token(&endpoint.token, token)) {
        let _ = std::fs::remove_file(dir.join("instance"));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Taken,
    Leaving,
}

fn connect(endpoint: &Endpoint) -> std::io::Result<TcpStream> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
    let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    Ok(stream)
}

fn hand_over(endpoint: &Endpoint, message: &str) -> std::io::Result<Answer> {
    let mut stream = connect(endpoint)?;
    stream.write_all(message.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    answer_of(&read_line(&mut stream, 64)?)
}

fn answer_of(line: &str) -> std::io::Result<Answer> {
    match line {
        ACK => Ok(Answer::Taken),
        LEAVING => Ok(Answer::Leaving),
        // Something else took the port.
        _ => Err(std::io::Error::other("no answer from the running Diddy")),
    }
}

/// Reads one line of at most `max` bytes with its end, and not a byte more: what follows is for
/// who gets the stream next. Without an end it is what there is up to the end of the stream.
fn read_line(stream: &mut TcpStream, max: usize) -> std::io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0];
    while stream.read(&mut byte)? > 0 && byte[0] != b'\n' {
        line.push(byte[0]);
        if line.len() > max {
            return Err(std::io::Error::other("the line is too long"));
        }
    }
    String::from_utf8(line).map_err(std::io::Error::other)
}

/// Connects to the process that has the profile in `dir`, for commands.
pub fn control(dir: &Path) -> std::io::Result<TcpStream> {
    let endpoint = Endpoint::read(dir).ok_or(std::io::ErrorKind::NotFound)?;
    control_at(&endpoint)
}

fn control_at(endpoint: &Endpoint) -> std::io::Result<TcpStream> {
    let mut stream = connect(endpoint)?;
    stream.write_all(format!("{}\n{CONTROL}\n", endpoint.token).as_bytes())?;
    match answer_of(&read_line(&mut stream, 64)?)? {
        Answer::Taken => {
            stream.set_read_timeout(None)?;
            Ok(stream)
        }
        Answer::Leaving => Err(std::io::Error::other("the running Diddy is just ending")),
    }
}

/// What others want of the process that has the profile.
pub enum Visit {
    /// Another start of the desktop app, with its arguments.
    Start(Vec<String>),
    /// Somebody with commands; the stream is theirs from here.
    Control(TcpStream),
}

/// Answers the others on a thread of its own, calling `on_visit` for each. `leaves` is for the
/// process without a window, which ends once the desktop app starts.
pub fn serve(
    listener: TcpListener,
    token: String,
    leaves: bool,
    on_visit: impl Fn(Visit) + Send + Sync + 'static,
) {
    let on_visit = Arc::new(on_visit);
    let handshakes = Arc::new(tokio::sync::Semaphore::new(MAX_HANDSHAKES));
    std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                // A second start retries while the profile is busy.
                let Ok(permit) = handshakes.clone().try_acquire_owned() else {
                    continue;
                };
                let (token, on_visit) = (token.clone(), on_visit.clone());
                let _ = std::thread::Builder::new()
                    .name("single-instance-visit".into())
                    .spawn(move || {
                        if let Some(visit) = answer(stream, &token, leaves, permit) {
                            on_visit(visit);
                        }
                    });
            }
        })
        .expect("spawn the single-instance thread");
}

fn answer(
    mut stream: TcpStream,
    token: &str,
    leaves: bool,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Option<Visit> {
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    if !same_token(&read_line(&mut stream, 256).ok()?, token) {
        return None;
    }
    drop(permit);
    let first = read_line(&mut stream, MAX_REQUEST_BYTES).ok()?;
    if first == CONTROL {
        stream.write_all(format!("{ACK}\n").as_bytes()).ok()?;
        stream.set_read_timeout(None).ok()?;
        return Some(Visit::Control(stream));
    }
    // Only EOF distinguishes a full request from a truncated prefix.
    let mut rest = String::new();
    (&stream)
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_string(&mut rest)
        .ok()?;
    // The first line lost its end, if anything follows or not.
    let line_ends = 1 + usize::from(!first.is_empty() || !rest.is_empty());
    if token.len() + first.len() + rest.len() + line_ends > MAX_REQUEST_BYTES {
        return None;
    }
    let mut args = vec![first];
    args.extend(rest.lines().map(str::to_owned));
    // No arguments at all read as one empty line.
    args.retain(|arg| !arg.is_empty());
    let word = if leaves { LEAVING } else { ACK };
    stream.write_all(format!("{word}\n").as_bytes()).ok()?;
    Some(Visit::Start(args))
}

/// 128 random bits as hex, from the OS-seeded hasher keys of std.
fn random_token() -> String {
    let half = || {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(std::process::id().into());
        hasher.finish()
    };
    format!("{:016x}{:016x}", half(), half())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn endpoint_round_trips() {
        let endpoint = Endpoint {
            port: 41234,
            token: "abc123".into(),
        };
        assert_eq!(Endpoint::parse(&endpoint.format()), Some(endpoint));
    }

    #[test]
    fn broken_endpoints_are_ignored() {
        assert_eq!(Endpoint::parse(""), None);
        assert_eq!(Endpoint::parse("41234"), None);
        assert_eq!(Endpoint::parse("port abc"), None);
        assert_eq!(Endpoint::parse("70000 abc"), None);
        assert_eq!(Endpoint::parse("41234 a b"), None);
    }

    fn permit() -> tokio::sync::OwnedSemaphorePermit {
        Arc::new(tokio::sync::Semaphore::new(1))
            .try_acquire_owned()
            .unwrap()
    }

    /// What a visit with these bytes gets, and what it is taken for.
    fn visit(leaves: bool, bytes: &[u8]) -> (String, Option<Visit>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut visitor = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        visitor.write_all(bytes).unwrap();
        visitor.shutdown(std::net::Shutdown::Write).unwrap();
        let visit = answer(listener.accept().unwrap().0, "t0k", leaves, permit());
        let line = match &visit {
            Some(_) => read_line(&mut visitor, 64).unwrap(),
            None => String::new(),
        };
        (line, visit)
    }

    #[test]
    fn a_start_carries_its_arguments() {
        let args = vec!["--agent-voice".to_owned(), "two\nlines".to_owned()];
        let (answer, visit) = visit_start(false, &args);
        assert_eq!(answer, ACK);
        assert_eq!(visit, ["--agent-voice", "twolines"]);
        assert!(visit_start(false, &[]).1.is_empty());
    }

    fn visit_start(leaves: bool, args: &[String]) -> (String, Vec<String>) {
        let (answer, visit) = visit(leaves, request("t0k", args).as_bytes());
        let Some(Visit::Start(args)) = visit else {
            panic!("not a start");
        };
        (answer, args)
    }

    #[test]
    fn a_process_without_a_window_makes_room_for_the_app() {
        let (answer, _) = visit_start(true, &[]);
        assert_eq!(answer_of(&answer).unwrap(), Answer::Leaving);
    }

    #[test]
    fn a_visit_with_another_token_is_refused() {
        assert!(visit(false, request("other", &[]).as_bytes()).1.is_none());
        assert!(visit(false, b"").1.is_none());
        assert!(visit(false, b"POST / HTTP/1.1\r\n\r\n").1.is_none());
    }

    #[test]
    fn commands_and_starts_come_through_the_same_door() {
        let dir = tempfile::tempdir().unwrap();
        let Start::First(listener, token) = claim(dir.path(), Who::Background).unwrap() else {
            panic!("the first one must claim the profile");
        };
        let (sender, visits) = mpsc::channel();
        serve(listener, token, true, move |visit| {
            sender.send(visit).unwrap()
        });
        // Another one without a window leaves the first one alone.
        assert!(matches!(
            claim(dir.path(), Who::Background).unwrap(),
            Start::Handed
        ));
        assert!(matches!(
            visits.recv_timeout(TIMEOUT).unwrap(),
            Visit::Control(_)
        ));
        let mut ours = control(dir.path()).unwrap();
        let Visit::Control(mut theirs) = visits.recv_timeout(TIMEOUT).unwrap() else {
            panic!("not a control connection");
        };
        ours.write_all(b"hello\n").unwrap();
        assert_eq!(read_line(&mut theirs, 64).unwrap(), "hello");
    }

    #[test]
    fn idle_handshakes_are_capped_and_time_out_before_the_next_start() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = Endpoint {
            port: listener.local_addr().unwrap().port(),
            token: random_token(),
        };
        let (sender, starts) = mpsc::channel();
        serve(listener, endpoint.token.clone(), false, move |visit| {
            if let Visit::Start(args) = visit {
                sender.send(args).unwrap();
            }
        });
        let mut idle: Vec<_> = (1..MAX_HANDSHAKES)
            .map(|_| connect(&endpoint).unwrap())
            .collect();
        let args = ["--hello".to_owned()];
        let message = request(&endpoint.token, &args);
        assert_eq!(hand_over(&endpoint, &message).unwrap(), Answer::Taken);
        assert_eq!(starts.recv_timeout(TIMEOUT).unwrap(), args);
        idle.push(connect(&endpoint).unwrap());
        assert!(hand_over(&endpoint, &message).is_err());
        for mut stream in idle {
            stream.set_read_timeout(Some(TIMEOUT * 3)).unwrap();
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        }
        assert_eq!(hand_over(&endpoint, &message).unwrap(), Answer::Taken);
        assert_eq!(starts.recv_timeout(TIMEOUT).unwrap(), args);
    }

    #[test]
    fn open_control_sessions_do_not_count_as_handshakes() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = Endpoint {
            port: listener.local_addr().unwrap().port(),
            token: random_token(),
        };
        serve(listener, endpoint.token.clone(), false, |visit| {
            if let Visit::Control(mut stream) = visit {
                let _ = stream.read(&mut [0]);
            }
        });
        let _sessions: Vec<_> = (0..MAX_HANDSHAKES)
            .map(|_| control_at(&endpoint).unwrap())
            .collect();
        let message = request(&endpoint.token, &[]);
        assert_eq!(hand_over(&endpoint, &message).unwrap(), Answer::Taken);
    }

    #[test]
    fn tokens_compare_by_every_byte() {
        assert!(same_token("abc123", "abc123"));
        assert!(!same_token("abc124", "abc123"));
        assert!(!same_token("abc12", "abc123"));
        assert!(!same_token("", "abc123"));
    }

    #[test]
    fn the_file_goes_with_its_own_instance_only() {
        let dir = tempfile::tempdir().unwrap();
        let Start::First(_listener, token) = claim(dir.path(), Who::App(&[])).unwrap() else {
            panic!("the first start must claim the profile");
        };
        let file = dir.path().join("instance");
        release(dir.path(), "someone-else");
        assert!(file.exists());
        release(dir.path(), &token);
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_reads_the_token() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let _start = claim(dir.path(), Who::App(&[])).unwrap();
        let mode = std::fs::metadata(dir.path().join("instance"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn tokens_differ() {
        assert_ne!(random_token(), random_token());
        assert_eq!(random_token().len(), 32);
    }

    #[test]
    fn a_second_start_is_handed_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let Start::First(listener, token) = claim(dir.path(), Who::App(&[])).unwrap() else {
            panic!("the first start must claim the profile");
        };
        let (sender, starts) = mpsc::channel();
        serve(listener, token, false, move |visit| {
            let Visit::Start(args) = visit else {
                panic!("a start is no control connection");
            };
            sender.send(args).unwrap();
        });

        let args = vec![
            "--hello".to_owned(),
            "matrix:r/room:example.org?via=example.org".to_owned(),
        ];
        assert!(matches!(
            claim(dir.path(), Who::App(&args)).unwrap(),
            Start::Handed
        ));
        assert_eq!(starts.recv_timeout(TIMEOUT).unwrap(), args);
    }

    #[test]
    fn a_full_request_is_forwarded_and_one_more_byte_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let other = std::fs::File::create(dir.path().join("profile.lock")).unwrap();
        other.try_lock().unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = Endpoint {
            port: listener.local_addr().unwrap().port(),
            token: random_token(),
        };
        std::fs::write(dir.path().join("instance"), endpoint.format()).unwrap();
        let token = endpoint.token;
        let mut args = vec!["x".repeat(MAX_REQUEST_BYTES - token.len() - 4) + "é"];
        assert_eq!(request(&token, &args).len(), MAX_REQUEST_BYTES);
        let (sender, starts) = mpsc::channel();
        serve(listener, token, false, move |visit| {
            let Visit::Start(args) = visit else {
                panic!("a start is no control connection");
            };
            sender.send(args).unwrap();
        });
        assert!(matches!(
            claim(dir.path(), Who::App(&args)),
            Ok(Start::Handed)
        ));
        assert_eq!(starts.recv_timeout(TIMEOUT).unwrap(), args);

        args[0].push('x');
        assert!(matches!(
            claim_within(dir.path(), Who::App(&args), Duration::ZERO),
            Ok(Start::TooLarge)
        ));
    }

    #[test]
    fn oversized_requests_get_neither_arguments_nor_acknowledgement() {
        // Bypass the sender check, as an older client could.
        for suffix in ["x\n", "é", "\n\n", "\nx"] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let receiver = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                answer(stream, "t", false, permit())
            });
            let mut stream = TcpStream::connect(address).unwrap();
            let prefix = "x".repeat(MAX_REQUEST_BYTES - 3);
            let message = format!("t\n{prefix}{suffix}");
            stream.write_all(message.as_bytes()).unwrap();
            // The receiver can close as soon as the extra byte arrives.
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).unwrap();
            assert!(reply.is_empty());
            assert!(receiver.join().unwrap().is_none());
        }
    }

    #[test]
    fn a_profile_another_process_has_is_not_taken_from_it() {
        let dir = tempfile::tempdir().unwrap();
        // A Diddy that holds the profile and has not written its file yet.
        let other = std::fs::File::create(dir.path().join("profile.lock")).unwrap();
        other.try_lock().unwrap();
        let start = claim_within(dir.path(), Who::App(&[]), Duration::from_millis(100)).unwrap();
        assert!(matches!(start, Start::Busy));
        assert!(!dir.path().join("instance").exists());
        // Once it has ended, the next start gets the profile.
        drop(other);
        let start = claim_within(dir.path(), Who::App(&[]), Duration::ZERO).unwrap();
        assert!(matches!(start, Start::First(..)));
    }

    #[test]
    fn a_left_over_file_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        // A port nobody listens on any more.
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let stale = Endpoint {
            port,
            token: "old".into(),
        };
        // Windows would try to reach it for two seconds. Only the attempt is timed: the rest
        // of a claim writes files, which a busy machine may take long for.
        let began = Instant::now();
        assert!(hand_over(&stale, &request(&stale.token, &[])).is_err());
        assert!(began.elapsed() < Duration::from_secs(1), "a slow start");
        std::fs::write(dir.path().join("instance"), stale.format()).unwrap();
        let Start::First(_, token) = claim(dir.path(), Who::App(&[])).unwrap() else {
            panic!("a stale file must not stop the start");
        };
        let written =
            Endpoint::parse(&std::fs::read_to_string(dir.path().join("instance")).unwrap())
                .unwrap();
        assert_eq!(written.token, token);
        assert_ne!(written, stale);
    }
}
