# matrix-sdk (patched)

`matrix-sdk` from [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk) (Apache-2.0) at
`b57870d3ba5195723639bfa9b504b715d94af069`, the revision the workspace pins, patched in through
`[patch."https://github.com/matrix-org/matrix-rust-sdk"]` in the workspace `Cargo.toml`. The other
SDK crates still come from Git. (`vendor/matrix-sdk` is something else: it forwards MatrixRTC's
older revision to this crate.)

The changes, each marked "Diddy patch":

- `src/event_cache/redecryptor.rs`: room keys that arrive together (a key backup, an import) are
  looked up room by room instead of key by key, and so are withheld notices and the timeline's
  requests to decrypt again.
- `src/event_cache/caches/mod.rs`: `all_events_of_type` is now `all_events_of_sessions`. For more
  than 8 sessions of a room it reads the room's events once and filters them itself.

Why: every lookup takes the event cache's cross-process lock, which writes to the store, and the
IndexedDB store reads every event of the room to find those of one session. Upstream did that twice
for every key, so the 4017 keys of a backup took 30 s in a browser and 40 s with SQLite before the
work was done. With the patch it takes 2 s and 4 s. Which events decrypt, and with what encryption
info, is unchanged. The test is in `crates/diddy-core/src/key_backup_test.rs`.

The manifest is rewritten with the workspace's values written out; upstream's tests, changelog and
dev-dependencies are left out, and `rustfmt.toml` keeps upstream's formatting. The crate is excluded
from the workspace, so its own unit tests do not run here. To run upstream's after a change, copy
the two files into a checkout of the revision above and run
`cargo test -p matrix-sdk --features testing,bundled-sqlite --lib -- event_cache`.

When the SDK is updated, check whether upstream looks up received keys in batches. If it does,
delete this directory and its patch entry; otherwise copy the new version and re-apply the changes.
