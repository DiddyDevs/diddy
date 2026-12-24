# Diddy in the browser

Build and run the [container image](../diddy-browser-server/README.md) from the repository root.
Open the client on localhost or serve it over HTTPS on its own origin. Use a test account.

This prototype supports password login, joined rooms, room search, a text timeline and sending
messages. Enter sends, Shift+Enter inserts a line break and Ctrl+K (Cmd+K on macOS) focuses
search. The homeserver needs sliding sync and must accept requests from the browser's origin.
SSO, uploads, calls and plugins are outside this prototype. GPUI draws to a canvas and does
not expose a screen reader tree here.

GPUI runs on a single browser thread. Matrix requests go directly from the browser to the
homeserver. The container only serves the app and a homeserver preset. The SDK keeps state
and keys in IndexedDB without a separate passphrase. The session, including its access token,
is in local storage. Scripts served from the same origin can access it. Sign out before
leaving a shared machine and keep your recovery key before clearing site data.

## Development

The native tests exercise the rules and event ordering. The UI and Matrix integration are
compiled only for WebAssembly.

```sh
rustup target add wasm32-unknown-unknown
cargo test --locked --profile ci -p diddy-browser -p diddy-browser-server
cargo clippy --locked --profile ci -p diddy-browser --target wasm32-unknown-unknown -- -D warnings
```

For a browser check, sign in with a fresh profile, open a private test room, send a line
and reload. Check the room history and sign out. A fresh profile exercises the IndexedDB
migrations. SDK futures must resume as microtasks because a timer can run after the transaction
has committed.
