# Diddy in the browser

Build and run the [container image](../diddy-browser-server/README.md) from the repository root.
Open the client on localhost or serve it over HTTPS on its own origin. Use a test account.

The browser starts the same GPUI application as the desktop binary. Both entry points call
`diddy_ui::init` and `diddy_ui::open_main_window`. Change views in `diddy-ui` and Matrix
commands in `diddy-core`. The JavaScript in `web/` connects the shared code to browser APIs.

## Browser setup

The browser needs WebAssembly SIMD, and WebGPU or WebGL 2. SIMD came with Chrome and Edge 91,
Firefox 89 and Safari 16.4; on iPhone and iPad every browser needs iOS or iPadOS 16.4. An older
one is told that it cannot run Diddy. There is no second build without SIMD.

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
They run with Diddy's host permission and message checks. Other plugins can be installed
from the ones the [operator adds to the image](../diddy-browser-server/README.md#plugins);
arbitrary ones need the desktop runtime's execution limits. Games runs in a sandboxed frame.
Watch together uses a fixed player from this checkout and the privacy-enhanced
YouTube embed. Third-party services can reject embeds or cross-origin requests.

## Notifications

The client asks once whether it may notify, and Settings → Notifications offers the same. GPUI has
no notifications in a browser: `web/alerts.js` shows them through the service worker
`web/notifications.js`, takes them back once read and sets the number on the icon of an installed
web app. A click opens the room, unless no tab of Diddy was open, which opens the start.

iPhones and iPads notify only a Diddy that has been added to the Home Screen
(`web/manifest.webmanifest`) and opened from there, where one signs in once more.

"When Diddy is closed" needs the [push gateway](../diddy-browser-server/README.md#background-notifications).
What is pushed says only that something happened. A browser has one push subscription for all
accounts in it, so their homeservers see the same push address. An account removed from the browser,
or signed out without reaching its homeserver, keeps its pusher there; while another account still
takes pushes, such a pusher can still raise the general notification.

## Back

Back in the browser, as a button, a gesture or a key, closes what Diddy has open: a sheet, a
screen or a dialog, or on a computer the room one came from. From the start it leaves the page.
`web/history.js` keeps one history entry for each step. A browser may skip an entry that a page
adds without a tap or click, and then goes back two steps at once.

## Prototype limits

GPUI draws to a canvas on a single browser thread and has no screen reader tree here.
Alt+Shift+D, or the first Tab stop of the page, opens plain HTML controls instead: signing in,
rooms, the last 50 messages, sending text, the microphone and sound of a call, and the
notifications that arrive while Diddy is closed. Everything else needs the canvas.

Still pictures are decoded by the browser in a worker (`web/pictures.js`). On that one thread, and
so in the way of everything else, are still moving pictures, backgrounds, profile frames, HEIC
photos, and all pictures in a browser that falsifies what a page reads from a canvas.

Link and music previews come straight from the linked site, so that an encrypted room's links
stay between the browser and that site. Most sites do not allow such requests: their links
have no preview.

A page cannot register shortcuts that work in other apps. The Chromium extension in
[`packaging/browser-shortcuts`](../../packaging/browser-shortcuts) can: load it unpacked at
`chrome://extensions`, click it on the Diddy tab and set the keys at
`chrome://extensions/shortcuts`. It only reaches the tab it was clicked on. Firefox and Safari
offer no such keys to extensions.

Calls run on livekit-client in `web/links.js`, `web/sending.js` and `web/calls.js`; the protocol is
the same Rust as on the other systems (`crates/diddy-rtc`). They differ in this:

- A shared tab or screen has sound only if the browser offers it: Chromium does for tabs, and
  for the whole screen on Windows. To add sound, or to change what is shared, share again.
- An encrypted call needs a browser that lets a worker encrypt frames (insertable streams or
  `RTCRtpScriptTransform`: current Chromium, Firefox and Safari). Others are told so and do not join.
- Noise suppression, echo cancellation and gain are the browser's own, so "Strong" is the same
  as "Standard".
- iPhones ignore the volume of a person or of the whole call: there only silence works.
- The names of devices are known once the browser may use one of them. Not every browser lets a
  page choose the speakers.
- Pictures are copied to the canvas at up to 1920 x 1200 pixels. The browser does that itself
  (`web/frames.js`), as for other videos. One whose WebGPU has no `copyExternalImageToTexture`
  hands the pixels to Rust instead, which takes longer on the only thread.

Updates come with the image.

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
compiled plugins. Those of calls alone need only Node: run `npm ci --ignore-scripts` in this
folder, copy `node_modules/livekit-client/dist/livekit-client.umd.js` to `web/livekit.js` (not to
be committed) and run `node --test tests/calls.mjs`. To run just that stage from the repository root, use
`docker build --target media -f crates/diddy-browser-server/Dockerfile .`.

For a call check, use two test accounts on separate browser profiles in a private,
encrypted room. Verify audio in both directions, mute while a permission prompt is
open, try the camera, start and stop screen sharing, then leave. Confirm that the
browser releases the devices. Open Games and Watch together during the call, check
that both accounts see the same activity, then reload to check plugin preferences.
