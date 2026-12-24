# gpui_platform_ios (patched)

`gpui_platform_ios` 0.3.0 from crates.io (GPUI's experimental platform for iPhone and iPad), patched
in through `[patch.crates-io]` in the workspace `Cargo.toml`. Its example and tests are left out.

The changes, each marked "Diddy patch":

- `src/ios/files.rs`: `prompt_for_paths` opens the system's dialog for files, `prompt_for_new_path`
  gives a new file in the app's folder of the Files app, and `ios::pick_photos` opens the dialog for
  photos and videos. Upstream answers the first two with an error.

When GPUI is upgraded, check whether upstream has the dialogs; re-apply what it lacks. When nothing is
left, delete this directory and the patch entry.
