//! A server that changes an encrypted file (#878): nothing of a small one
//! reaches a reader, and a big one, which plays while it downloads, fails once
//! the hash is known.

use std::io::Read;
use std::sync::mpsc;

use matrix_sdk::ruma::serde::Base64;
use matrix_sdk::ruma::serde::base64::{Standard, UrlSafe};
use web_time::{Duration, Instant};

use super::oauth::tests::{MockServer, quit, wait};
use super::*;
use crate::media_message::MediaSourceRef;

/// An encrypted file whose hash no download of the mock matches.
fn tampered(id: &str) -> MediaSourceRef {
    let url = format!("mxc://localhost/{id}");
    let json = serde_json::json!({
        "file": {
            "url": url,
            "key": {
                "kty": "oct",
                "key_ops": ["encrypt", "decrypt"],
                "alg": "A256CTR",
                "k": Base64::<UrlSafe>::new(vec![1; 32]),
                "ext": true
            },
            "iv": Base64::<Standard>::new(vec![2; 16]),
            "hashes": { "sha256": Base64::<Standard>::new(vec![3; 32]) },
            "v": "v2"
        }
    })
    .to_string();
    MediaSourceRef::Encrypted { url, json }
}

#[test]
fn a_changed_file_is_not_played() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.url.clone(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();

    for (id, stated_size, early) in [("small", 1000, false), ("big", 100 << 20, true)] {
        let release = server.serve_media(vec![7; 1000]);
        let stream = core.stream_media(&tampered(id), Some(stated_size)).unwrap();
        let mut reader = stream.reader();
        let (sender, read) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0; 100];
            loop {
                let result = reader.read(&mut buf).map_err(|error| error.to_string());
                let more = matches!(result, Ok(n) if n > 0);
                if sender.send(result).is_err() || !more {
                    break;
                }
            }
        });
        // All but the last byte is there, the hash not yet known.
        let deadline = Instant::now() + Duration::from_secs(120);
        while stream.progress().received < 999 {
            assert!(Instant::now() < deadline, "{:?}", stream.progress());
            std::thread::sleep(Duration::from_millis(20));
        }
        if early {
            let first = read.recv_timeout(Duration::from_secs(120)).unwrap();
            assert!(matches!(first, Ok(n) if n > 0), "{first:?}");
        } else {
            let nothing = read.recv_timeout(Duration::from_millis(500));
            assert_eq!(nothing, Err(mpsc::RecvTimeoutError::Timeout));
        }
        release.send(()).unwrap();
        let end = loop {
            match read.recv_timeout(Duration::from_secs(120)).unwrap() {
                Ok(n) if n > 0 => assert!(early, "bytes of a file that was not checked"),
                end => break end,
            }
        };
        assert!(end.is_err_and(|error| error.contains("hash")), "{id}");
        assert!(stream.progress().wrong_hash);
    }
    quit(core);
}
