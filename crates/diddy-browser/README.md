# Diddy in the browser

Build and run the [container image](../diddy-browser-server/README.md) from the repository root.
Open the client on localhost or serve it over HTTPS on its own origin. Use a test account.

The browser starts the same GPUI application as the desktop binary. Both entry points call
`diddy_ui::init` and `diddy_ui::open_main_window`. Change views in `diddy-ui` and Matrix
commands in `diddy-core`. Keep this crate limited to launching the app.

## Prototype limits

Use password login with a homeserver that supports sliding sync and accepts requests from the
browser's origin. The first login creates several IndexedDB databases. Allow time for the SDK
to finish, particularly on machines with software rendering.

Desktop controls can still be visible for unsupported operations. These include SSO and OAuth
loopback login, LiveKit calls, audio playback, H.264 playback, WASI plugins, global shortcuts,
desktop updates, choosing sounds, plugins, language files and backgrounds, pasting files other
than pictures, and key file import or export. GPUI draws to a canvas on a
single browser thread. It has no screen reader tree here.

The container serves static files and a homeserver preset. Matrix requests go directly from
the browser to the homeserver. The SDK keeps state and keys in IndexedDB. Local storage holds
the session, including its access token and store passphrase, and preferences. Scripts served
from the same origin can access these records. Use a dedicated origin. Sign out before leaving
a shared computer and keep your recovery key before clearing site data.

## Development

```sh
rustup target add wasm32-unknown-unknown
cargo test --locked --profile ci -p diddy-core -p diddy-ui -p diddy-browser-server
cargo clippy --locked --profile ci -p diddy-browser --target wasm32-unknown-unknown -- -D warnings
cargo build --locked --profile browser -p diddy-browser --target wasm32-unknown-unknown
```

For a browser check, sign in with a fresh profile, open a private test room, send a line
and reload. Check the room history and sign out. A fresh profile exercises the IndexedDB
migrations. SDK futures must resume as microtasks because a timer can run after the transaction
has committed.
