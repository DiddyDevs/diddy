# Side-by-side screenshots of the old client and Diddy

Everything runs headless on Linux: a local Synapse with seeded rooms, the old client's web build in
a WebKitGTK window on one X display, and Diddy on another. `pair.sh` writes both screenshots and a
side-by-side image. Development tooling only: Diddy itself has no test homeserver.

## 1. Homeserver

```sh
python3 -m venv ~/synapse-venv && ~/synapse-venv/bin/pip install matrix-synapse
mkdir ~/hs && cd ~/hs
~/synapse-venv/bin/python -m synapse.app.homeserver --server-name localhost \
  --config-path homeserver.yaml --generate-config --report-stats=no
```

In `homeserver.yaml`, remove `- ::1` from `bind_addresses` where the sandbox has no IPv6, and add at
the end, on a new line after the closing `# vim:ft=yaml` comment:

```yaml
enable_registration: true
enable_registration_without_verification: true
experimental_features:
  msc3575_enabled: true
  msc4186_enabled: true # simplified sliding sync, which Diddy needs
presence: {enabled: true}
rc_message: {per_second: 1000, burst_count: 1000}
rc_registration: {per_second: 1000, burst_count: 1000}
rc_login: {address: {per_second: 1000, burst_count: 1000}, account: {per_second: 1000, burst_count: 1000}, failed_attempts: {per_second: 1000, burst_count: 1000}}
rc_joins: {local: {per_second: 1000, burst_count: 1000}}
rc_invites: {per_room: {per_second: 1000, burst_count: 1000}, per_user: {per_second: 1000, burst_count: 1000}}
```

Start it with `~/synapse-venv/bin/python -m synapse.app.homeserver -c homeserver.yaml`, then run
`python3 seed.py` once. If an HTTP proxy is set, add `NO_PROXY=localhost,127.0.0.1` to every
command here, so the scripts and both clients reach the server directly.

Synapse's simplified sliding sync sends no unread counts; Diddy counts them itself, so badges only
appear for messages that arrive while it runs (`python3 say.py mia studio-chat "Hi"`).

## 2. The old client

```sh
git clone https://github.com/Lndr2501/diddy old-diddy && cd old-diddy/cinny
cp ../config.json . && npm ci && npm run build
npx vite preview --host 127.0.0.1 --port 4175 &
Xvfb :98 -screen 0 1280x800x24 &
DISPLAY=:98 python3 /path/to/oldview.py &   # needs python3-gi and gir1.2-webkit2-4.1
```

Log in as ava by putting a session into `localStorage`, then reload. This also marks the Matrix
intro and the welcome guide as seen and keeps the members drawer closed, as in
`docs/reference/old-client`; leave those two keys out to screenshot the guides:

```sh
python3 ctl.py "nav http://127.0.0.1:4175/" "js fetch('http://localhost:8008/_matrix/client/v3/login', {method: 'POST', body: JSON.stringify({type: 'm.login.password', identifier: {type: 'm.id.user', user: 'ava'}, password: 'diddy-test-pw'})}).then(r => r.json()).then(j => { localStorage.setItem('cinny_access_token', j.access_token); localStorage.setItem('cinny_device_id', j.device_id); localStorage.setItem('cinny_user_id', j.user_id); localStorage.setItem('cinny_hs_base_url', 'http://localhost:8008'); localStorage.setItem('diddy-intro-seen:' + j.user_id, '1'); localStorage.setItem('diddyOnboarding:' + j.user_id, JSON.stringify({done: true, dismissedSpaces: []})); localStorage.setItem('settings', JSON.stringify({themeId: 'light-theme', useSystemTheme: false, syncSettings: false, isPeopleDrawer: false})); location.reload(); }); 1"
```

To log in again (another user, or after reseeding), first clear the old session, including its
crypto store; otherwise the client stops at "The connection could not be started":

```sh
python3 ctl.py "js indexedDB.databases().then(ds => Promise.all(ds.map(d => new Promise(r => { const q = indexedDB.deleteDatabase(d.name); q.onsuccess = q.onerror = q.onblocked = r; })))).then(() => { localStorage.clear(); location.reload(); }); 1"
```

The web build routes with hashes: `ctl.py "nav http://127.0.0.1:4175/#/home/"` opens Home. Use
`themeId: 'dark-theme'` for dark.

## 3. Diddy

GPUI needs Vulkan; Mesa's lavapipe works on a display without a GPU (Debian/Ubuntu:
`mesa-vulkan-drivers`). Without clang 21 the `livekit` feature cannot build, so turn it off for
screenshots: `diddy-core = { path = "crates/diddy-core", default-features = false }` in the root
`Cargo.toml`, locally only.

```sh
cargo build -p diddy --profile ci
Xvfb :99 -screen 0 1280x800x24 &
DISPLAY=:99 target/ci/diddy &
```

Log in with homeserver `http://localhost:8008`, user `ava`, password `diddy-test-pw`. With
`xdotool` on the 1280×800 display:

```sh
export DISPLAY=:99
xdotool mousemove 600 179 click 1 key ctrl+a type "http://localhost:8008"; xdotool key Return; sleep 3
xdotool mousemove 600 350 click 1 type ava; xdotool mousemove 600 437 click 1 type diddy-test-pw
xdotool key Return
```
 The theme is
`theme_mode` and `theme` (`light` or `dark`) in `~/.local/share/diddy/settings.json`; restart
Diddy after changing it.

## 4. Screenshots

Open the same room in both clients, then `./pair.sh OUT_DIR room-light`. The repository's own
pairs live on the branch `t3/parity-screens`.
