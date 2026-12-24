# symphonia (patched)

Five crates of symphonia 0.5.5 from crates.io, patched in through
`[patch.crates-io]` in the workspace `Cargo.toml`. MPL-2.0, like upstream.

Upstream allocates what a file declares. A received file of 150 bytes could
ask for 32 TiB, and a failed allocation aborts the process. Every change is
marked "Diddy:":

| Crate | Change |
| --- | --- |
| `core` | `read_boxed_slice` and `read_boxed_slice_exact` take at most 32 MiB. |
| `format-isomp4` | Sample tables grow as they are read; a `trun` without per-sample fields is not walked; empty default samples and more than 65,536 PCM frames per packet are errors. |
| `format-riff`, `metadata` | INFO, comment and picture lengths go through the bounded read. |
| `codec-vorbis` | Codebooks have at most 65,536 entries and 262,144 values. |

The tests are in `crates/diddy-audio/src/hostile.rs`, as these crates are
not workspace members.

When updating symphonia, check whether upstream bounds these; re-apply what it
does not, otherwise delete the directory and its patch entries.
