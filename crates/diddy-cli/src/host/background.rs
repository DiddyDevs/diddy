//! The process without a window. The command line starts it when nobody has the profile; it keeps
//! the accounts in sync while it is needed, so that not every command has to begin with that, and
//! ends by itself (see [`super::life`]).

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use diddy_core::{AppPaths, Core, CoreEvent};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::watch;

use super::life::Life;
use super::{Engine, Gate, Owner};
use crate::failure::{Code, Failure, Outcome};
use crate::instance::{self, Start, Visit, Who};

/// How long it stays once nobody needs it.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// How long the commands that run may take once it has to leave.
const LAST_WORDS: Duration = Duration::from_secs(8);
/// How long closing the stores may take.
const CLOSING: Duration = Duration::from_secs(4);

struct Background {
    root: AppPaths,
    cores: Mutex<Vec<Core>>,
    /// Set after [`Engine::new`], which takes the owner.
    engine: std::sync::OnceLock<std::sync::Weak<Engine>>,
    /// One account is opened at a time.
    opening: tokio::sync::Mutex<()>,
    life: watch::Sender<Life>,
}

impl Background {
    fn cores(&self) -> Vec<Core> {
        self.cores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Starts an account of the profile.
    fn start(&self, paths: AppPaths) -> Outcome<Core> {
        let (core, events) = Core::headless(paths)?;
        self.apply_settings(&core);
        let engine = self.engine.get().cloned().unwrap_or_default();
        let observed = core.clone();
        tokio::spawn(async move {
            while let Ok(event) = events.recv().await {
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                engine.observe(&observed, &event);
                if matches!(event, CoreEvent::Session(_)) {
                    engine.follow(&observed);
                }
            }
        });
        let restoring = core.restore();
        tokio::spawn(async move {
            if let Err(err) = restoring.await {
                tracing::error!("the session could not be opened: {err:#}");
            }
        });
        self.cores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(core.clone());
        Ok(core)
    }

    /// What the user chose in the app holds here too, as far as others notice it.
    fn apply_settings(&self, core: &Core) {
        let settings = match diddy_core::settings::load(&self.root.settings_file()) {
            Ok(settings) => settings,
            Err(err) => {
                tracing::warn!("the settings cannot be read: {err:#}");
                return;
            }
        };
        diddy_proxy::set(&settings.proxy);
        core.set_privacy(
            settings.send_typing_notifications,
            settings.send_read_receipts,
        );
        core.set_message_verified_devices_only(settings.message_verified_devices_only);
    }
}

impl Owner for Background {
    fn is_desktop(&self) -> bool {
        false
    }

    fn cores(&self) -> BoxFuture<'_, Vec<Core>> {
        Box::pin(async { self.cores() })
    }

    fn open(&self, account_id: String) -> BoxFuture<'_, Outcome<Core>> {
        Box::pin(async move {
            let _one = self.opening.lock().await;
            if let Some(core) = self.cores().iter().find(|c| c.account_id() == account_id) {
                return Ok(core.clone());
            }
            self.start(self.root.for_account(&account_id))
        })
    }

    fn on_desktop(&self, _: &'static str, _: Value) -> BoxFuture<'_, Outcome> {
        Box::pin(async {
            Err(Failure::new(
                Code::NeedsDesktop,
                "This takes the Diddy desktop app.",
            ))
        })
    }

    fn stop(&self) -> bool {
        self.life.send_modify(Life::leave);
        true
    }
}

impl Gate for watch::Sender<Life> {
    fn begin(&self) -> bool {
        let mut begun = false;
        self.send_modify(|life| begun = life.begin());
        begun
    }

    fn finish(&self) {
        self.send_modify(Life::finish);
    }
}

/// Runs until nobody needs it. Returns at once if somebody has the profile already.
pub async fn run(root: AppPaths) -> anyhow::Result<()> {
    let dir = root.root_dir().to_path_buf();
    let claimed = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || instance::claim(&dir, Who::Background)).await??
    };
    let (listener, token) = match claimed {
        Start::First(listener, token) => (listener, token),
        Start::Handed => return Ok(()),
        // It sends no arguments that could be too large.
        Start::Busy | Start::TooLarge => {
            anyhow::bail!("another Diddy has this profile and does not answer")
        }
    };
    let life = watch::Sender::new(Life::default());
    let background = Arc::new(Background {
        root: root.clone(),
        cores: Mutex::default(),
        engine: std::sync::OnceLock::new(),
        opening: tokio::sync::Mutex::new(()),
        life: life.clone(),
    });
    let engine = Engine::new(background.clone());
    let _ = background.engine.set(Arc::downgrade(&engine));
    let paths = diddy_core::accounts::startup_paths(&root);
    background.start(paths)?;

    let runtime = tokio::runtime::Handle::current();
    let visits = life.clone();
    let host = engine.clone();
    instance::serve(listener, token.clone(), true, move |visit| match visit {
        Visit::Start(_) => visits.send_modify(Life::leave),
        Visit::Control(stream) => {
            let mut open = false;
            visits.send_modify(|life| open = life.connect());
            if open {
                runtime.spawn(talk(host.clone(), stream, visits.clone()));
            }
        }
    });
    tracing::info!("ready for commands");
    stay(&life).await;
    leave(&dir, &token, &life, &background).await;
    Ok(())
}

async fn talk(engine: Arc<Engine>, stream: std::net::TcpStream, life: watch::Sender<Life>) {
    let ready = stream
        .set_nonblocking(true)
        .and_then(|()| tokio::net::TcpStream::from_std(stream));
    match ready {
        Ok(stream) => engine.serve(stream, Arc::new(life.clone())).await,
        Err(err) => tracing::warn!("a connection cannot be used: {err}"),
    }
    life.send_modify(Life::disconnect);
}

/// Resolves when it has to leave.
async fn stay(life: &watch::Sender<Life>) {
    let mut changes = life.subscribe();
    let mut signal = std::pin::pin!(crate::terminate());
    loop {
        let (leaving, timer) = {
            let life = changes.borrow_and_update();
            (life.is_leaving(), life.idle_timer())
        };
        if leaving {
            return;
        }
        let idle = async {
            match timer {
                Some(_) => tokio::time::sleep(IDLE).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { return },
            () = idle => if let Some(timer) = timer {
                life.send_modify(|life| life.idle_over(timer));
            },
            () = &mut signal => life.send_modify(Life::leave),
        }
    }
}

async fn leave(dir: &Path, token: &str, life: &watch::Sender<Life>, background: &Background) {
    tracing::info!("leaving");
    // From now on others look for another process, or start one that waits for the profile.
    instance::release(dir, token);
    let mut changes = life.subscribe();
    if tokio::time::timeout(LAST_WORDS, changes.wait_for(Life::is_over))
        .await
        .is_err()
    {
        tracing::warn!("a command takes too long to wait for it");
    }
    let closing = background.cores().into_iter().map(|core| core.shut_down());
    let closed = futures_util::future::join_all(closing);
    if tokio::time::timeout(CLOSING, closed).await.is_err() {
        tracing::warn!("closing the accounts takes too long");
    }
}
