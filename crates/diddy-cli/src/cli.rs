//! The command line.

use std::ffi::OsString;
use std::io::{IsTerminal as _, Read as _, Write as _};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::{Arg, ArgAction, ArgMatches, Command as Clap};
use diddy_core::AppPaths;
use diddy_core::log_filter::HideAuthChallenges;
use serde_json::{Value, json};

use crate::agents::{self, AGENTS, Agent, Entry};
use crate::command::{commands, find};
use crate::events::{EventKind, Filter};
use crate::failure::{Failure, Outcome};
use crate::gateway::{Gateway, allowed};
use crate::link::{Client, Flavor, Starter};
use crate::login::{Login, setting};
use crate::{arguments, http, login, mcp, output, webhook};

/// Where `diddy serve` listens unless told otherwise.
const LISTEN: &str = "127.0.0.1:7878";
/// The token of `diddy serve` in the profile.
const TOKEN_FILE: &str = "serve-token";
/// After this long without an answer a person is told that it is on its way.
const PATIENCE: Duration = Duration::from_millis(1500);

const HELP: &str = "\
Rooms are given by their ID, address or exact name, or by the Matrix ID of a person.
In a terminal the results are for people; for programs, or with --json, they are JSON, and
failures are JSON on the standard error output.

Exit status: 0 done, 1 failed, 2 wrong input, 3 not found or ambiguous, 4 not signed in,
5 needs the desktop app or somebody at the computer, 6 not allowed, 7 unknown outcome.

Agents: `diddy mcp` speaks the Model Context Protocol. Automations: `diddy serve`.";

fn root(flavor: Flavor) -> Clap {
    let account = Arg::new("account")
        .long("account")
        .global(true)
        .value_name("matrix-id")
        .help("Another account than the default one, see `account list`");
    let json = Arg::new("json")
        .long("json")
        .global(true)
        .action(ArgAction::SetTrue)
        .help("JSON also in a terminal");
    let allow = || {
        Arg::new("allow")
            .long("allow")
            .value_name("what")
            .action(ArgAction::Append)
            .help(
                "Allow more than reading and writing messages: media (calls, microphone, camera, \
                 screen), moderate (delete, remove people, leave rooms, change the profile), files \
                 (read and write files of this computer). read-only allows less",
            )
    };
    let agents = || {
        Arg::new("agents")
            .value_name("agent")
            .num_args(0..)
            .value_parser(AGENTS.map(Agent::id))
            .help("Only these")
    };
    let option = |name: &'static str, value: &'static str, help: &'static str| {
        Arg::new(name).long(name).value_name(value).help(help)
    };
    let root = Clap::new("diddy")
        .version(env!("CARGO_PKG_VERSION"))
        .about(match flavor {
            Flavor::App => "Matrix chat and calls. Without a command it opens the app",
            Flavor::Slim => "Matrix chat from the command line, for agents and automations",
        })
        .after_help(HELP)
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(account)
        .arg(json);
    arguments::add_commands(root)
        .mut_subcommand("event", |event| {
            event.subcommand(
                Clap::new("watch")
                    .about("Print every event until it is stopped: a line for people in a terminal, else JSON")
                    .arg(option("room", "room", "Only this room"))
                    .arg(option("from", "matrix-id", "Only what this person does"))
                    .arg(option("after", "cursor", "Go on from this cursor"))
                    .arg(
                        Arg::new("for-me")
                            .long("for-me")
                            .action(ArgAction::SetTrue)
                            .help("Only what names the account, and direct chats"),
                    )
                    .arg(
                        Arg::new("include-own")
                            .long("include-own")
                            .action(ArgAction::SetTrue)
                            .help("Also what the account itself does"),
                    )
                    .arg(
                        Arg::new("kinds")
                            .long("kinds")
                            .value_name("kind")
                            .action(ArgAction::Append)
                            .value_parser(clap::builder::PossibleValuesParser::new(
                                EventKind::ALL.map(EventKind::name),
                            ))
                            .help("Only these kinds; can be given more than once"),
                    ),
            )
        })
        .subcommand(
            Clap::new("login")
                .about("Sign in, with the browser or with a password. Signed in already: add another account")
                .after_help(
                    "Without somebody to ask, DIDDY_HOMESERVER, DIDDY_USER, DIDDY_PASSWORD and \
                     DIDDY_RECOVERY_KEY are taken from the environment, or from the files that \
                     DIDDY_PASSWORD_FILE and so on name.",
                )
                .arg(Arg::new("server").help("The homeserver, e.g. matrix.org"))
                .arg(option("user", "name", "Sign in as this user, with a password")),
        )
        .subcommand(
            Clap::new("recover").about(
                "Verify this device with the recovery key (asked for, or DIDDY_RECOVERY_KEY)",
            ),
        )
        .subcommand(
            Clap::new("logout").about("Sign out").arg(
                Arg::new("locally")
                    .long("locally")
                    .action(ArgAction::SetTrue)
                    .help("Only here, if the homeserver cannot be reached any more"),
            ),
        )
        .subcommand(
            Clap::new("mcp")
                .about("Offer the commands to an agent as an MCP server on the standard input and output")
                .after_help("To have the agents on this computer start it: `mcp install`.")
                .arg(allow())
                .subcommand(
                    Clap::new("install")
                        .about("Add it to Claude Code, Codex and Cursor, as far as they are here")
                        .arg(agents())
                        .arg(allow()),
                )
                .subcommand(
                    Clap::new("uninstall")
                        .about("Take it out of Claude Code, Codex and Cursor again")
                        .arg(agents()),
                ),
        )
        .subcommand(
            Clap::new("serve")
                .about("Offer the commands over HTTP, with events and webhooks, and as an MCP server at /mcp")
                .after_help(
                    "Every option can also be set in the environment: DIDDY_LISTEN, DIDDY_ALLOW, \
                     DIDDY_TOKEN, DIDDY_WEBHOOK, DIDDY_WEBHOOK_SECRET (or, for the secrets, a file \
                     named by DIDDY_TOKEN_FILE and so on). Nobody signed in yet: see `login --help`.",
                )
                .arg(option(
                    "listen",
                    "address",
                    "Where to listen (default 127.0.0.1:7878). Other computers need a proxy with TLS in between",
                ))
                .arg(allow())
                .arg(
                    Arg::new("check")
                        .long("check")
                        .action(ArgAction::SetTrue)
                        .help("Ask the server that runs there whether it is well, and exit"),
                )
                .arg(
                    option("webhook", "url", "Post every event to this address")
                        .action(ArgAction::Append),
                ),
        )
        .subcommand(Clap::new("commands").about("All commands with their inputs as JSON Schema"))
        .subcommand(
            Clap::new("stop").about("End the process that keeps the accounts in sync; it ends by itself after ten minutes"),
        )
        .subcommand(Clap::new("host").hide(true))
}

/// Whether `diddy` was started for a command rather than as the app. Anything else it was always
/// started with (links, `--agent-voice start`) is for the app.
pub fn is_command(args: &[String]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    let option = ["--help", "-h", "--version", "-V", "--json", "--account"];
    let is_word = first.starts_with(|c: char| c.is_ascii_lowercase())
        && first.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
    is_word || option.contains(&first.as_str()) || first.starts_with("--account=")
}

/// Runs the command line `args`, the first of which is the program.
pub fn main(flavor: Flavor, args: Vec<OsString>) -> ExitCode {
    let matches = match root(flavor).try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(err) => {
            // Help and the version are no mistakes, and go to the standard output.
            let _ = err.print();
            return ExitCode::from(u8::try_from(err.exit_code()).unwrap_or(2));
        }
    };
    let json = matches.get_flag("json") || !std::io::stdout().is_terminal();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let outcome = match runtime {
        Ok(runtime) => {
            let outcome = runtime.block_on(run(flavor, &matches, json));
            // Not dropped: that would wait for a read of the terminal that nobody ends.
            runtime.shutdown_background();
            outcome
        }
        Err(err) => Err(err.into()),
    };
    match outcome {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(value)) => {
            let text = if json {
                value.to_string()
            } else {
                output::for_people(&value)
            };
            print(&text)
        }
        Err(failure) => {
            let text = if json {
                json!({ "error": failure }).to_string()
            } else {
                failure.message.clone()
            };
            let _ = writeln!(std::io::stderr(), "{text}");
            ExitCode::from(failure.code.exit())
        }
    }
}

/// Writes a line. Whoever closes the pipe early (`| head`) has read enough.
fn print(text: &str) -> ExitCode {
    let mut out = std::io::stdout().lock();
    match writeln!(out, "{text}").and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn log(default: &str) {
    use tracing_subscriber::filter::FilterExt as _;
    use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};
    use tracing_subscriber::util::SubscriberInitExt as _;

    let filter = std::env::var("DIDDY_LOG").unwrap_or_else(|_| default.to_owned());
    let filter = tracing_subscriber::EnvFilter::new(filter).and(HideAuthChallenges);
    // The standard output belongs to the results, and in `diddy mcp` to the protocol.
    let output = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .with_filter(filter);
    let _ = tracing_subscriber::registry().with(output).try_init();
}

fn read_stdin() -> std::io::Result<String> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    Ok(text)
}

async fn run(flavor: Flavor, matches: &ArgMatches, json: bool) -> Outcome<Option<Value>> {
    let paths = match std::env::var_os("DIDDY_PROFILE_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => AppPaths::in_dir(std::path::absolute(dir)?),
        None => AppPaths::from_system()?,
    };
    let account = matches.get_one::<String>("account").cloned();
    let (name, matches) = matches
        .subcommand()
        .ok_or_else(|| Failure::invalid("Which command? See --help."))?;
    if name == "host" {
        log("info,matrix_sdk=warn,matrix_sdk_ui=warn");
        diddy_keychain::install();
        diddy_core::set_device_display_name("Diddy command line");
        crate::host::background::run(paths).await?;
        return Ok(None);
    }
    log(if name == "serve" {
        "info,rmcp=warn"
    } else {
        "error"
    });
    let client = Client::new(Starter {
        dir: paths.root_dir().to_path_buf(),
        flavor,
    });
    match name {
        "login" => {
            let login = Login {
                server: matches.get_one::<String>("server").cloned(),
                user: matches.get_one::<String>("user").cloned(),
                ..Login::default()
            };
            login::talk(&client, login).await.map(Some)
        }
        "recover" => login::recover(&client, account).await.map(Some),
        "logout" => {
            let input = json!({ "locally": matches.get_flag("locally") });
            let command = find("login.out").expect("a command of the sign-in");
            client.call(command, account, input).await.map(Some)
        }
        "mcp" if matches.subcommand().is_some() => {
            let (verb, matches) = matches.subcommand().expect("just seen");
            change_agents(verb == "install", matches, account).map(Some)
        }
        "mcp" => {
            let gateway = gateway(client, matches, account)?;
            mcp::on_stdio(gateway).await?;
            Ok(None)
        }
        "serve" => serve(client, &paths, matches, account).await.map(|()| None),
        "commands" => {
            let commands: Vec<_> = commands()
                .iter()
                .filter(|c| c.permission != crate::command::Permission::Person)
                .map(crate::describe)
                .collect();
            Ok(Some(commands.into()))
        }
        "stop" => Ok(Some(json!({ "stopped": client.stop().await }))),
        "event" if matches.subcommand_name() == Some("watch") => {
            let watch = matches.subcommand_matches("watch").expect("just seen");
            watch_events(&client, watch, account, json)
                .await
                .map(|()| None)
        }
        name => {
            let (name, matches) = match matches.subcommand() {
                Some((verb, matches)) => (format!("{name}.{verb}"), matches),
                None => (name.to_owned(), matches),
            };
            let command = find(&name)
                .ok_or_else(|| Failure::invalid(format!("There is no command {name}.")))?;
            let input = arguments::input(command, matches, read_stdin)?;
            let call = client.call(command, account, input);
            let outcome = if !json && !command.waits && std::io::stderr().is_terminal() {
                with_a_word(call).await
            } else {
                call.await
            };
            outcome.map(Some)
        }
    }
}

/// Runs `call`, and says that it is on its way when no answer came for a moment: the first
/// command after a pause starts a process and waits for the sync.
async fn with_a_word<T>(call: impl Future<Output = T>) -> T {
    let mut call = std::pin::pin!(call);
    tokio::select! {
        outcome = &mut call => return outcome,
        () = tokio::time::sleep(PATIENCE) => {}
    }
    let _ = writeln!(std::io::stderr(), "Connecting …");
    call.await
}

/// The kinds `event watch` was asked for.
fn kinds(matches: &ArgMatches) -> Vec<EventKind> {
    let words = matches.get_many::<String>("kinds").into_iter().flatten();
    words
        .filter_map(|word| EventKind::ALL.into_iter().find(|kind| kind.name() == word))
        .collect()
}

/// The values of an option, or what the environment says.
fn list(matches: &ArgMatches, name: &str, variable: &str) -> Vec<String> {
    match matches.get_many::<String>(name) {
        Some(values) => values.cloned().collect(),
        None => setting(variable).into_iter().collect(),
    }
}

fn gateway(client: Arc<Client>, matches: &ArgMatches, account: Option<String>) -> Outcome<Gateway> {
    let allowed = allowed(&list(matches, "allow", "DIDDY_ALLOW")).map_err(Failure::invalid)?;
    let account = account.or_else(|| setting("DIDDY_ACCOUNT"));
    Ok(Gateway::new(client, allowed, account))
}

/// `diddy mcp install` and `diddy mcp uninstall`
fn change_agents(add: bool, matches: &ArgMatches, account: Option<String>) -> Outcome {
    let chosen: Vec<Agent> = matches
        .get_many::<String>("agents")
        .into_iter()
        .flatten()
        .filter_map(|id| AGENTS.into_iter().find(|agent| agent.id() == id))
        .collect();
    if !add {
        return agents::change_all(&chosen, None);
    }
    if std::env::var_os("FLATPAK_ID").is_some() {
        return Err(Failure::invalid(
            "The Flatpak cannot reach the settings of other programs. Add an MCP server with the \
             command `flatpak run app.diddy.Diddy mcp` to your agent.",
        ));
    }
    let words: Vec<String> = matches
        .get_many::<String>("allow")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    // Wrong words are told now and not by an agent that cannot start the server.
    allowed(&words).map_err(Failure::invalid)?;
    let mut entry = Entry::new(
        &crate::terminal::lasting_program()?,
        &words,
        account.as_deref(),
    )?;
    // An agent does not have the environment of this terminal.
    if let Some(dir) = std::env::var_os("DIDDY_PROFILE_DIR").filter(|dir| !dir.is_empty()) {
        let dir = std::path::absolute(dir)?.to_string_lossy().into_owned();
        entry.env.push(("DIDDY_PROFILE_DIR".to_owned(), dir));
    }
    agents::change_all(&chosen, Some(&entry))
}

async fn watch_events(
    client: &Arc<Client>,
    matches: &ArgMatches,
    account: Option<String>,
    json: bool,
) -> Outcome<()> {
    let filter = Filter {
        room: matches.get_one::<String>("room").cloned(),
        from: matches.get_one::<String>("from").cloned(),
        for_me: matches.get_flag("for-me"),
        include_own: matches.get_flag("include-own"),
        kinds: kinds(matches),
    };
    let after = matches.get_one::<String>("after").cloned();
    let mut events = client.watch(account, filter, after);
    while let Some(event) = events.recv().await {
        let event = event?;
        let line = if json {
            json!(event).to_string()
        } else {
            output::event(&event)
        };
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
    Ok(())
}

/// The token from the environment, or the one of this profile, made when it is first needed.
fn serve_token(paths: &AppPaths) -> Outcome<(String, Option<std::path::PathBuf>)> {
    if let Some(token) = setting("DIDDY_TOKEN") {
        return Ok((token, None));
    }
    let file = paths.root_dir().join(TOKEN_FILE);
    if let Ok(token) = std::fs::read_to_string(&file)
        && !token.trim().is_empty()
    {
        return Ok((token.trim().to_owned(), Some(file)));
    }
    let token = hex::encode(rand::random::<[u8; 32]>());
    std::fs::create_dir_all(paths.root_dir())?;
    diddy_core::private_file::write(&file, format!("{token}\n"))?;
    Ok((token, Some(file)))
}

async fn serve(
    client: Arc<Client>,
    paths: &AppPaths,
    matches: &ArgMatches,
    account: Option<String>,
) -> Outcome<()> {
    let address = matches
        .get_one::<String>("listen")
        .cloned()
        .or_else(|| setting("DIDDY_LISTEN"))
        .unwrap_or_else(|| LISTEN.to_owned());
    if matches.get_flag("check") {
        return http::check(&address).await;
    }
    let gateway = gateway(client.clone(), matches, account)?;
    let (token, file) = serve_token(paths)?;
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .map_err(|err| Failure::invalid(format!("Cannot listen on {address}: {err}")))?;
    let address = listener.local_addr()?;
    if http::is_public(&address) {
        tracing::warn!(
            "others can reach {address}: the token goes over the net as it is, so put a proxy with TLS in front"
        );
    }
    match file {
        Some(file) => tracing::info!("the token is in {}", file.display()),
        None => tracing::info!("the token is the one in DIDDY_TOKEN"),
    }
    let ready = client.clone();
    let account = gateway.account.clone();
    let webhooks = list(matches, "webhook", "DIDDY_WEBHOOK");
    // Beside the server, which answers from the first moment on, if only that nobody is signed in.
    let preparing = tokio::spawn(async move {
        if let Err(why) = login::from_environment(&ready).await {
            tracing::error!("signing in failed: {why}");
        }
        for url in webhooks {
            let events = ready.watch(account.clone(), Filter::default(), None);
            tokio::spawn(webhook::post(url, setting("DIDDY_WEBHOOK_SECRET"), events));
        }
    });
    tracing::info!("listening on http://{address}");
    http::Server::new(gateway, token)
        .listen(listener, crate::terminate())
        .await;
    tracing::info!("stopping");
    preparing.abort();
    client.stop_own().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_command_line_is_sound() {
        for flavor in [Flavor::App, Flavor::Slim] {
            root(flavor).debug_assert();
        }
    }

    #[test]
    fn every_command_is_told_from_a_start_of_the_app() {
        let is = |args: &[&str]| {
            is_command(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
        };
        for command in root(Flavor::App).get_subcommands() {
            assert!(is(&[command.get_name()]), "{}", command.get_name());
        }
        assert!(is(&["--help"]) && is(&["--account", "@a:x", "status"]));
        for start in [
            &[][..],
            &["--agent-voice", "start"],
            &["--debug-line"],
            &["matrix:r/lounge:example.org"],
            &["https://matrix.to/#/!a:x"],
            &["-psn_0_12345"],
        ] {
            assert!(!is(start), "{start:?}");
        }
    }

    #[test]
    fn event_watch_takes_the_kinds() {
        let matches = root(Flavor::Slim)
            .try_get_matches_from([
                "diddy",
                "event",
                "watch",
                "--kinds",
                "message",
                "--kinds",
                "call_ended",
            ])
            .unwrap();
        let watch = matches
            .subcommand_matches("event")
            .and_then(|event| event.subcommand_matches("watch"))
            .unwrap();
        assert_eq!(kinds(watch), [EventKind::Message, EventKind::CallEnded]);
        assert!(
            root(Flavor::Slim)
                .try_get_matches_from(["diddy", "event", "watch", "--kinds", "other"])
                .is_err()
        );
    }

    #[test]
    fn a_token_stays_the_same_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::in_dir(dir.path());
        let (token, file) = serve_token(&paths).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(serve_token(&paths).unwrap().0, token);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(file.unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        #[cfg(not(unix))]
        assert!(file.unwrap().exists());
    }
}
