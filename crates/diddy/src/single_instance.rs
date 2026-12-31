use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use diddy_core::profile_lock::{self, Claim};

/// How long a second start waits for the running Diddy's answer.
const TIMEOUT: Duration = Duration::from_secs(2);
/// How long it waits for the connection. The system makes that one at once,
/// also for a Diddy that is busy. Where nobody listens, as after a crash that
/// left the instance file behind, Windows keeps trying for about two seconds.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
/// How long a start waits for a Diddy that has the profile and does not
/// answer: one that is just starting, or just closing.
const BUSY_WAIT: Duration = Duration::from_secs(10);
/// Maximum bytes on the wire, including the token and line endings.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// The running Diddy's answer.
const ACK: &str = "ok";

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
}

/// What a second start sends: the token, then one argument per line.
pub fn request(token: &str, args: &[String]) -> String {
    let mut message = format!("{token}\n");
    for arg in args {
        // An argument cannot span lines; a newline in one is dropped.
        message.push_str(&arg.replace(['\r', '\n'], ""));
        message.push('\n');
    }
    message
}

/// The arguments of a request, or `None` when its token is not `token`.
pub fn parse_request(token: &str, raw: &str) -> Option<Vec<String>> {
    let mut lines = raw.lines();
    same_token(lines.next()?, token).then(|| lines.map(str::to_owned).collect())
}

/// Compares in time that does not depend on where the tokens differ, so
/// the answer time gives nothing of the token away.
fn same_token(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given
            .bytes()
            .zip(token.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

pub enum Start {
    /// No other Diddy runs on this profile: listen for later starts.
    First(TcpListener, String),
    /// Another Diddy got the arguments and shows its window.
    Handed,
    /// Another Diddy holds the profile, but the request cannot be forwarded.
    TooLarge,
    /// Another Diddy has the profile and does not answer: this one must not
    /// open its stores.
    Busy,
}

/// Hands `args` to a Diddy already running on the profile in `dir`, or
/// claims the profile for this one.
pub fn claim(dir: &Path, args: &[String]) -> std::io::Result<Start> {
    claim_within(dir, args, BUSY_WAIT)
}

fn claim_within(dir: &Path, args: &[String], wait: Duration) -> std::io::Result<Start> {
    let file = dir.join("instance");
    let deadline = Instant::now() + wait;
    loop {
        let mut too_large = false;
        if let Some(endpoint) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|raw| Endpoint::parse(&raw))
        {
            let message = request(&endpoint.token, args);
            too_large = message.len() > MAX_REQUEST_BYTES;
            if !too_large && hand_over(&endpoint, &message).is_ok() {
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
    diddy_core::private_file::write(&file, endpoint.format())?;
    Ok(Start::First(listener, endpoint.token))
}

/// Removes the instance file when Diddy ends, so its token does not outlive
/// it. Left alone if another Diddy has written its own file since.
pub fn release(dir: &Path, token: &str) {
    let file = dir.join("instance");
    let ours = std::fs::read_to_string(&file)
        .ok()
        .and_then(|raw| Endpoint::parse(&raw))
        .is_some_and(|endpoint| same_token(&endpoint.token, token));
    if ours {
        let _ = std::fs::remove_file(file);
    }
}

fn hand_over(endpoint: &Endpoint, message: &str) -> std::io::Result<()> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
    let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.write_all(message.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    if answer.trim() == ACK {
        Ok(())
    } else {
        // Something else took the port.
        Err(std::io::Error::other("no answer from the running Diddy"))
    }
}

/// Answers later starts on a thread of its own, calling `on_start` with
/// their arguments.
pub fn serve(
    listener: TcpListener,
    token: String,
    on_start: impl Fn(Vec<String>) + Send + 'static,
) {
    std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                if let Some(args) = answer(stream, &token) {
                    on_start(args);
                }
            }
        })
        .expect("spawn the single-instance thread");
}

fn answer(mut stream: TcpStream, token: &str) -> Option<Vec<String>> {
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    let mut raw = String::new();
    // Only EOF distinguishes a full request from a truncated prefix.
    (&stream)
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_string(&mut raw)
        .ok()?;
    if raw.len() > MAX_REQUEST_BYTES {
        return None;
    }
    let args = parse_request(token, &raw)?;
    stream.write_all(format!("{ACK}\n").as_bytes()).ok()?;
    Some(args)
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

    #[test]
    fn requests_carry_the_arguments() {
        let args = vec!["--agent-voice".to_owned(), "two\nlines".to_owned()];
        let raw = request("t0k", &args);
        assert_eq!(
            parse_request("t0k", &raw),
            Some(vec!["--agent-voice".to_owned(), "twolines".to_owned()])
        );
        assert_eq!(parse_request("t0k", &request("t0k", &[])), Some(vec![]));
    }

    #[test]
    fn a_request_with_another_token_is_refused() {
        assert_eq!(parse_request("t0k", &request("other", &[])), None);
        assert_eq!(parse_request("t0k", ""), None);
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
        let Start::First(_listener, token) = claim(dir.path(), &[]).unwrap() else {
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
        let _start = claim(dir.path(), &[]).unwrap();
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
        let Start::First(listener, token) = claim(dir.path(), &[]).unwrap() else {
            panic!("the first start must claim the profile");
        };
        let (sender, starts) = mpsc::channel();
        serve(listener, token, move |args| sender.send(args).unwrap());

        let args = vec![
            "--hello".to_owned(),
            "matrix:r/room:example.org?via=example.org".to_owned(),
        ];
        assert!(matches!(claim(dir.path(), &args).unwrap(), Start::Handed));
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
        serve(listener, token, move |args| sender.send(args).unwrap());
        assert!(matches!(claim(dir.path(), &args), Ok(Start::Handed)));
        assert_eq!(starts.recv_timeout(TIMEOUT).unwrap(), args);

        args[0].push('x');
        assert!(matches!(
            claim_within(dir.path(), &args, Duration::ZERO),
            Ok(Start::TooLarge)
        ));
    }

    #[test]
    fn oversized_requests_get_neither_arguments_nor_acknowledgement() {
        // Bypass the sender check, as an older client could.
        for suffix in ["x\n", "é"] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let receiver = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                answer(stream, "t")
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
        let start = claim_within(dir.path(), &[], Duration::from_millis(100)).unwrap();
        assert!(matches!(start, Start::Busy));
        assert!(!dir.path().join("instance").exists());
        // Once it has ended, the next start gets the profile.
        drop(other);
        let start = claim_within(dir.path(), &[], Duration::ZERO).unwrap();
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
        let Start::First(_, token) = claim(dir.path(), &[]).unwrap() else {
            panic!("a stale file must not stop the start");
        };
        let written =
            Endpoint::parse(&std::fs::read_to_string(dir.path().join("instance")).unwrap())
                .unwrap();
        assert_eq!(written.token, token);
        assert_ne!(written, stale);
    }
}
