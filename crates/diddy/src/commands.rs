//! The desktop app as the process that runs the commands of the command line, of agents and of
//! automations (`diddy_cli`), while it has the profile.

use std::net::TcpStream;
use std::sync::Arc;
use std::sync::OnceLock;

use async_channel::Sender;
use diddy_cli::failure::{Code, Failure, Outcome};
use diddy_cli::host::{Engine, Gate, Owner};
use diddy_cli::terminal;
use diddy_core::Core;

use diddy_ui::automation::{self, Observer, Refusal, Terminal, TerminalCommand};
use futures_util::future::BoxFuture;
use gpui::App;
use serde_json::Value;

/// What the commands need from the thread of the app.
enum Ask {
    Cores(Sender<Vec<Core>>),
    Run(&'static str, Value, Sender<Outcome>),
}

struct Desktop {
    asks: Sender<Ask>,
}

fn closing() -> Failure {
    Failure::new(Code::Interrupted, "Diddy is closing.")
}

impl Owner for Desktop {
    fn is_desktop(&self) -> bool {
        true
    }

    fn cores(&self) -> BoxFuture<'_, Vec<Core>> {
        Box::pin(async {
            let (reply, answer) = async_channel::bounded(1);
            let _ = self.asks.send(Ask::Cores(reply)).await;
            answer.recv().await.unwrap_or_default()
        })
    }

    fn open(&self, _: String) -> BoxFuture<'_, Outcome<Core>> {
        Box::pin(async {
            Err(Failure::new(
                Code::NeedsUser,
                "This account does not run in the desktop app. Open it there once; signing in to \
                 another account is done there too.",
            ))
        })
    }

    fn on_desktop(&self, command: &'static str, input: Value) -> BoxFuture<'_, Outcome> {
        Box::pin(async move {
            let (reply, answer) = async_channel::bounded(1);
            let ask = Ask::Run(command, input, reply);
            self.asks.send(ask).await.map_err(|_| closing())?;
            answer.recv().await.unwrap_or_else(|_| Err(closing()))
        })
    }

    fn stop(&self) -> bool {
        false
    }
}

/// The app does not wait for commands when it closes.
struct Open;

impl Gate for Open {
    fn begin(&self) -> bool {
        true
    }

    fn finish(&self) {}
}

/// Hands connections to the thread that talks with them, which starts with the first one: most
/// people never have any.
pub struct Commands {
    engine: Arc<Engine>,
    streams: OnceLock<tokio::sync::mpsc::UnboundedSender<TcpStream>>,
}

impl Commands {
    pub fn talk(&self, stream: TcpStream) {
        let streams = self.streams.get_or_init(|| {
            let (streams, incoming) = tokio::sync::mpsc::unbounded_channel();
            let engine = self.engine.clone();
            let started = std::thread::Builder::new()
                .name("diddy-commands".into())
                .spawn(move || listen(&engine, incoming));
            if let Err(err) = started {
                tracing::error!("commands cannot be taken: {err}");
            }
            streams
        });
        let _ = streams.send(stream);
    }
}

fn listen(engine: &Arc<Engine>, mut incoming: tokio::sync::mpsc::UnboundedReceiver<TcpStream>) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!("commands cannot be taken: {err}");
            return;
        }
    };
    runtime.block_on(async {
        while let Some(stream) = incoming.recv().await {
            let stream = stream
                .set_nonblocking(true)
                .and_then(|()| tokio::net::TcpStream::from_std(stream));
            match stream {
                Ok(stream) => {
                    tokio::spawn(engine.clone().serve(stream, Arc::new(Open)));
                }
                Err(err) => tracing::warn!("a connection cannot be used: {err}"),
            }
        }
    });
}

/// Prepares the app for commands. Before `diddy_ui::init`, whose accounts are observed.
pub fn init(cx: &mut App) -> Commands {
    let (asks, asked) = async_channel::unbounded();
    let engine = Engine::new(Arc::new(Desktop { asks }));
    let observing = engine.clone();
    cx.set_global(Observer(Box::new(move |core, event| {
        observing.observe(core, event);
    })));
    cx.set_global(TerminalCommand {
        look: || match terminal::look() {
            terminal::Terminal::Ready => Terminal::Ready,
            // Setting it up says what is in the way.
            terminal::Terminal::Missing | terminal::Terminal::Taken(_) => Terminal::Missing,
            terminal::Terminal::Otherwise(how) => Terminal::Otherwise(how.to_owned()),
        },
        set_up: || terminal::set_up().map_err(|failure| failure.message),
    });
    cx.spawn(async move |cx| {
        while let Ok(ask) = asked.recv().await {
            match ask {
                Ask::Cores(reply) => {
                    let _ = reply.try_send(cx.update(|cx| automation::cores(cx)));
                }
                // Side by side: one may wait for somebody to choose a screen.
                Ask::Run(command, input, reply) => cx
                    .spawn(async move |cx| {
                        let done = automation::run(command, input, cx).await;
                        let _ = reply.try_send(done.map_err(failure));
                    })
                    .detach(),
            }
        }
    })
    .detach();
    Commands {
        engine,
        streams: OnceLock::new(),
    }
}

fn failure(refusal: Refusal) -> Failure {
    match refusal {
        Refusal::NotFound(why) => Failure::new(Code::NotFound, why),
        Refusal::Invalid(why) => Failure::invalid(why),
        Refusal::NeedsUser(why) => Failure::new(Code::NeedsUser, why),
        Refusal::Failed(why) => Failure::new(Code::Failed, why),
    }
}
