//! Two real clients and a homeserver on the loopback interface that keeps their keys and
//! whose access tokens can expire.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::{
    SessionMeta, SessionTokens,
    authentication::matrix::MatrixSession,
    config::SyncSettings,
    ruma::{device_id, user_id},
};
use serde_json::{Map, Value, json};

use super::*;

#[test]
fn only_the_devices_that_failed_are_sent_to_again() {
    let again = only_failed(vec!["a", "b", "c"], &["c", "a", "x"], |d| d);
    assert_eq!(again, ["a", "c"]);
}

#[derive(Default)]
struct State {
    /// The one access token of alice that the server accepts.
    alice_token: u32,
    refreshes: u32,
    device_keys: HashMap<String, Value>,
    one_time_keys: HashMap<String, Vec<(String, Value)>>,
    /// The users that each accepted to-device request was for.
    delivered: Vec<String>,
    /// To-device requests are refused for another reason than the token.
    refuse_to_device: bool,
    to_device_attempts: u32,
}

#[derive(Clone)]
struct Server {
    url: String,
    state: Arc<Mutex<State>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let server = Server {
            url: format!("http://{}", listener.local_addr().unwrap()),
            state: Arc::default(),
        };
        let accepting = server.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = accepting.clone();
                std::thread::spawn(move || server.serve(stream));
            }
        });
        server
    }

    fn serve(&self, mut stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
        let (mut length, mut token) = (0, String::new());
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                break;
            }
            let Some((name, value)) = header.split_once(':') else {
                continue;
            };
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap(),
                "authorization" => token = value.trim().trim_start_matches("Bearer ").into(),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let (status, answer) = self.answer(&path, &token, &body);
        let answer = answer.to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{answer}",
            answer.len()
        );
    }

    fn answer(&self, path: &str, token: &str, body: &Value) -> (&'static str, Value) {
        let path = path.split('?').next().unwrap_or_default();
        let mut state = self.state.lock().unwrap();
        if path.ends_with("/versions") {
            return ("200 OK", json!({"versions": ["v1.11"]}));
        }
        if path.ends_with("/refresh") {
            state.refreshes += 1;
            state.alice_token += 1;
            return (
                "200 OK",
                json!({
                    "access_token": format!("alice-{}", state.alice_token),
                    "refresh_token": "refresh",
                }),
            );
        }
        let user = if token == format!("alice-{}", state.alice_token) {
            "@alice:example.org"
        } else if token == "bob" {
            "@bob:example.org"
        } else {
            if path.contains("/sendToDevice/") {
                state.to_device_attempts += 1;
            }
            return (
                "401 Unauthorized",
                json!({"errcode": "M_UNKNOWN_TOKEN", "error": "expired", "soft_logout": true}),
            );
        };
        if path.ends_with("/account/whoami") {
            ("200 OK", json!({"user_id": user}))
        } else if path.ends_with("/keys/upload") {
            if !body["device_keys"].is_null() {
                state
                    .device_keys
                    .insert(user.into(), body["device_keys"].clone());
            }
            if let Some(keys) = body["one_time_keys"].as_object() {
                let kept = state.one_time_keys.entry(user.into()).or_default();
                kept.extend(keys.iter().map(|(id, key)| (id.clone(), key.clone())));
            }
            let count = state.one_time_keys.get(user).map_or(0, Vec::len);
            (
                "200 OK",
                json!({"one_time_key_counts": {"signed_curve25519": count}}),
            )
        } else if path.ends_with("/keys/query") {
            let mut devices = Map::new();
            for user in body["device_keys"].as_object().into_iter().flatten() {
                if let Some(keys) = state.device_keys.get(user.0) {
                    let device = keys["device_id"].as_str().unwrap().to_owned();
                    devices.insert(user.0.clone(), json!({ device: keys }));
                }
            }
            ("200 OK", json!({"device_keys": devices}))
        } else if path.ends_with("/keys/claim") {
            let mut claimed = Map::new();
            for (user, wanted) in body["one_time_keys"].as_object().into_iter().flatten() {
                let Some((id, key)) = state.one_time_keys.get_mut(user).and_then(Vec::pop) else {
                    continue;
                };
                let device = wanted.as_object().and_then(|w| w.keys().next()).unwrap();
                claimed.insert(user.clone(), json!({ device: { id: key } }));
            }
            ("200 OK", json!({"one_time_keys": claimed}))
        } else if path.contains("/sendToDevice/") {
            state.to_device_attempts += 1;
            if state.refuse_to_device {
                return (
                    "403 Forbidden",
                    json!({"errcode": "M_FORBIDDEN", "error": "no"}),
                );
            }
            for user in body["messages"].as_object().into_iter().flatten() {
                state.delivered.push(user.0.clone());
            }
            ("200 OK", json!({}))
        } else if path.ends_with("/sync") {
            ("200 OK", json!({"next_batch": "1"}))
        } else if path.ends_with("/filter") {
            ("200 OK", json!({"filter_id": "1"}))
        } else {
            (
                "404 Not Found",
                json!({"errcode": "M_UNRECOGNIZED", "error": "unknown"}),
            )
        }
    }
}

#[allow(clippy::disallowed_methods)]
async fn client(server: &Server, user: &str, device: &str, token: &str) -> Client {
    let client = Client::builder()
        .homeserver_url(&server.url)
        .handle_refresh_tokens()
        .build()
        .await
        .unwrap();
    client
        .restore_session(MatrixSession {
            meta: SessionMeta {
                user_id: user.try_into().unwrap(),
                device_id: device.into(),
            },
            tokens: SessionTokens {
                access_token: token.into(),
                refresh_token: Some("refresh".into()),
            },
        })
        .await
        .unwrap();
    client
        .encryption()
        .wait_for_e2ee_initialization_tasks()
        .await;
    // Uploads the keys.
    client
        .sync_once(SyncSettings::new().timeout(Duration::ZERO))
        .await
        .unwrap();
    client
}

/// Alice, who knows bob's device and has a session with it, so that sending to it takes no
/// request but the message itself.
async fn alice_and_bob(server: &Server) -> (Client, Device) {
    let alice = client(server, "@alice:example.org", "ALICE", "alice-0").await;
    client(server, "@bob:example.org", "BOB", "bob").await;
    let bob = user_id!("@bob:example.org");
    alice.encryption().request_user_identity(bob).await.unwrap();
    let device = alice
        .encryption()
        .get_device(bob, device_id!("BOB"))
        .await
        .unwrap()
        .expect("bob's device");
    assert!(send(&alice, &device).await.is_empty());
    (alice, device)
}

async fn send(client: &Client, device: &Device) -> Vec<(OwnedUserId, OwnedDeviceId)> {
    send_encrypted(
        client,
        vec![device],
        "app.diddy.test",
        Raw::new(&json!({})).unwrap().cast_unchecked(),
        CollectStrategy::AllDevices,
    )
    .await
    .unwrap()
}

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(test);
}

#[test]
fn a_message_gets_there_although_the_access_token_just_expired() {
    run(async {
        let server = Server::start();
        let (alice, bob) = alice_and_bob(&server).await;
        server.state.lock().unwrap().alice_token += 1;

        assert!(send(&alice, &bob).await.is_empty());

        let state = server.state.lock().unwrap();
        assert_eq!(state.refreshes, 1);
        assert_eq!(state.delivered, ["@bob:example.org"; 2]);
    });
}

#[test]
fn a_message_that_fails_for_another_reason_is_not_sent_again() {
    run(async {
        let server = Server::start();
        let (alice, bob) = alice_and_bob(&server).await;
        let before = {
            let mut state = server.state.lock().unwrap();
            state.refuse_to_device = true;
            state.to_device_attempts
        };

        assert_eq!(send(&alice, &bob).await.len(), 1);

        let state = server.state.lock().unwrap();
        assert_eq!(state.to_device_attempts, before + 1);
        assert_eq!(state.refreshes, 0);
    });
}
