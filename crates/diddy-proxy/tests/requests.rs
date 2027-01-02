//! Real requests through proxies on this computer. One test, as the proxy is that of the process.
#![cfg(not(target_family = "wasm"))]
// The setting for tests only knows `#[test]` functions and modules.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const ANSWER: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";

type Asked = Arc<Mutex<Vec<String>>>;

async fn head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    String::from_utf8(head).unwrap()
}

/// A SOCKS5 proxy that notes the names it is asked for, or an HTTP proxy that notes the request.
/// Both answer themselves. Returns the port.
async fn proxy(socks: bool, asked: Asked) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            if socks {
                // Greeting: version, the number of ways to sign in, the ways.
                let mut start = [0; 2];
                stream.read_exact(&mut start).await.unwrap();
                let mut ways = vec![0; start[1].into()];
                stream.read_exact(&mut ways).await.unwrap();
                stream.write_all(&[5, 0]).await.unwrap();
                // Version, connect, reserved, the kind of the address (3: a name) and its length.
                let mut request = [0; 5];
                stream.read_exact(&mut request).await.unwrap();
                assert_eq!(request[3], 3, "the proxy has to look the name up");
                let mut name = vec![0; request[4].into()];
                stream.read_exact(&mut name).await.unwrap();
                let port = stream.read_u16().await.unwrap();
                let name = String::from_utf8(name).unwrap();
                asked.lock().unwrap().push(format!("{name}:{port}"));
                let connected = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];
                stream.write_all(&connected).await.unwrap();
                head(&mut stream).await;
            } else {
                let head = head(&mut stream).await;
                asked.lock().unwrap().push(head.to_lowercase());
            }
            stream.write_all(ANSWER).await.unwrap();
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_follows_the_proxy_that_is_set() {
    let asked = Asked::default();
    let take = || std::mem::take(&mut *asked.lock().unwrap());
    let socks = proxy(true, asked.clone()).await;
    let http = proxy(false, asked.clone()).await;
    // Made before any proxy is set.
    let client = diddy_proxy::client().build().unwrap();
    let get = |url: String| {
        let request = client.get(url).send();
        async { request.await.unwrap().text().await.unwrap() }
    };
    // No such name exists, so only a proxy can answer for it.
    let url = || "http://diddy.invalid/a".to_owned();

    diddy_proxy::set(&format!("socks5://127.0.0.1:{socks}"));
    assert_eq!(get(url()).await, "ok");
    assert_eq!(take(), ["diddy.invalid:80"]);

    diddy_proxy::set(&format!("me:pass%20word@localhost:{http}"));
    assert!(diddy_proxy::in_use());
    assert!(diddy_proxy::is_proxy_host("localhost"));
    assert_eq!(get(url()).await, "ok");
    let head = take().remove(0);
    assert!(head.starts_with("get http://diddy.invalid/a "), "{head}");
    // me:pass word
    assert!(
        head.contains("proxy-authorization: basic bwu6cgfzcyb3b3jk"),
        "{head}"
    );

    // What runs on this computer is asked without it: here the listener of the other proxy,
    // which sees a request for itself.
    assert_eq!(get(format!("http://127.0.0.1:{http}/b")).await, "ok");
    assert!(take().remove(0).starts_with("get /b "));

    // A tunnel for HTTPS. The answer is no TLS, so it ends there.
    assert!(client.get("https://diddy.invalid").send().await.is_err());
    assert!(take()[0].starts_with("connect diddy.invalid:443 "));

    let blocking = tokio::task::spawn_blocking(move || {
        let client = diddy_proxy::blocking_client().build().unwrap();
        client.get(url()).send().unwrap().text().unwrap()
    });
    assert_eq!(blocking.await.unwrap(), "ok");
    assert_eq!(take().len(), 1);
}
