//! What programs may do: MCP and HTTP go through here, the person at the command line does not.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::watch;

use crate::command::{self, Command, Permission};
use crate::failure::{Code, Failure, Outcome};
use crate::link::Client;

#[derive(Clone)]
pub struct Gateway {
    pub client: Arc<Client>,
    allowed: BTreeSet<Permission>,
    /// The only account there is for programs, if one was chosen at the start.
    pub account: Option<String>,
    /// Whether this program is being stopped.
    leaving: watch::Sender<bool>,
}

/// The permissions of `--allow media,files`, on top of those that need no word.
pub fn allowed(words: &[String]) -> Result<BTreeSet<Permission>, String> {
    let mut allowed = BTreeSet::from(Permission::DEFAULT);
    for word in words.iter().flat_map(|words| words.split([',', ' '])) {
        if word.is_empty() {
            continue;
        }
        if word == "read-only" {
            allowed.remove(&Permission::Send);
            continue;
        }
        let extra = Permission::EXTRA.into_iter().find(|p| p.name() == word);
        allowed.insert(extra.ok_or_else(|| {
            let known = Permission::EXTRA.map(Permission::name).join(", ");
            format!("nothing to allow is called {word}; there are: {known}, read-only")
        })?);
    }
    Ok(allowed)
}

impl Gateway {
    pub fn new(
        client: Arc<Client>,
        allowed: BTreeSet<Permission>,
        account: Option<String>,
    ) -> Self {
        Self {
            client,
            allowed,
            account,
            leaving: watch::Sender::new(false),
        }
    }

    /// Ends what only waits for something to happen: this program is being stopped.
    pub fn leave(&self) {
        self.leaving.send_replace(true);
    }

    /// Resolves after [`Self::leave`].
    pub fn left(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut leaving = self.leaving.subscribe();
        async move {
            let _ = leaving.wait_for(|leaving| *leaving).await;
        }
    }

    pub fn may(&self, command: &Command) -> bool {
        self.allowed.contains(&command.permission)
    }

    pub fn commands(&self) -> impl Iterator<Item = &'static Command> {
        command::commands()
            .iter()
            .filter(|command| self.may(command))
    }

    pub async fn call(&self, name: &str, account: Option<String>, input: Value) -> Outcome {
        let command = command::find(name)
            // Nobody but a person signs in or out, and programs need not know of it.
            .filter(|command| command.permission != Permission::Person)
            .ok_or_else(|| Failure::new(Code::NotFound, format!("There is no command {name}.")))?;
        if !self.may(command) {
            let why = if Permission::DEFAULT.contains(&command.permission) {
                "Diddy was started with `--allow read-only`.".to_owned()
            } else {
                let word = command.permission.name();
                format!("The user can allow it by starting Diddy with `--allow {word}`.")
            };
            return Err(Failure::new(
                Code::NotAllowed,
                format!("{name} is not allowed here. {why}"),
            ));
        }
        if account.is_some() && self.account.is_some() && account != self.account {
            return Err(Failure::new(
                Code::NotAllowed,
                "Diddy was started for one account only.",
            ));
        }
        if !matches!(input, Value::Object(_) | Value::Null) {
            return Err(Failure::invalid("The input has to be a JSON object."));
        }
        let input = if input.is_null() {
            Value::Object(Default::default())
        } else {
            input
        };
        let account = account.or_else(|| self.account.clone());
        let call = self.client.call(command, account, input);
        if !command.waits {
            return call.await;
        }
        tokio::select! {
            outcome = call => outcome,
            () = self.left() => Err(Failure::new(
                Code::Interrupted,
                "Diddy is being stopped. Wait again from the same cursor once it is back.",
            )),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::link::{Flavor, Starter};

    /// A gateway to nowhere: whatever gets through the checks fails to start.
    pub(crate) fn nowhere(words: &[&str], account: Option<&str>) -> Gateway {
        let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
        let starter = Starter {
            // No folder can be made in a file.
            dir: std::env::current_exe().unwrap().join("nowhere"),
            flavor: Flavor::Slim,
        };
        let account = account.map(str::to_owned);
        Gateway::new(Client::new(starter), allowed(&words).unwrap(), account)
    }

    #[test]
    fn what_is_allowed_is_said_in_words() {
        let has = |words: &[&str], permission| {
            let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
            allowed(&words).unwrap().contains(&permission)
        };
        assert!(has(&[], Permission::Send) && !has(&[], Permission::Media));
        assert!(has(&["media,files"], Permission::Files));
        assert!(has(&["media", "moderate"], Permission::Moderate));
        assert!(!has(&["read-only"], Permission::Send));
        for wrong in ["everything", "person"] {
            assert!(allowed(&[wrong.to_owned()]).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn programs_get_no_further_than_allowed() {
        let code = async |gateway: &Gateway, name: &str, account: Option<&str>| {
            let input = Value::Null;
            let called = gateway.call(name, account.map(str::to_owned), input).await;
            called.unwrap_err().code
        };
        let gateway = nowhere(&[], Some("@bot:x"));
        assert_eq!(code(&gateway, "stream.start", None).await, Code::NotAllowed);
        assert_eq!(
            code(&gateway, "message.delete", None).await,
            Code::NotAllowed
        );
        assert_eq!(code(&gateway, "login.password", None).await, Code::NotFound);
        assert_eq!(
            code(&gateway, "room.list", Some("@me:x")).await,
            Code::NotAllowed
        );
        assert_eq!(
            code(&gateway, "room.list", Some("@bot:x")).await,
            Code::Failed
        );
        assert!(gateway.commands().all(|command| gateway.may(command)));
        assert!(
            gateway
                .commands()
                .any(|command| command.name == "message.send")
        );
        let everything = nowhere(&["media,moderate,files"], None);
        assert_eq!(code(&everything, "login.out", None).await, Code::NotFound);
    }
}
