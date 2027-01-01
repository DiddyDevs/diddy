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
cargo run -p diddy-browser-server -- --compress /path/to/client   # optional, replaces files
DIDDY_BROWSER_DIR=/path/to/client cargo run -p diddy-browser-server
```

Files are read once at startup: restart after changing them.

`--compress` replaces every file worth it with a `.br`. The server holds only that one and unpacks
it for clients that do not take Brotli. Browsers do over HTTPS, so this is for `curl` and the like.
A request whose `Accept-Encoding` allows neither that nor the plain file gets a 406.

## Plugins

The image holds Games and Watch together. To offer others, put each as `<id>.json` (its
`plugin.json`, with `"entry": "<id>.wasm"`) and `<id>.wasm` into `assets/plugins` and build the
image. People then install them in the settings and grant their permissions there. Read the source
of what you add: a browser cannot stop a component that never returns, and the generated bindings
run on the application's origin. For that reason nobody can upload one of their own.

## Soundboard search

MyInstants does not let other sites read its pages, so the server asks for them at `/myinstants/`.
It forwards the search, a sound's page and its audio file, nothing else, to that one host.

## Background notifications

Without a tab, notifications need the push gateway: the same image started with `--push-gateway`
(`docker compose --profile push up`). It tells the browser's push service that something happened:
no text, sender, room or account. Create its keys once with `docker run --rm diddy-browser
--vapid-keys` and pass `VAPID_PUBLIC_KEY`, `VAPID_PRIVATE_KEY` and `VAPID_CONTACT` (a `mailto:` or
`https:` address for the push services). Keys made with `web-push generate-vapid-keys` for the
earlier gateway keep working. Changing the keys ends all subscriptions. The homeserver has to reach
the gateway on the client's origin:

```
chat.example.org {
    @push path /push/config /_matrix/push/v1/notify
    reverse_proxy @push localhost:8081
    reverse_proxy localhost:8080
}
```

People turn it on under Settings → Notifications → "When Diddy is closed", or under "Open keyboard
and screen reader controls" (Alt+Shift+D), each account for itself. The switch shows up only where
`/push/config` answers.

## Environment

| Variable            | Default | Meaning                                                        |
| ------------------- | ------- | -------------------------------------------------------------- |
| `PORT`              | `8080`  | Port to listen on, on all IPv4 interfaces (gateway: `8081`)    |
| `DIDDY_BROWSER_DIR` | `/app`  | Directory with the client                                      |
| `DIDDY_HOMESERVER`  | unset   | Homeserver preset: a server name or an `http(s)` URL           |
| `RUST_LOG`          | `info`  | Log filter                                                     |

The image sets `PORT` to 8080, so give the gateway its own. `/healthz` answers `ok`; `diddy-browser-server --health` asks it (the image's health check).

## HTTPS

The server speaks plain HTTP. Browsers allow that for `localhost` only: everywhere else the
client needs a secure context, so put a reverse proxy that ends TLS in front. With Caddy:

```
chat.example.org {
    reverse_proxy localhost:8080
}
```

Let the proxy pass `Accept-Encoding` and the response headers through unchanged (without `br` in
it the client is a download of 50 MB instead of 13), and add
`Strict-Transport-Security` there if you want it.


Serve at the root of a dedicated origin. Preserve the different security policies for
the application, the sandboxed plugin document and the fixed video player. Allow secure
WebSockets to the MatrixRTC focus. Omit query parameters for `/callback.html` in access
logs. See the [client setup](../diddy-browser/README.md) for login and media requirements.
