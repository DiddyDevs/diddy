//! `diddy mcp install`: tells the agents on this computer how to start `diddy mcp`.
//!
//! They get the whole path of the program. Some look for a bare name in the folder of the project
//! first, where anybody who can write to the project could put a `diddy` of their own.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Map, Value, json};

use crate::failure::{Code, Failure, Outcome};

/// The name of the server in the settings of the agents.
const NAME: &str = "diddy";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Cursor,
}

pub const AGENTS: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Cursor];

/// How an agent starts the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl Entry {
    /// `diddy mcp` for this profile, with what was allowed and the account it was limited to.
    pub fn new(program: &Path, allow: &[String], account: Option<&str>) -> Outcome<Self> {
        let program = program
            .to_str()
            .ok_or_else(|| Failure::invalid("The path of this program is no text."))?;
        let mut args = vec!["mcp".to_owned()];
        if !allow.is_empty() {
            args.extend(["--allow".to_owned(), allow.join(",")]);
        }
        if let Some(account) = account {
            args.extend(["--account".to_owned(), account.to_owned()]);
        }
        Ok(Self {
            program: program.to_owned(),
            args,
            env: Vec::new(),
        })
    }

    fn json(&self) -> Value {
        let mut entry = json!({ "command": self.program, "args": self.args });
        if !self.env.is_empty() {
            let env = self
                .env
                .iter()
                .map(|(name, value)| (name.clone(), json!(value)));
            entry["env"] = Value::Object(env.collect());
        }
        entry
    }
}

impl Agent {
    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Cursor => "Cursor",
        }
    }

    /// What its own program is asked for the entry. Those two rewrite their files while they run,
    /// so only they can change them without losing something.
    fn adding(self, entry: &Entry) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Self::Claude => vec!["mcp", "add", "--scope", "user", NAME],
            _ => vec!["mcp", "add", NAME],
        }
        .into_iter()
        .map(str::to_owned)
        .collect();
        for (name, value) in &entry.env {
            args.extend(["--env".to_owned(), format!("{name}={value}")]);
        }
        args.push("--".to_owned());
        args.push(entry.program.clone());
        args.extend(entry.args.iter().cloned());
        args
    }

    fn removing(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["mcp", "remove", "--scope", "user", NAME],
            _ => &["mcp", "remove", NAME],
        }
    }
}

/// Where Cursor has the servers of all projects.
fn cursor_file() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join(".cursor").join("mcp.json"))
}

/// A program on the `PATH`, with its whole path: Windows would look in the current folder first.
fn program(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| {
            endings
                .iter()
                .map(move |ending| dir.join(format!("{name}{ending}")))
        })
        .find(|file| file.is_file())
}

fn is_here(agent: Agent) -> bool {
    match agent {
        Agent::Cursor => cursor_file().is_some_and(|file| file.parent().is_some_and(Path::is_dir)),
        _ => program(agent.id()).is_some(),
    }
}

/// Runs the agent's own program. What it says is told if it fails.
fn run(program: &Path, args: &[impl AsRef<std::ffi::OsStr>]) -> Outcome<()> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let said =
        [output.stderr, output.stdout].map(|said| String::from_utf8_lossy(&said).trim().to_owned());
    let said = said.into_iter().find(|said| !said.is_empty());
    Err(Failure::new(
        Code::Failed,
        said.unwrap_or_else(|| "it did not say why".to_owned()),
    ))
}

fn change(agent: Agent, entry: Option<&Entry>) -> Outcome<()> {
    if agent == Agent::Cursor {
        let file = cursor_file().ok_or_else(|| Failure::invalid("There is no home folder."))?;
        return change_file(&file, entry);
    }
    let own = program(agent.id()).ok_or_else(|| {
        Failure::new(
            Code::NotFound,
            format!("`{}` is not on the PATH", agent.id()),
        )
    })?;
    // An entry from before is in the way of a new one. That there is none is no failure.
    let removed = run(&own, agent.removing());
    match entry {
        Some(entry) => run(&own, &agent.adding(entry)),
        None => removed,
    }
}

/// `text`, a settings file in JSON, with the entry or without it. `None` if nothing changes.
fn changed(text: &str, entry: Option<&Entry>) -> Outcome<Option<String>> {
    let blank = text.trim().is_empty();
    let mut all: Map<String, Value> = if blank {
        Map::new()
    } else {
        // One with comments, for example: writing it anew would lose them.
        serde_json::from_str(text)
            .map_err(|err| Failure::invalid(format!("it is not plain JSON ({err})")))?
    };
    let before = all.clone();
    let servers = all.entry("mcpServers").or_insert_with(|| json!({}));
    let servers = servers
        .as_object_mut()
        .ok_or_else(|| Failure::invalid("`mcpServers` in it is no object"))?;
    match entry {
        Some(entry) => {
            servers.insert(NAME.to_owned(), entry.json());
        }
        None => {
            if servers.shift_remove(NAME).is_none() {
                return Ok(None);
            }
        }
    }
    if all == before {
        return Ok(None);
    }
    let text = serde_json::to_string_pretty(&all).map_err(anyhow::Error::new)?;
    Ok(Some(text + "\n"))
}

fn change_file(file: &Path, entry: Option<&Entry>) -> Outcome<()> {
    let told =
        |why: Failure| Failure::new(why.code, format!("{}: {}", file.display(), why.message));
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(told(err.into())),
    };
    if let Some(text) = changed(&text, entry).map_err(told)? {
        // It may have the secrets of other servers in it.
        diddy_core::private_file::write(file, text).map_err(|err| told(err.into()))?;
    }
    Ok(())
}

/// Adds the entry to `agents`, or to all there are, or takes it out with `None`. Fails if that
/// worked for none of them.
pub fn change_all(agents: &[Agent], entry: Option<&Entry>) -> Outcome {
    let chosen: Vec<Agent> = if agents.is_empty() {
        AGENTS.into_iter().filter(|agent| is_here(*agent)).collect()
    } else {
        agents.to_vec()
    };
    if chosen.is_empty() {
        let by_hand = entry.map(|entry| {
            let entry = json!({ "mcpServers": { NAME: entry.json() } });
            format!(" For another agent, add this to its MCP servers: {entry}")
        });
        return Err(Failure::new(
            Code::NotFound,
            format!(
                "Neither Claude Code nor Codex nor Cursor is here.{}",
                by_hand.unwrap_or_default()
            ),
        ));
    }
    let word = if entry.is_some() {
        "installed"
    } else {
        "removed"
    };
    let mut worked = false;
    let mut failures = Vec::new();
    let mut told = Vec::new();
    for agent in chosen {
        match change(agent, entry) {
            Ok(()) => {
                worked = true;
                told.push(json!({ "agent": agent.name(), "state": word }));
            }
            Err(why) => {
                failures.push(format!("{}: {}", agent.name(), why.message));
                told.push(json!({ "agent": agent.name(), "state": "failed", "why": why.message }));
            }
        }
    }
    if worked {
        Ok(told.into())
    } else {
        Err(Failure::new(Code::Failed, failures.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Entry {
        let allow = ["media".to_owned(), "files".to_owned()];
        Entry::new(Path::new("/opt/My Apps/diddy"), &allow, Some("@bot:x")).unwrap()
    }

    #[test]
    fn the_program_goes_behind_the_dashes_with_its_whole_path() {
        let entry = Entry {
            env: vec![("DIDDY_PROFILE_DIR".into(), "/data".into())],
            ..entry()
        };
        let end = [
            "--env",
            "DIDDY_PROFILE_DIR=/data",
            "--",
            "/opt/My Apps/diddy",
            "mcp",
            "--allow",
            "media,files",
            "--account",
            "@bot:x",
        ];
        let claude = [&["mcp", "add", "--scope", "user", "diddy"], &end[..]].concat();
        assert_eq!(Agent::Claude.adding(&entry), claude);
        let codex = [&["mcp", "add", "diddy"], &end[..]].concat();
        assert_eq!(Agent::Codex.adding(&entry), codex);
    }

    #[test]
    fn the_other_servers_stay_as_they_are() {
        let before = r#"{ "mcpServers": { "z": { "url": "https://x" }, "diddy": { "command": "old" } }, "more": 1 }"#;
        let after = changed(before, Some(&entry())).unwrap().unwrap();
        let after_json: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(after_json["mcpServers"]["z"]["url"], "https://x");
        assert_eq!(after_json["more"], 1);
        assert_eq!(after_json["mcpServers"]["diddy"], entry().json());
        // In their order, so that a diff of the file shows only what changed.
        assert!(after.find("\"z\"") < after.find("\"diddy\""));
        assert!(after.find("mcpServers") < after.find("more"));
        assert_eq!(changed(&after, Some(&entry())), Ok(None));
        let without = changed(&after, None).unwrap().unwrap();
        assert!(!without.contains("diddy") && without.contains("https://x"));
        assert_eq!(changed(&without, None), Ok(None));
    }

    #[test]
    fn a_file_that_is_no_plain_json_is_left_alone() {
        for text in ["{ // mine\n }", "[]", r#"{ "mcpServers": [] }"#] {
            assert!(changed(text, Some(&entry())).is_err(), "{text}");
        }
        assert!(changed("", Some(&entry())).unwrap().is_some());
        assert_eq!(changed("", None), Ok(None));
    }
}
