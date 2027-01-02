//! Signing in from a terminal, also on a computer that only has one: the browser may run on
//! another computer, and a container gets everything from its environment.

use std::io::{IsTerminal as _, Write as _};
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::AsyncBufReadExt as _;

use crate::command::find;
use crate::failure::{Code, Failure, Outcome};
use crate::link::Client;

/// What `diddy login` was given.
#[derive(Clone, Debug, Default)]
pub struct Login {
    pub server: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub recovery_key: Option<String>,
}

async fn run(client: &Client, name: &str, account: Option<String>, input: Value) -> Outcome {
    let command = find(name).expect("a command of the sign-in");
    client.call(command, account, input).await
}

/// A setting from the environment, or from the file that `<name>_FILE` names, as containers get
/// their secrets.
pub fn setting(name: &str) -> Option<String> {
    let value = match std::env::var_os(format!("{name}_FILE")) {
        Some(path) => match std::fs::read_to_string(&path) {
            Ok(text) => Some(text.trim_end().to_owned()),
            Err(err) => {
                tracing::error!("{name}_FILE cannot be read: {err}");
                None
            }
        },
        None => std::env::var(name).ok(),
    };
    value.filter(|value| !value.is_empty())
}

impl Login {
    /// What is not given on the command line comes from the environment.
    pub fn or_environment(self) -> Self {
        Self {
            server: self.server.or_else(|| setting("DIDDY_HOMESERVER")),
            user: self.user.or_else(|| setting("DIDDY_USER")),
            password: self.password.or_else(|| setting("DIDDY_PASSWORD")),
            recovery_key: self.recovery_key.or_else(|| setting("DIDDY_RECOVERY_KEY")),
        }
    }
}

/// Signs in with a password that the environment has, for a server that starts for the first time.
/// Does nothing if somebody is signed in or nothing is given.
pub async fn from_environment(client: &Client) -> Outcome<()> {
    let login = Login::default().or_environment();
    let (Some(user), Some(password)) = (login.user, login.password) else {
        return Ok(());
    };
    let status = run(client, "status", None, json!({})).await?;
    if status["signed_in"] == true {
        return Ok(());
    }
    let server = login.server.or_else(|| server_of(&user)).ok_or_else(|| {
        Failure::invalid("DIDDY_HOMESERVER is missing, and DIDDY_USER does not name it.")
    })?;
    let input = json!({ "server": server, "user": user, "password": password });
    let signed_in = run(client, "login.password", None, input).await?;
    tracing::info!(
        "signed in as {}",
        signed_in["user_id"].as_str().unwrap_or("?")
    );
    if let Some(key) = login.recovery_key {
        run(client, "login.recover", None, json!({ "key": key })).await?;
        tracing::info!("this device is verified");
    }
    Ok(())
}

/// The server in `@anna:example.org`.
fn server_of(user: &str) -> Option<String> {
    let (_, server) = user.strip_prefix('@')?.split_once(':')?;
    Some(server.to_owned())
}

fn say(text: &str) {
    let mut err = std::io::stderr();
    let _ = writeln!(err, "{text}");
}

/// Asks at the terminal.
async fn ask(question: &str, secret: bool) -> Outcome<String> {
    if !std::io::stdin().is_terminal() {
        return Err(Failure::invalid(format!(
            "{question}: there is nobody to ask. See `diddy login --help`."
        )));
    }
    let question = format!("{question}: ");
    let answer = tokio::task::spawn_blocking(move || {
        if secret {
            return rpassword::prompt_password(question);
        }
        eprint_flush(&question)?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(line)
    });
    let answer = answer
        .await
        .map_err(|err| Failure::from(anyhow::Error::new(err)))??;
    Ok(answer.trim().to_owned())
}

fn eprint_flush(text: &str) -> std::io::Result<()> {
    let mut err = std::io::stderr();
    write!(err, "{text}")?;
    err.flush()
}

/// The conversation of `diddy login`.
pub async fn talk(client: &Arc<Client>, login: Login) -> Outcome {
    let login = login.or_environment();
    let server = match login
        .server
        .or_else(|| login.user.as_deref().and_then(server_of))
    {
        Some(server) => server,
        None => ask("Homeserver (e.g. matrix.org)", false).await?,
    };
    let options = run(client, "login.options", None, json!({ "server": server })).await?;
    let by_password = login.user.is_some() || options["browser"] != true;
    let signed_in = if by_password {
        if options["password"] != true {
            return Err(Failure::invalid(format!(
                "{server} takes no passwords. Leave out --user to sign in with the browser."
            )));
        }
        let user = match login.user {
            Some(user) => user,
            None => ask("User name", false).await?,
        };
        let password = match login.password {
            Some(password) => password,
            None => ask("Password", true).await?,
        };
        let input = json!({ "server": server, "user": user, "password": password });
        run(client, "login.password", None, input).await?
    } else {
        in_browser(client, &server).await?
    };
    let account = signed_in["account"].as_str().map(str::to_owned);
    say(&format!(
        "Signed in as {}.",
        signed_in["user_id"].as_str().unwrap_or("?")
    ));
    let key = match login.recovery_key {
        Some(key) => key,
        None if std::io::stdin().is_terminal() => {
            say(
                "With the recovery key this device can read older encrypted messages, and others see that it is yours.",
            );
            ask("Recovery key (empty: later, with `diddy recover`)", true).await?
        }
        None => String::new(),
    };
    if !key.is_empty() {
        run(client, "login.recover", account, json!({ "key": key })).await?;
        say("This device is verified.");
    }
    Ok(signed_in)
}

/// `diddy recover`
pub async fn recover(client: &Client, account: Option<String>) -> Outcome {
    let key = match setting("DIDDY_RECOVERY_KEY") {
        Some(key) => key,
        None => ask("Recovery key", true).await?,
    };
    run(client, "login.recover", account, json!({ "key": key })).await
}

async fn in_browser(client: &Arc<Client>, server: &str) -> Outcome {
    let begun = run(client, "login.browser", None, json!({ "server": server })).await?;
    let url = begun["url"].as_str().unwrap_or_default();
    say(&format!(
        "Open this page in a browser and sign in:\n\n    {url}\n"
    ));
    say(
        "If the browser runs on another computer, it cannot get back to this one: it ends at a \
         page on 127.0.0.1 that does not load. Copy the address of that page and paste it here.",
    );
    let wait = json!({ "account": begun["account"], "sso": begun["sso"] });
    let signing_in = run(client, "login.wait", None, wait);
    tokio::pin!(signing_in);
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    loop {
        tokio::select! {
            signed_in = &mut signing_in => return signed_in,
            line = lines.next_line() => match line {
                Ok(Some(line)) if line.trim().is_empty() => {}
                Ok(Some(line)) => match come_back(line.trim()).await {
                    Ok(()) => {}
                    Err(why) => say(&why.message),
                },
                // No terminal, or it was closed: the browser may still come back by itself.
                _ => return signing_in.await,
            },
        }
    }
}

/// Opens the page the browser could not reach.
async fn come_back(address: &str) -> Outcome<()> {
    let wrong = || {
        Failure::new(
            Code::InvalidInput,
            "That is not the address. It begins with http://127.0.0.1:",
        )
    };
    let url = reqwest::Url::parse(address).map_err(|_| wrong())?;
    // Nothing but the way back may be opened from here.
    if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") || url.query().is_none() {
        return Err(wrong());
    }
    let answer = match diddy_proxy::client().build() {
        Ok(client) => client.get(url).send().await,
        Err(err) => Err(err),
    };
    match answer {
        Ok(answer) if answer.status().is_success() => Ok(()),
        _ => Err(Failure::new(
            Code::Failed,
            "The sign-in did not take this address. Copy it again, or start over.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_matrix_id_names_the_server() {
        assert_eq!(
            server_of("@anna:example.org:8448").as_deref(),
            Some("example.org:8448")
        );
        assert_eq!(server_of("anna"), None);
    }

    #[tokio::test]
    async fn only_the_way_back_is_opened() {
        for address in [
            "https://127.0.0.1:1/?code=x",
            "http://example.org/?code=x",
            "http://127.0.0.1@example.org/?code=x",
            "http://127.0.0.1:1/",
            "code",
        ] {
            let why = come_back(address).await.unwrap_err();
            assert_eq!(why.code, Code::InvalidInput, "{address}");
        }
    }
}
