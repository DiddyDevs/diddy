# Plugins

Plugins are sandboxed WebAssembly components that add slash commands to the
message box and react to messages. A plugin cannot read files, open network
connections or see anything of Diddy beyond what the permissions below give it.

## Installing

Settings → Plugins → **Install from folder…** or **Install from zip…**. The
folder or archive holds `plugin.json` and the `.wasm` it names; a zip may wrap
both in one top-level folder. Diddy shows what the plugin asks for before it
installs it, and marks permissions an update adds. Plugins can be switched off
or removed in the same place. Removing one deletes its stored data.

## Writing a plugin

A plugin is a component for the `plugin` world in
[`crates/diddy-plugins/wit/plugin.wit`](../crates/diddy-plugins/wit/plugin.wit)
(`diddy:plugin@1.0.0`). Any language with component model support works; the
example in [`examples/plugins/hello`](../examples/plugins/hello) is Rust:

```sh
examples/plugins/hello/build.sh   # needs rustup; adds the wasm32-wasip2 target
```

Then install the folder `examples/plugins/hello/dist` and type `/shrug` or
`/hello` in a room.

To start your own, copy the example and adjust the path to the WIT file in
`wit_bindgen::generate!` (or copy `plugin.wit` next to your source). The crate
type must be `cdylib`; `cargo build --release --target wasm32-wasip2` produces
the component directly.

### `plugin.json`

```json
{
  "id": "hello",
  "name": "Hello",
  "version": "0.1.0",
  "author": "Diddy contributors",
  "description": "Example plugin.",
  "permissions": ["commands", "read-messages", "storage", "notifications"],
  "entry": "hello.wasm",
  "api_version": 1
}
```

| Field | Rules |
|---|---|
| `id` | 1–48 of `a-z`, `0-9`, `-`, `_`, starting with a letter or digit. It names the plugin's folder; installing the same id again is an update. |
| `name`, `author` | Required, up to 64 characters. |
| `version` | Semantic version. |
| `description` | Optional, up to 280 characters. |
| `permissions` | See below. Unknown names are rejected. |
| `entry` | Relative path of the component, ending in `.wasm`, with `/` separators. |
| `api_version` | `1`. |

### Exports

| Function | When it is called |
|---|---|
| `init() -> list<command-spec>` | Once after loading. Returns the slash commands; names are up to 32 of `a-z`, `0-9`, `-`, `_`. At most 32 commands. |
| `on-message(message-event)` | A new message arrived in a room that is open. Needs `read-messages`. |
| `on-command(command-invocation) -> command-result` | The user ran one of the plugin's commands. |

`command-result` is `send(text)` (send `text` instead of what was typed),
`handled` (send nothing) or `failed(reason)` (show `reason` and keep the typed
text). Sent text is **Markdown**, so escape what should appear literally.

When two plugins register the same command, the one whose id sorts first gets it.
Commands run from the room's message box. A reply, an edit, a file caption or a
message in a thread is sent as typed.

`on-message` sees messages sent in the last five minutes, after the server has
accepted them, once each. It does not see history that is loaded when a room is
opened or scrolled back, edits, replies in threads, images and other files, or
rooms that are not open. It **does** see the
user's own messages, including those your plugin sent: check `is-own` before
replying, or the plugin answers itself until the rate limit stops it.

### Permissions

| In `plugin.json` | Shown to the user as | Allows |
|---|---|---|
| `commands` | Add slash commands to the message box | The commands from `init` are registered. |
| `read-messages` | Read the messages of rooms you open | `on-message` is called. |
| `send-messages` | Send messages as you | `send-message`, to the room of the current message or command. |
| `notifications` | Show notifications | `notify`. Suppressed while notifications are off or on Do Not Disturb. |
| `storage` | Store its own data on this device | `storage-get`, `storage-set`, `storage-delete`. |
| `user-id` | See your Matrix ID | `own-user-id`. |

A host function called without its permission returns an error; it does not
trap. `log` needs no permission and writes to Diddy's log (`DIDDY_LOG`).

A `send(text)` command result does not need `send-messages`: it is the user who
ran the command.

Storage belongs to the plugin on this device. It is not synced and not separate
per account.

### Limits

| | Limit |
|---|---|
| Instructions per call | 200 million (wasmtime fuel) |
| Time per call | 2 seconds |
| Memory | 64 MiB |
| `.wasm` file | 32 MiB |
| Messages sent | 10 per 10 seconds, 32 KiB each, to be queued within one call |
| Notifications | 5 per 10 seconds; title 128 bytes, body 1 KiB |
| Actions (send, notify) per call | 8 |
| Storage | 256 keys; key 128 bytes, value 64 KiB, 1 MiB in total |

A call that exceeds fuel, time or memory, or that panics, ends the instance;
the next event starts a fresh one. After three failures in a row the plugin is
switched off until the user switches it on again. Messages and notifications
queued by a failed call are dropped; storage writes are kept.

The standard library of the target works, but the WASI context is empty: no
files, environment variables, arguments or sockets. Clocks and randomness work.

## How it is built

The host lives in `crates/diddy-plugins` and depends on neither GPUI nor Matrix.
It takes plain-data events and returns the actions plugins asked for;
`crates/diddy-ui/src/plugins.rs` feeds it and performs them. Plugin code runs on
background threads, one message at a time.

On disk: `<data dir>/plugins/<id>/plugin.json` and the entry file,
`<data dir>/plugins/<id>/data/` for storage, and
`<data dir>/plugins/state.json` for which plugins are enabled and which
permissions were granted.

### Why wasmtime and the component model (not Extism)

* The previous client ran plugins as sandboxed iframes with a `postMessage`
  protocol (storage, resize, open-link). A native client has no browser, so the
  sandbox has to come from the runtime.
* `wasmtime` gives the limits we need directly: fuel (instruction budget), epoch
  interruption (wall clock), and a per-store memory cap. A trap never unwinds into
  the app; the manager drops the instance and restarts or disables the plugin.
* The WIT interface is typed and versioned, and doubles as the author's SDK:
  `wit-bindgen` generates the plugin side for Rust (and other languages).
  Extism would add a second ABI layer on top of an older wasmtime and an untyped
  byte-buffer interface.
* Pure Rust plus Cranelift: builds on Linux, macOS and Windows without extra system libraries.

### Platforms

Linux and Windows compile plugins to native code. macOS runs them in wasmtime's
Pulley interpreter, which is slower but needs no executable memory: the signed
app uses the hardened runtime, and native code would need the
`com.apple.security.cs.allow-unsigned-executable-memory` entitlement.

## Testing

`cargo test -p diddy-plugins` uses small hand-written components and needs no
wasm toolchain. After running the example's `build.sh` it also loads the real
`hello.wasm`.
