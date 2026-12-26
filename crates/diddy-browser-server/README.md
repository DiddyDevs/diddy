# diddy-browser-server

Serves Diddy's browser client ([`crates/diddy-browser`](../diddy-browser)): static files, held in
memory, and `/config.json`. The container image holds both.

## Container

Releases publish it as `ghcr.io/diddydevs/diddy-browser` (`:nightly`, `:stable`, `:<version>`).
To build it yourself, from the repository root:

```sh
docker build -f crates/diddy-browser-server/Dockerfile -t diddy-browser .
docker run --rm -p 8080:8080 -e DIDDY_HOMESERVER=example.org --read-only diddy-browser
```

Then open <http://localhost:8080>. [`compose.yaml`](compose.yaml) is an example service:
`docker compose -f crates/diddy-browser-server/compose.yaml up --build`.

## Without a container

`DIDDY_BROWSER_DIR` needs the built client: the output of `wasm-bindgen`, the static files in
`crates/diddy-browser/web` and the media stage's LiveKit SDK, worker, compiled plugins
and player files. The `client` stage of the [Dockerfile](Dockerfile) assembles them.

```sh
cargo run -p diddy-browser-server -- --compress /path/to/client   # optional
DIDDY_BROWSER_DIR=/path/to/client cargo run -p diddy-browser-server
```

Files are read once at startup: restart after changing them.

## Environment

| Variable            | Default | Meaning                                                        |
| ------------------- | ------- | -------------------------------------------------------------- |
| `PORT`              | `8080`  | Port to listen on, on all IPv4 interfaces                      |
| `DIDDY_BROWSER_DIR` | `/app`  | Directory with the client                                      |
| `DIDDY_HOMESERVER`  | unset   | Homeserver preset: a server name or an `http(s)` URL           |
| `RUST_LOG`          | `info`  | Log filter                                                     |

`/healthz` answers `ok`; `diddy-browser-server --health` asks it (the image's health check).

## HTTPS

The server speaks plain HTTP. Browsers allow that for `localhost` only: everywhere else the
client needs a secure context, so put a reverse proxy that ends TLS in front. With Caddy:

```
chat.example.org {
    reverse_proxy localhost:8080
}
```

Let the proxy pass `Accept-Encoding` and the response headers through unchanged, and add
`Strict-Transport-Security` there if you want it.


Serve at the root of a dedicated origin. Preserve the different security policies for
the application, the sandboxed plugin document and the fixed video player. Allow secure
WebSockets to the MatrixRTC focus. Omit query parameters for `/callback.html` in access
logs. See the [client setup](../diddy-browser/README.md) for login and media requirements.
