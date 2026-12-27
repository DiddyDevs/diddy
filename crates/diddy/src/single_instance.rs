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
        if let Some(endpoint) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|raw| Endpoint::parse(&raw))
            && hand_over(&endpoint, args).is_ok()
        {
            return Ok(Start::Handed);
        }
        // Two starts at once both find nobody to hand over to; the lock on the
        // profile lets one of them through.
        if profile_lock::claim(dir) != Claim::Taken {
            break;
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
    write_endpoint(&file, &endpoint)?;
    Ok(Start::First(listener, endpoint.token))
}

/// Does not wait for the disk, as the user waits for the window. A crash of the
/// system may leave the file broken, but then nobody listens there any more
/// either, and the next start takes over from both. One that reads the file too
/// early finds the profile taken and reads it again.
fn write_endpoint(file: &Path, endpoint: &Endpoint) -> std::io::Result<()> {
    // Only the user may read the token.
    diddy_core::private_file::create(file)?.write_all(endpoint.format().as_bytes())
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

fn hand_over(endpoint: &Endpoint, args: &[String]) -> std::io::Result<()> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
    let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.write_all(request(&endpoint.token, args).as_bytes())?;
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
    // A request is a few lines; cap it so nothing can fill the memory.
    (&stream).take(64 * 1024).read_to_string(&mut raw).ok()?;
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

        let args = vec!["--hello".to_owned()];
        assert!(matches!(claim(dir.path(), &args).unwrap(), Start::Handed));
        assert_eq!(starts.recv_timeout(TIMEOUT).unwrap(), args);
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
    fn a_broken_file_is_taken_over() {
        // Cut off, never written to the disk, or something else.
        let broken: [&[u8]; 5] = [b"", b"412", b"41234 ", &[0; 40], b"41234 \xff\xfe\n"];
        for contents in broken {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("instance");
            std::fs::write(&file, contents).unwrap();
            let Start::First(_, token) = claim(dir.path(), &[]).unwrap() else {
                panic!("{contents:?} must not stop the start");
            };
            let written = Endpoint::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
            assert_eq!(written.token, token);
        }
    }

    #[test]
    fn a_file_read_too_early_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        // A Diddy that holds the profile and is about to write its file.
        let other = std::fs::File::create(dir.path().join("profile.lock")).unwrap();
        other.try_lock().unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = Endpoint {
            port: listener.local_addr().unwrap().port(),
            token: "t0ken".into(),
        };
        let (sender, starts) = mpsc::channel();
        serve(listener, endpoint.token.clone(), move |args| {
            sender.send(args).unwrap();
        });
        let file = dir.path().join("instance");
        // With a part of the token, the running Diddy refuses the start.
        let whole = endpoint.format();
        for early in ["", "412", &whole[..whole.len() - 3]] {
            std::fs::write(&file, early).unwrap();
            let args = vec![format!("--after={early}")];
            let started = std::thread::scope(|scope| {
                let start = scope.spawn(|| claim(dir.path(), &args).unwrap());
                std::thread::sleep(Duration::from_millis(100));
                assert!(!start.is_finished(), "it does not wait for the file");
                write_endpoint(&file, &endpoint).unwrap();
                start.join().unwrap()
            });
            assert!(matches!(started, Start::Handed));
            assert_eq!(starts.recv_timeout(TIMEOUT).unwrap(), args);
        }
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
        std::fs::write(dir.path().join("instance"), stale.format()).unwrap();
        let began = Instant::now();
        let Start::First(_, token) = claim(dir.path(), &[]).unwrap() else {
            panic!("a stale file must not stop the start");
        };
        // Windows would try to reach it for two seconds.
        assert!(began.elapsed() < Duration::from_secs(1), "a slow start");
        let written =
            Endpoint::parse(&std::fs::read_to_string(dir.path().join("instance")).unwrap())
                .unwrap();
        assert_eq!(written.token, token);
        assert_ne!(written, stale);
    }
}
