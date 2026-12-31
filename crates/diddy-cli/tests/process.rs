//! The program as it is run: it starts the process without a window, talks with it and ends it,
//! on every system. Nobody is signed in, so no homeserver is needed.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn diddy(profile: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_diddy-cli"));
    command
        .env("DIDDY_PROFILE_DIR", profile)
        // There is no app to start, also on a computer that has one.
        .env("DIDDY_APP", profile.join("no-such-app"))
        .env("DISPLAY", ":0")
        .stdin(Stdio::null());
    command
}

fn run(profile: &Path, args: &[&str]) -> Output {
    diddy(profile)
        .args(args)
        .output()
        .expect("the program runs")
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes)
        .unwrap_or_else(|err| panic!("{err}: {}", String::from_utf8_lossy(bytes)))
}

/// Ends the process of the profile, also when a test fails.
struct Profile(tempfile::TempDir);

impl Drop for Profile {
    fn drop(&mut self) {
        run(self.0.path(), &["stop"]);
        // Windows deletes no folder with open files.
        let deadline = Instant::now() + Duration::from_secs(15);
        while self.0.path().join("instance").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn profile() -> Profile {
    Profile(tempfile::tempdir().expect("a folder"))
}

#[test]
fn it_starts_what_it_needs_and_ends_it() {
    let profile = profile();
    let dir = profile.0.path();
    // Side by side, so that several want to start the process at once.
    let first: Vec<_> = (0..3)
        .map(|_| {
            let mut command = diddy(dir);
            command
                .arg("status")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            command.spawn().unwrap()
        })
        .collect();
    for child in first {
        let output = child.wait_with_output().unwrap();
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{error}");
        let status = json_of(&output.stdout);
        assert_eq!(status["signed_in"], false);
        assert_eq!(status["desktop_app_running"], false);
    }
    assert!(dir.join("instance").exists());
    assert_eq!(
        json_of(&run(dir, &["stop"]).stdout),
        json!({ "stopped": true })
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while dir.join("instance").exists() {
        assert!(Instant::now() < deadline, "it does not end");
        std::thread::sleep(Duration::from_millis(50));
    }
    // There is nobody to stop any more, and nobody is started for that.
    assert_eq!(
        json_of(&run(dir, &["stop"]).stdout),
        json!({ "stopped": false })
    );
    // The next command starts another one, once the last one has left the profile.
    assert!(run(dir, &["status"]).status.success());
}

#[test]
fn failures_are_for_programs() {
    let profile = profile();
    let dir = profile.0.path();
    let output = run(dir, &["room", "list"]);
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
    assert_eq!(json_of(&output.stderr)["error"]["code"], "not_signed_in");
    // Nothing is started for what cannot work.
    assert_eq!(run(dir, &["message", "send"]).status.code(), Some(2));
    assert_eq!(run(dir, &["no-such-command"]).status.code(), Some(2));
}

#[test]
fn an_agent_can_talk_with_it() {
    let profile = profile();
    let mut server = diddy(profile.0.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap()).lines();
    let mut ask = |id: u32, method: &str, params: Value| {
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(input, "{request}").unwrap();
        let answer = output.next().unwrap().unwrap();
        json_of(answer.as_bytes())["result"].clone()
    };
    let hello = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": { "name": "test", "version": "1" },
    });
    assert_eq!(ask(1, "initialize", hello)["serverInfo"]["name"], "diddy");
    let tools = ask(2, "tools/list", json!({}));
    let tools = tools["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "message_send"));
    let call = json!({ "name": "room_list", "arguments": {} });
    let answer = ask(3, "tools/call", call);
    assert_eq!(answer["isError"], true);
    let text = answer["content"][0]["text"].as_str().unwrap();
    assert_eq!(json_of(text.as_bytes())["error"]["code"], "not_signed_in");
    // The client hangs up, and the server ends with it.
    drop(input);
    assert!(server.wait().unwrap().success());
}
