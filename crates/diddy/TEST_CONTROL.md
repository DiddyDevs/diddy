# Test control (automated call tests)

A development hook that lets a script drive the real app and read audio meters, for end-to-end call tests on machines without GUI scripting (macOS over SSH without Accessibility or Screen Recording permission, headless Linux).

It is behind the cargo feature `test-control`, which is **off by default and never part of release or packaging builds**:

```
cargo build --profile ci -p diddy --features test-control
```

## Environment

| Variable | Effect |
| --- | --- |
| `DIDDY_TEST_CONTROL=<port>` | Listen on `127.0.0.1:<port>` (loopback only). Unset: nothing listens. |
| `DIDDY_TEST_AUDIO_INPUT=<file.wav>` | The microphone reads this WAV (signed 16-bit PCM, mono or stereo, any rate; resampled to 48 kHz) in a loop, in real time, through the normal audio processing. No microphone permission is needed. Unset: the real device. |
| `DIDDY_TEST_CURRENT_FORMAT=1` | Calls are joined and started in the current MatrixRTC format (sticky events). Without it Diddy starts them in the format of before 2026, which Element rings for. |
| `DIDDY_TEST_PHONE_SCREEN=1` | Sharing the screen waits for the recording extension of the iOS app on 127.0.0.1:47812 instead of recording this computer. `scripts/fake-broadcast.py` plays the extension. |
| `DIDDY_TEST_HOMESERVER=<url>` | The homeserver the sign-in of the app for iPhone starts with. |
| `DIDDY_TEST_SETTINGS=<json>` | The app for iPhone starts with these settings, if it has none yet, and without the introductions of a first start. |
| `DIDDY_TEST_LOG=<file>` | The app for iPhone writes its log there. |
| `DIDDY_TEST_CPU_PROFILE=1` | Samples the processor from the start of the program on, until `cpu_profile_stop` (feature `profiling`). |
| `DIDDY_PROFILE_DIR=<dir>` | A separate profile (existing). |
| `DIDDY_LOG_DIR=<dir>` | A separate log folder (not feature-gated). |

While in a call, the log (target `diddy::test_control`) gets one line every 2 s with all meters.

## Protocol

Newline-delimited JSON over TCP. A request is one line `{"cmd": "<name>", ...arguments}` (an optional `"id"` is echoed). The reply is one line: the result fields plus `"ok": true`, or `{"ok": false, "error": "..."}`. Commands run on the app's main thread through the same code the UI uses (`Core` commands, `AppState`, the call view's join and mute actions). Several connections may be open; requests run concurrently.

| `cmd` | Arguments | Result |
| --- | --- | --- |
| `ping` | | `{"pong": true, "pid": N}` (use it to wait for the port) |
| `status` | | `session`, `sync`, `encryption`, `selected_room`, `in_call`, `rooms[]` (`id`, `name`, `is_dm`, `is_encrypted`, `call: {active, members}`) |
| `login` | `homeserver`, `user`, `password` | `Core::login` like the login page, then waits for the session and the first key query. Replies like `status` without rooms, plus `crypto_settled`. |
| `setup_recovery` | `password?`, `passphrase?` | What Settings, Security does: creates cross-signing and the recovery key. Returns `recovery_key` (test accounts only) and `encryption`. |
| `recover` | `key` | Unlocks secret storage, which verifies this session. Returns `encryption`. |
| `open_room` | `room_id` | Selects the room in the UI (moves the rail to it). |
| `send_message` | `room_id`, `body` | Sends like the composer (Markdown per the setting). |
| `join_call` | `room_id`, `audio` (default true: microphone on), `video` (default false) | Opens the room and joins like the call button; waits until the join finished. Replies like `call_state`. Fails with the join error. |
| `leave_call` | | Leaves; replies like `call_state`. |
| `set_mute` | `muted` | The microphone button of the control bar. Needs a call that is up. |
| `select_devices` | `input?`, `output?` | Device names from `list_devices`; `""` is the system default; absent leaves it. Stored in the settings like the device menu does. |
| `list_devices` | | `inputs[]`, `outputs[]`, selected devices, `test_audio_input` |
| `call_state` | | See below. |
| `touch` | `phase` (`started`, `moved`, `ended`, `cancelled`), `x`, `y` | One step of a finger, as a phone reports it. A window narrower than 700 px has the layout of a phone, and so has one of a phone on its side (844 × 390). |
| `pinch` | `phase` (as above), `x`, `y`, `percent` | Two fingers around that point, spread to `percent` of their distance since the last step. |
| `back_gesture` | `phase` (as above), `percent` | The swipe from the left edge, so far across. Replies whether something `claimed` it. |
| `insets` | `top`, `bottom`, `keyboard?`, `left?`, `right?` | What a notch, a home indicator and a keyboard cover, in px, from now on. `left` and `right` are those of a phone on its side. |
| `sharing` | | From now on the picture viewer has its buttons to share and to save to the photos, as on an iPhone. |
| `photo_library` | `paths` | From now on the attach button offers photos and videos as on an iPhone, and choosing some brings these files. |
| `wake` | | What waking from sleep, or coming back from the background on a phone, does: the sync starts afresh. |
| `open_settings` | `page?` (as `notifications`) | Opens the settings. |
| `change_settings` | `values` | Changes settings by their names in `settings.json`, for example `{"stay_connected": false}`. |
| `choose_icon` | `id` | What a press on an app icon in Settings, Appearance does. Returns the `app_icon` that is marked at once; `status` has it once the system took it. Needs open settings. |
| `scroll` | `x`, `y`, `dy`, `steps` (default 1), `every_ms` (default 16) | Moves the mouse there and turns the wheel: `steps` times by `dy` px, up if positive. |
| `type` | `text`, `every_ms` (default 16) | Types into whatever has the keyboard, one character at a time. |
| `key` | `keystroke` (`ctrl-k`, `escape`) | Presses a key or a shortcut. Replies whether something `claimed` it. |
| `members` | `show` | Shows or hides the list of members beside the room. |
| `frames` | | Feature `profiling`: what the main thread did since the last `frames`, see "Profiling". |
| `cpu_profile_start`, `cpu_profile_stop` | stop: `path` | Feature `profiling`: samples the processor and writes the samples to a file. |
| `quit` | | Replies, then quits (leaving the call). |

`encryption` has `own_device_cross_signed` (this device is verified by the account's cross-signing), `device`, `cross_signing {master, self_signing, user_signing, complete}`, `has_identity`, `recovery`, `backup`. Media keys are only accepted from cross-signed devices, so a call between two devices where one has `own_device_cross_signed: false` is expected to be silent.

### `call_state`

```
joined, joining,
session: { room_id, status, own_member_id, muted, deafened, encrypted,
           participants: [{ member_id, user_id, device_id, is_local, connected,
                            audio_track_subscribed, decryptable, unable_to_decrypt,
                            speaking, mic_muted, camera_on, audio_meter }] },
interruptions: { notice, mic_problem, missing_keys, ping_ms, system_sound,
                 ended_reason, call_error },
meters: { published_mic, playback_mix, remote: [{ member_id, meter }] }
```

`notice` is a code, the same in every language: `no_speakers`, `camera_stopped`, `previous_camera_not_restarted`, `screen_share_ended` or `unverified_device`. `call_error` is the text as shown, in the interface's language.

`ended_reason` is only there for a call that broke (`connection_lost`, `refused`, ...): one that is simply over, because everybody left for example, has no `session` any more.

(The app has no single "interruptions" type; this object collects what the call view shows as problems.)

### Meters

Each meter is `{rms_dbfs, peak_dbfs, window_samples, frames, samples}`: RMS and peak in dBFS over the last second (-120 is silence or nothing) and the frames and samples counted since the call started. They sit at:

- `published_mic`: frames handed to LiveKit for publishing, after noise suppression and the soundboard mix (`diddy-call/src/microphone.rs`, `forward`). A muted microphone sends nothing, so `frames` stops growing.
- `remote[]` and `participants[].audio_meter`: decoded PCM of each remote audio track after E2EE decryption (`session.rs`, receiving task of `start_receiving`). A meter exists only while the track is subscribed (`audio_track_subscribed`); frames that cannot be decrypted show up as no frames or silence.
- `playback_mix`: what the playback callback hands to the output device (`audio.rs`, `MixSource::refill`).

## Profiling

The feature `profiling` (Linux; it includes `test-control` and is off by default as well) measures the running app without `perf`:

- **Frames**: GPUI's own journal of the main thread. `frames` replies with every frame (`at`, `draw_us` with its phases `layout_us`, `prepaint_us` and `paint_us`, `present_us`, `shown`), the tasks by where they were spawned, the views and the actions that took long, and `marks`: when a room was opened, a key pressed, and the rooms, messages and members first drawn. Times are microseconds since the program started. `skipped` counts the frames the display offered that needed no drawing; `lost` should be 0.
- **CPU samples** of all threads with their whole stacks (`crates/diddy-cpu-profiler`), one per millisecond of processor time at most. Waiting is not in them.

`draw_us` is the work of Diddy and GPUI. `present_us` hands the frame to the graphics driver; with software Vulkan (lavapipe) it also waits for threads that do the work of the graphics card, so compare it only with itself.

`scripts/perf` runs whole scenarios with it: start, initial sync, idle, switching rooms, scrolling, typing, quick search, a large member list, and 50 messages a second.

```
# The program: optimised, with names, lines and frame pointers.
RUSTFLAGS="-C force-frame-pointers=yes" CFLAGS=-fno-omit-frame-pointer CXXFLAGS=-fno-omit-frame-pointer \
  cargo build --workspace --bin diddy --features diddy/profiling --profile profiling

# Once: a homeserver with one heavy account (400 rooms, 3000 members, 5200 messages in one room).
python3 -m venv venv && venv/bin/pip install matrix-synapse
venv/bin/python scripts/perf/homeserver.py seed init
venv/bin/python scripts/perf/homeserver.py seed run &
venv/bin/python scripts/perf/homeserver.py seed seed

# Three initial syncs, which leave the state that all other runs start from in out/state.
venv/bin/python scripts/perf/run.py prepare --binary target/profiling/diddy --seed seed --out out
# Three runs of every scenario, with samples and again without, then metrics.json and the graphs.
venv/bin/python scripts/perf/run.py measure --binary target/profiling/diddy --out out
venv/bin/python scripts/perf/run.py report --out out
```

Let nothing else run meanwhile, and do not run two at once: both change the times. `machine_cores_busy` in `metrics.json` tells a disturbed run, as it counts the whole machine next to `app_cores_busy`. Keep a binary under a name of its own, since `report` reads its symbols. `--only switch type` measures some of the scenarios, `--first 3` adds runs to those that are there.

What the numbers are not: there is no graphics card, no network delay and no keyboard or display in them. Keys and the wheel are handed to GPUI directly, and the 50 messages a second come from `flood.py`, as Synapse with SQLite cannot store so many; the server refuses the read receipts for them, so the open room stays unread.

To compare another binary, copy `out/state` into a new folder and run `measure` and `report` with that. Stop the `homeserver.py seed run` of the seeding first, as the runs use its port. `report` needs `llvm-symbolizer`, and the binary where it was when it ran.

## iPhone

`.github/workflows/ios-simulator.yml` builds the app for the simulator of an iPhone with this feature, starts a homeserver and runs the tests in `packaging/ios/simulator/DiddyUITests`, which use both real taps and this protocol. It keeps their screenshots.

## Client

`scripts/test-control.py --port N <cmd> ['<json arguments>']` prints the reply (exit 0 on `ok`, 1 on an error reply, 2 when unreachable).
