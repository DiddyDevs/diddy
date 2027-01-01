# gpui_platform_ios (patched)

`gpui_platform_ios` 0.3.0 from crates.io (GPUI's experimental platform for iPhone and iPad), patched
in through `[patch.crates-io]` in the workspace `Cargo.toml`. Its example and tests are left out.

The changes, each marked "Diddy patch":

- `src/ios/files.rs`: `prompt_for_paths` opens the system's dialog for files, `prompt_for_new_path`
  gives a new file in the app's folder of the Files app, and `ios::pick_photos` opens the dialog for
  photos and videos. Upstream answers the first two with an error.
- `src/ios/notifications.rs`: GPUI's system notifications, which upstream leaves out, with the sound,
  the badge and the permission of a phone (`ios::show_notification`, `ios::set_badge`,
  `ios::notification_access`). A tap that starts the app is kept until the app listens.
- `src/ios/text_input.rs`: the field the keyboard sees. `ios::set_text_field` says what is typed into
  it (`TextFieldKind`), from which it has its content type, keyboard, quotes and secrecy;
  `ios::show_edit_menu` opens the system's menu over a text and does what it offers; the space bar
  moves the cursor; `ios::set_keyboard_field` gives the keyboard to a `UITextField` of the app
  instead, as password managers only know those. The keyboard learns of what the app changed by
  itself, and grey predictions stay out of the text. The tokenizer is made once.
  A field that belongs to no sign-in says so, and one that takes the keyboard over from another one
  has its corrections and suggestions.
- `src/ios/window.rs`, `src/ios/events.rs`: a touch has the phase of the message that brought it and
  is not held back at the edge of the screen; what the keyboard covers follows its curve in every
  frame; the back gesture also goes by its speed; two fingers send GPUI's `PinchEvent`.
  A window is only active once its scene is.
- `src/ios/application.rs`: the display link asks for up to 120 frames a second, and only while
  the app is active and GPUI has asked for another frame. An idle screen or the app in the
  background does not wake it at the display refresh rate. `active_window` tells the window while the
  user is in the app; upstream always answers that there is none.
- `src/ios/platform.rs`: pictures come from the pasteboard as well, and a copied PNG goes to it;
  links to X go through the system, where Universal Links open the X app instead of the Safari
  view's web page.
- `src/ios/feedback.rs`: `ios::haptic` lets the phone tick, knock or refuse.
- `src/ios/native_views.rs`, `src/ios/split.rs`: `gpui::NativeView` shows views of UIKit, which
  upstream only does on macOS and beneath all it draws. Here they lie between what is drawn before
  and after them, so that UIKit's glass has something to refract, and get the fingers that nothing
  over them takes. The test is in
  `crates/diddy/tests/native_views.rs`.
- `src/ios/rules.rs`: the rules of all this as pure functions with their tests. They run on any
  computer as part of `diddy-ios`, whose `main.rs` includes the file.

When GPUI is upgraded, check whether upstream has them; re-apply what it lacks. When nothing is
left, delete this directory and the patch entry.
