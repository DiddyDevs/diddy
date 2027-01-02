//! The way from a front end to the process that has the profile. If there is none, it is started;
//! if it goes, for example because the desktop app takes over, the next one is looked for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Program, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::command::{Command, Place};
use crate::events::{Event, Filter};
use crate::failure::{Code, Failure, Outcome};
use crate::host::Lines;
use crate::instance;
use crate::wire::{Ask, Hello, Reply, Request, Say};

/// How long a process without a window may take until it listens. It may have to wait for the
/// desktop app to close.
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// The same for the desktop app, which has more to do.
const APP_TIMEOUT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(50);
/// How often a command is sent anew after a lost connection.
const RETRIES: usize = 3;
/// The log of the process without a window, in the profile.
pub const LOG_FILE: &str = "command-line.log";

/// What this program is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// `diddy`: started without a command it is the desktop app.
    App,
    /// The program for computers without a desktop, also called `diddy` where it is installed.
    Slim,
}

/// Starts what is needed.
#[derive(Clone, Debug)]
pub struct Starter {
    pub dir: PathBuf,
    pub flavor: Flavor,
}

/// This program, to start it again. An AppImage unpacks itself for as long as it runs, so the file
/// it runs from is gone when its first process ends.
pub(crate) fn own_program() -> std::io::Result<PathBuf> {
    match std::env::var_os("APPIMAGE") {
        Some(image) => Ok(image.into()),
        None => std::env::current_exe(),
    }
}

/// Starts the program itself if this one was reached through a link, such as the one in
/// `~/.local/bin`: macOS looks for the parts of an app next to the path it was started by. Does not
/// return then.
#[cfg(target_os = "macos")]
pub fn leave_link() {
    use std::os::unix::process::CommandExt as _;
    if let Ok(path) = std::env::current_exe()
        && let Ok(own) = path.canonicalize()
        && own != path
        && path.is_symlink()
    {
        let err = Program::new(own).args(std::env::args_os().skip(1)).exec();
        tracing::warn!("the program behind the link does not start: {err}");
    }
}

impl Starter {
    /// Keep competing launchers out until the host answers. The host takes
    /// its own profile lock, so it must never need this one.
    async fn lock_start(&self, deadline: Instant) -> Outcome<std::fs::File> {
        use diddy_core::private_file;
        use std::fs::TryLockError;

        std::fs::create_dir_all(&self.dir)?;
        let file = private_file::open(&self.dir.join("start.lock"), &private_file::options())?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::Error(err)) => return Err(err.into()),
                Err(TryLockError::WouldBlock) if Instant::now() >= deadline => {
                    return Err(Failure::new(
                        Code::Timeout,
                        "Another Diddy is still starting.",
                    ));
                }
                Err(TryLockError::WouldBlock) => tokio::time::sleep(POLL).await,
            }
        }
    }

    fn background(&self) -> std::io::Result<Child> {
        let log = diddy_core::private_file::create(&self.dir.join(LOG_FILE))?;
        let mut program = Program::new(own_program()?);
        program
            .arg("host")
            .env("DIDDY_PROFILE_DIR", &self.dir)
            .stderr(log);
        spawn(program)
    }

    fn app(&self) -> Outcome<Child> {
        let path = match (std::env::var_os("DIDDY_APP"), self.flavor) {
            (Some(path), _) => path.into(),
            (None, Flavor::App) => own_program()?,
            (None, Flavor::Slim) => installed_app().ok_or_else(no_app)?,
        };
        if cfg!(target_os = "linux")
            && ["DISPLAY", "WAYLAND_DISPLAY"]
                .iter()
                .all(|name| std::env::var_os(name).is_none_or(|value| value.is_empty()))
        {
            return Err(Failure::new(
                Code::NeedsDesktop,
                "This takes the Diddy desktop app, and there is no display to show it on.",
            ));
        }
        let mut program = Program::new(path);
        program
            .env("DIDDY_PROFILE_DIR", &self.dir)
            .stderr(Stdio::null());
        Ok(spawn(program)?)
    }
}

fn no_app() -> Failure {
    Failure::new(
        Code::NeedsDesktop,
        "This takes the Diddy desktop app, which is not installed here (https://diddy.zip). \
         If it is, set DIDDY_APP to its program.",
    )
}

/// Where the desktop app is. It has the same name as this program, which is not meant.
fn installed_app() -> Option<PathBuf> {
    let name = format!("diddy{}", std::env::consts::EXE_SUFFIX);
    let own = std::env::current_exe().ok()?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    // On Windows this program is in a folder of the app's (packaging/windows/diddy.iss).
    let around = own.ancestors().skip(1).take(2).map(PathBuf::from);
    let places: Vec<_> = around
        .chain(std::env::split_paths(&path))
        .chain(cfg!(target_os = "macos").then(|| "/Applications/Diddy.app/Contents/MacOS".into()))
        .map(|dir| dir.join(&name))
        .collect();
    other_than(&own, places)
}

/// The first of `places` with a program that is not `own`, whatever leads to it.
fn other_than(own: &Path, places: Vec<PathBuf>) -> Option<PathBuf> {
    let own = own.canonicalize().ok()?;
    places
        .into_iter()
        .find(|place| place.is_file() && place.canonicalize().is_ok_and(|place| place != own))
}

/// Starts a program that outlives this one and does not hear its Ctrl-C.
fn spawn(mut program: Program) -> std::io::Result<Child> {
    program.stdin(Stdio::null()).stdout(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        program.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        program.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        keep_own_streams();
    }
    program.spawn()
}

/// Has nothing that is started from here inherit the standard streams of this program. On Windows a
/// new process gets every handle that can be inherited, whatever it is told to use as its streams.
/// Whoever reads our output to its end would wait for the process in the background to end.
#[cfg(windows)]
fn keep_own_streams() {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::{
        HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
    };
    let streams = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for stream in streams.into_iter().filter(|stream| !stream.is_null()) {
        // SAFETY: changes a flag of a handle of this process that stays open as long as it runs.
        // For one that is not valid it fails, which leaves things as they were.
        #[allow(unsafe_code)]
        let _ =
            unsafe { SetHandleInformation(HANDLE(stream), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
    }
}

/// Waits for a child when it ends, so that none stays as a zombie of a server that runs for long.
fn reap(mut child: Child) {
    let _ = std::thread::Builder::new()
        .name("reap".into())
        .spawn(move || child.wait());
}

/// One connection.
struct Connection {
    hello: Hello,
    requests: mpsc::Sender<String>,
    /// Who waits for which answer. Dropped with the connection, which tells them that it is gone.
    waiting: Arc<Mutex<HashMap<u64, mpsc::UnboundedSender<Say>>>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

impl Connection {
    async fn open(stream: std::net::TcpStream) -> std::io::Result<Self> {
        stream.set_nonblocking(true)?;
        let stream = tokio::net::TcpStream::from_std(stream)?;
        let (reading, mut writing) = stream.into_split();
        let mut lines = Lines::new(reading);
        let hello = tokio::time::timeout(Duration::from_secs(5), lines.next())
            .await??
            .ok_or(std::io::ErrorKind::UnexpectedEof)?;
        let hello = serde_json::from_str(&hello)?;
        let (requests, mut outgoing) = mpsc::channel::<String>(16);
        tokio::spawn(async move {
            while let Some(mut line) = outgoing.recv().await {
                line.push('\n');
                if writing.write_all(line.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let waiting: Arc<Mutex<HashMap<u64, mpsc::UnboundedSender<Say>>>> = Arc::default();
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (answers, over) = (waiting.clone(), closed.clone());
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next().await {
                let Ok(Reply { id, say }) = serde_json::from_str(&line) else {
                    break;
                };
                let mut answers = answers.lock().unwrap_or_else(PoisonError::into_inner);
                // Who has got what they wanted has dropped their end.
                if let Some(waiting) = answers.get(&id)
                    && waiting.send(say).is_err()
                {
                    answers.remove(&id);
                }
            }
            over.store(true, Ordering::Release);
            answers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        });
        Ok(Self {
            hello,
            requests,
            waiting,
            closed,
        })
    }

    fn is_open(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    /// Sends a request; the answers come until the connection is gone.
    async fn ask(&self, ask: Ask) -> Option<mpsc::UnboundedReceiver<Say>> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (sender, answers) = mpsc::unbounded_channel();
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, sender);
        if !self.is_open() {
            // Closed just before, so nobody clears the list any more.
            self.waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            return None;
        }
        let line = serde_json::to_string(&Request { id, ask }).ok()?;
        self.requests.send(line).await.ok()?;
        Some(answers)
    }
}

/// The answer of a wait that ended with its process, or with this program: go on from the same
/// cursor, which the next process answers with all it has. Without one any cursor of another
/// process does that.
pub(crate) fn cut_short(input: &Value) -> Value {
    let cursor = input.get("after").filter(|cursor| cursor.is_string());
    json!({
        "events": [],
        "cursor": cursor.cloned().unwrap_or_else(|| json!("before-0")),
        "gap": true,
    })
}

pub struct Client {
    starter: Starter,
    current: tokio::sync::Mutex<Option<Arc<Connection>>>,
    /// This program started the process without a window.
    started: std::sync::atomic::AtomicBool,
}

impl Client {
    pub fn new(starter: Starter) -> Arc<Self> {
        Arc::new(Self {
            starter,
            current: tokio::sync::Mutex::new(None),
            started: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Connects to whoever has the profile, if anybody.
    async fn dial(&self) -> Option<Connection> {
        let dir = self.starter.dir.clone();
        let stream = tokio::task::spawn_blocking(move || instance::control(&dir)).await;
        Connection::open(stream.ok()?.ok()?).await.ok()
    }

    async fn connection(&self, place: Place) -> Outcome<Arc<Connection>> {
        let mut current = self.current.lock().await;
        let fits = |hello: &Hello| place == Place::Anywhere || hello.desktop;
        if let Some(open) = current.as_ref().filter(|c| c.is_open() && fits(&c.hello)) {
            return Ok(open.clone());
        }
        *current = None;
        let found = match self.dial().await {
            // One from before an update speaks another language.
            Some(old) if !old.hello.desktop && old.hello.version != env!("CARGO_PKG_VERSION") => {
                if let Some(mut answer) = old.ask(Ask::Stop).await {
                    answer.recv().await;
                }
                None
            }
            found => found.filter(|found| fits(&found.hello)),
        };
        let connection = match found {
            Some(connection) => connection,
            None => self.start(place).await?,
        };
        let connection = Arc::new(connection);
        *current = Some(connection.clone());
        Ok(connection)
    }

    async fn start(&self, place: Place) -> Outcome<Connection> {
        let _launch;
        let (mut child, wait) = match place {
            Place::Anywhere => {
                _launch = self
                    .starter
                    .lock_start(Instant::now() + START_TIMEOUT)
                    .await?;
                // Another client may have started a host since our first dial.
                // A redundant child could otherwise claim the profile after stop.
                if let Some(found) = self.dial().await
                    && (found.hello.desktop || found.hello.version == env!("CARGO_PKG_VERSION"))
                {
                    return Ok(found);
                }
                self.started.store(true, Ordering::Relaxed);
                (self.starter.background()?, START_TIMEOUT)
            }
            Place::Desktop => (self.starter.app()?, APP_TIMEOUT),
        };
        let deadline = Instant::now() + wait;
        let mut ended = false;
        loop {
            if let Some(found) = self.dial().await
                && (place == Place::Anywhere || found.hello.desktop)
            {
                if !ended {
                    reap(child);
                }
                return Ok(found);
            }
            if !ended && let Some(status) = child.try_wait()? {
                ended = true;
                // One that finds another process there ends well; that one answers in a moment.
                if !status.success() {
                    if place == Place::Desktop {
                        return Err(Failure::new(
                            Code::NeedsDesktop,
                            "The Diddy desktop app ended right after its start. If another \
                             program was started, set DIDDY_APP to the app's.",
                        ));
                    }
                    let log = self.starter.dir.join(LOG_FILE);
                    let said = std::fs::read_to_string(&log).unwrap_or_default();
                    let last = said.lines().last().unwrap_or("it did not say why");
                    return Err(Failure::new(
                        Code::Failed,
                        format!("Diddy could not start: {last} (log: {})", log.display()),
                    ));
                }
            }
            if Instant::now() >= deadline {
                if !ended {
                    reap(child);
                }
                return Err(Failure::new(
                    Code::Timeout,
                    "Diddy has started, but does not answer.",
                ));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Runs a command, wherever it can run.
    pub async fn call(
        &self,
        command: &Command,
        account: Option<String>,
        mut input: Value,
    ) -> Outcome {
        if command.has_field("key") && input.get("key").is_none_or(Value::is_null) {
            // So that trying again after a lost connection sends nothing twice.
            let key = format!("auto-{:032x}", rand::random::<u128>());
            if let Some(input) = input.as_object_mut() {
                input.insert("key".into(), json!(key));
            }
        }
        let mut tries = 0;
        loop {
            let connection = self.connection(command.place).await?;
            let ask = Ask::Run {
                command: command.name.to_owned(),
                account: account.clone(),
                input: input.clone(),
            };
            let answer = match connection.ask(ask).await {
                Some(mut answers) => answers.recv().await,
                // Not even sent.
                None => Some(Say::Leaving),
            };
            tries += 1;
            match answer {
                Some(Say::Result(result)) => return Ok(result),
                Some(Say::Error(failure)) => return Err(failure),
                Some(Say::Leaving) if tries <= RETRIES => tokio::time::sleep(POLL).await,
                None if command.waits => return Ok(cut_short(&input)),
                // Not in the desktop app: whoever closed it does not want it back.
                None if command.repeatable
                    && command.place == Place::Anywhere
                    && tries <= RETRIES =>
                {
                    tokio::time::sleep(POLL).await;
                }
                _ => {
                    return Err(Failure::new(
                        Code::Interrupted,
                        "Diddy ended while it worked on this. Look whether it has happened before \
                         you try again.",
                    ));
                }
            }
        }
    }

    /// The events from `after` on, or from now, through however many processes it takes. Ends when
    /// the receiver is dropped or no process can be had.
    pub fn watch(
        self: &Arc<Self>,
        account: Option<String>,
        filter: Filter,
        mut after: Option<String>,
    ) -> mpsc::Receiver<Outcome<Event>> {
        let (sender, receiver) = mpsc::channel(64);
        let client = self.clone();
        tokio::spawn(async move {
            loop {
                let ask = Ask::Watch {
                    account: account.clone(),
                    filter: filter.clone(),
                    after: after.clone(),
                };
                let answers = match client.connection(Place::Anywhere).await {
                    Ok(connection) => connection.ask(ask).await,
                    Err(failure) => {
                        let _ = sender.send(Err(failure)).await;
                        return;
                    }
                };
                let Some(mut answers) = answers else {
                    tokio::time::sleep(POLL).await;
                    continue;
                };
                loop {
                    let said = tokio::select! {
                        () = sender.closed() => return,
                        said = answers.recv() => said,
                    };
                    match said {
                        Some(Say::Event(event)) => {
                            after = Some(event.cursor.clone());
                            if sender.send(Ok(*event)).await.is_err() {
                                return;
                            }
                        }
                        // Where it begins, so that nothing is lost before the first event.
                        Some(Say::Result(cursor)) => {
                            after = cursor.as_str().map(str::to_owned).or(after);
                        }
                        Some(Say::Error(failure)) => {
                            let _ = sender.send(Err(failure)).await;
                            return;
                        }
                        Some(Say::Leaving) | None => break,
                    }
                }
                tokio::time::sleep(POLL).await;
            }
        });
        receiver
    }

    /// Ends the process without a window, if there is one. `false` if there is none, or only the
    /// desktop app.
    pub async fn stop(&self) -> bool {
        let Some(connection) = self.dial().await else {
            return false;
        };
        let Some(mut answer) = connection.ask(Ask::Stop).await else {
            return false;
        };
        matches!(answer.recv().await, Some(Say::Result(said)) if said["stopping"] == true)
    }

    /// Ends the process without a window that this program started, and waits for it: a container
    /// stops what is left in it without asking.
    pub async fn stop_own(&self) {
        if !self.started.load(Ordering::Relaxed) || !self.stop().await {
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(12);
        while diddy_core::profile_lock::claim(&self.starter.dir)
            == diddy_core::profile_lock::Claim::Taken
            && Instant::now() < deadline
        {
            tokio::time::sleep(POLL).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::events::Events;

    #[tokio::test]
    async fn only_one_client_can_start_a_host_per_profile_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let starter = Starter {
            dir: dir.path().into(),
            flavor: Flavor::Slim,
        };
        let first = starter.lock_start(Instant::now()).await.unwrap();
        assert_eq!(
            starter.lock_start(Instant::now()).await.unwrap_err().code,
            Code::Timeout
        );
        drop(first);
        assert!(starter.lock_start(Instant::now()).await.is_ok());
    }

    #[test]
    fn the_app_is_not_this_program_under_the_same_name() {
        let dir = tempfile::tempdir().unwrap();
        let place = |name: &str| {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            folder.join("diddy")
        };
        let (own, app, nothing) = (place("own"), place("app"), place("nothing"));
        std::fs::write(&own, "").unwrap();
        std::fs::write(&app, "").unwrap();
        // The same file by another way.
        let again = dir.path().join("app").join("..").join("own").join("diddy");
        let places = vec![own.clone(), again.clone(), nothing, app.clone()];
        assert_eq!(other_than(&own, places), Some(app));
        assert_eq!(other_than(&own, vec![own.clone(), again]), None);
    }

    #[test]
    fn a_wait_that_was_cut_short_goes_on_with_all_there_is() {
        let next = Arc::new(Events::new("new".into()));
        for input in [
            json!({}),
            json!({ "after": null }),
            json!({ "after": "old-7" }),
        ] {
            let answer = cut_short(&input);
            assert_eq!(answer["gap"], true);
            let cursor = answer["cursor"].as_str().unwrap();
            assert!(
                next.follow(Filter::default(), Some(cursor)).lost(),
                "{cursor}"
            );
        }
        assert_eq!(cut_short(&json!({ "after": "old-7" }))["cursor"], "old-7");
    }
}
