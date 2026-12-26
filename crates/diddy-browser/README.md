# Diddy in the browser

Build and run the [container image](../diddy-browser-server/README.md) from the repository root.
Open the client on localhost or serve it over HTTPS on its own origin. Use a test account.

The browser starts the same GPUI application as the desktop binary. Both entry points call
`diddy_ui::init` and `diddy_ui::open_main_window`. Change views in `diddy-ui` and Matrix
commands in `diddy-core`. The JavaScript in `web/` connects the shared code to browser APIs.

## Browser setup

Use a homeserver that supports sliding sync and accepts requests from the browser's origin.
The first login creates several IndexedDB databases. Allow time for the SDK to finish,
particularly on machines with software rendering. Password, SSO and OAuth discovery use
the same flows as the app. For browser sign-in, allow popups and serve `/callback.html`
on this origin. The issuer must support web clients, the callback and cross-origin
requests. Keep query strings out of proxy logs because the redirect can carry a login
token or authorization code.

Calls need a MatrixRTC focus reachable over HTTPS and secure WebSockets. The browser
asks for camera, microphone and screen capture separately. Device selection, system
audio, encrypted WebRTC frames and screen capture depend on browser support. Audio
can require a click in the page. Attachments are downloaded and decrypted before
playing. Video codecs depend on the browser. Background files use IndexedDB. Custom
sounds and soundboard clips share the local storage quota with preferences.

The image includes LiveKit, its encryption worker and the Games and Watch together
components. The build converts the two WASI components to core WebAssembly with jco.
They run with Diddy's host permission and message checks. Arbitrary plugin installation
requires the desktop runtime's execution limits. Games runs in a sandboxed frame.
Watch together uses a fixed player from this checkout and the privacy-enhanced
YouTube embed. Third-party services can reject embeds or cross-origin requests.

## Prototype limits

Some desktop controls still have no browser equivalent, including global shortcuts,
desktop updates, installing third-party plugins, pasting files other than pictures,
and room key file import and export. GPUI draws to a canvas on a single browser
thread. It has no screen reader tree here.

The container serves static files and a homeserver preset. Matrix requests go directly from
the browser to the homeserver. The SDK keeps state and keys in IndexedDB. Local storage holds
the session, including its access token and store passphrase, and preferences. Scripts served
from the same origin can access these records. Use a dedicated origin. Sign out before leaving
a shared computer and keep your recovery key before clearing site data.

## Development

```sh
rustup target add wasm32-unknown-unknown
cargo test --workspace --locked --profile ci
cargo clippy --locked --profile ci -p diddy-browser --target wasm32-unknown-unknown -- -D warnings
cargo build --locked --profile browser -p diddy-browser --target wasm32-unknown-unknown
```

For a browser check, sign in with a fresh profile, open a private test room, send a line
and reload. Check the room history and sign out. A fresh profile exercises the IndexedDB
migrations. SDK futures must resume as microtasks because a timer can run after the transaction
has committed.


The image build runs the JavaScript tests against the bundled LiveKit SDK and both
compiled plugins. To run just that stage from the repository root, use
`docker build --target media -f crates/diddy-browser-server/Dockerfile .`.

For a call check, use two test accounts on separate browser profiles in a private,
encrypted room. Verify audio in both directions, mute while a permission prompt is
open, try the camera, start and stop screen sharing, then leave. Confirm that the
browser releases the devices. Open Games and Watch together during the call, check
that both accounts see the same activity, then reload to check plugin preferences.
