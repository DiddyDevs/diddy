//! Push to talk (#84), as the previous client has it
//! (`plugins/call/pushToTalk.ts`): in this mode the call's microphone is off
//! unless the push-to-talk key is held, in the window or, read from the
//! system, while Diddy is in the background.
//!
//! Rules:
//! - holding the key (in the window or from the system) opens the microphone;
//! - letting go of the last one closes it after the release delay, and
//!   pressing again meanwhile keeps it open;
//! - while deafened ("full mute") it never opens and closes at once.
//!
//! Pure, so it is tested without a window or a call; `push_to_talk.rs` wires
//! it to the keys and the call.

use std::time::Duration;

use global_hotkey::hotkey::{Code, HotKey, Modifiers as SystemModifiers};
use gpui::Modifiers;

/// The release delays the settings offer end here.
pub const MAX_RELEASE_DELAY_MS: u16 = 500;

/// The release delay of the settings, at most [`MAX_RELEASE_DELAY_MS`].
pub fn release_delay(ms: u16) -> Duration {
    Duration::from_millis(u64::from(ms.min(MAX_RELEASE_DELAY_MS)))
}

/// A push-to-talk key as the settings store it: `ctrl+shift+space`, the
/// modifiers first and GPUI's name of the key last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Cmd on macOS, the Windows or Super key elsewhere.
    pub platform: bool,
    pub key: String,
}

/// Sets the modifier `part` names on `hotkey`; false if it names none.
fn set_modifier(hotkey: &mut Hotkey, part: &str) -> bool {
    let flag = match part {
        "ctrl" | "control" => &mut hotkey.ctrl,
        "alt" | "option" => &mut hotkey.alt,
        "shift" => &mut hotkey.shift,
        "cmd" | "super" | "platform" | "meta" | "win" => &mut hotkey.platform,
        _ => return false,
    };
    *flag = true;
    true
}

/// Reads a stored key; `None` for an empty or broken one. The `+` key itself
/// is stored as a trailing `+` (`ctrl++`).
pub fn parse_hotkey(text: &str) -> Option<Hotkey> {
    let text = text.trim().to_lowercase();
    let (mods, key) = if text == "+" {
        ("", "+")
    } else if let Some(mods) = text.strip_suffix("++") {
        (mods, "+")
    } else {
        match text.rsplit_once('+') {
            Some((mods, key)) => (mods, key),
            None => ("", text.as_str()),
        }
    };
    let mut hotkey = Hotkey {
        ctrl: false,
        alt: false,
        shift: false,
        platform: false,
        key: key.to_owned(),
    };
    // A modifier alone is not a key.
    if key.is_empty() || set_modifier(&mut hotkey.clone(), key) {
        return None;
    }
    for part in mods.split('+').filter(|part| !part.is_empty()) {
        if !set_modifier(&mut hotkey, part) {
            return None;
        }
    }
    Some(hotkey)
}

/// Keys that type text into a field, as GPUI names them.
pub(crate) fn types_text(key: &str) -> bool {
    key == "space" || key.chars().count() == 1
}

impl Hotkey {
    /// The key as the settings store it: `ctrl+alt+shift+super+key`, which
    /// [`parse_hotkey`] reads back.
    pub fn to_setting(&self) -> String {
        let mut text = String::new();
        for (on, name) in [
            (self.ctrl, "ctrl"),
            (self.alt, "alt"),
            (self.shift, "shift"),
            (
                self.platform,
                if cfg!(target_os = "macos") {
                    "cmd"
                } else {
                    "super"
                },
            ),
        ] {
            if on {
                text.push_str(name);
                text.push('+');
            }
        }
        text.push_str(&self.key);
        text
    }

    /// A key press in the window with these modifiers is this key. Function
    /// and Caps Lock do not count.
    pub fn is_pressed_by(&self, key: &str, modifiers: &Modifiers) -> bool {
        key.eq_ignore_ascii_case(&self.key)
            && modifiers.control == self.ctrl
            && modifiers.alt == self.alt
            && modifiers.shift == self.shift
            && modifiers.platform == self.platform
    }

    /// Letting go of the key, whatever the modifiers are by then.
    pub fn is_released_by(&self, key: &str) -> bool {
        key.eq_ignore_ascii_case(&self.key)
    }

    /// Letting go of one of its modifiers ends the hold too.
    pub fn is_released_by_modifiers(&self, modifiers: &Modifiers) -> bool {
        (self.ctrl && !modifiers.control)
            || (self.alt && !modifiers.alt)
            || (self.shift && !modifiers.shift)
            || (self.platform && !modifiers.platform)
    }

    /// A press in the window counts unless it types into a text field: a
    /// plain letter as the key must still be typeable in the composer.
    pub fn counts_in_window(&self, typing: bool) -> bool {
        !typing || self.ctrl || self.alt || self.platform || !types_text(&self.key)
    }

    /// The key for the system, to hear it while Diddy is in the background;
    /// `None` for a key the system hotkeys cannot name.
    pub fn system_hotkey(&self) -> Option<HotKey> {
        let mut mods = SystemModifiers::empty();
        if self.ctrl {
            mods |= SystemModifiers::CONTROL;
        }
        if self.alt {
            mods |= SystemModifiers::ALT;
        }
        if self.shift {
            mods |= SystemModifiers::SHIFT;
        }
        if self.platform {
            mods |= SystemModifiers::META;
        }
        let code = system_code(&self.key)?;
        Some(HotKey::new(Some(mods), code))
    }
}

/// GPUI's name of a key as the system hotkeys' key code.
pub fn system_code(key: &str) -> Option<Code> {
    let letter = |c: char| -> Option<Code> {
        Some(match c {
            'a' => Code::KeyA,
            'b' => Code::KeyB,
            'c' => Code::KeyC,
            'd' => Code::KeyD,
            'e' => Code::KeyE,
            'f' => Code::KeyF,
            'g' => Code::KeyG,
            'h' => Code::KeyH,
            'i' => Code::KeyI,
            'j' => Code::KeyJ,
            'k' => Code::KeyK,
            'l' => Code::KeyL,
            'm' => Code::KeyM,
            'n' => Code::KeyN,
            'o' => Code::KeyO,
            'p' => Code::KeyP,
            'q' => Code::KeyQ,
            'r' => Code::KeyR,
            's' => Code::KeyS,
            't' => Code::KeyT,
            'u' => Code::KeyU,
            'v' => Code::KeyV,
            'w' => Code::KeyW,
            'x' => Code::KeyX,
            'y' => Code::KeyY,
            'z' => Code::KeyZ,
            '0' => Code::Digit0,
            '1' => Code::Digit1,
            '2' => Code::Digit2,
            '3' => Code::Digit3,
            '4' => Code::Digit4,
            '5' => Code::Digit5,
            '6' => Code::Digit6,
            '7' => Code::Digit7,
            '8' => Code::Digit8,
            '9' => Code::Digit9,
            '-' => Code::Minus,
            '=' => Code::Equal,
            '[' => Code::BracketLeft,
            ']' => Code::BracketRight,
            '\\' => Code::Backslash,
            ';' => Code::Semicolon,
            '\'' => Code::Quote,
            ',' => Code::Comma,
            '.' => Code::Period,
            '/' => Code::Slash,
            '`' => Code::Backquote,
            _ => return None,
        })
    };
    let key = key.to_ascii_lowercase();
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return letter(c);
    }
    Some(match key.as_str() {
        "space" => Code::Space,
        "enter" => Code::Enter,
        "tab" => Code::Tab,
        "backspace" => Code::Backspace,
        "delete" => Code::Delete,
        "insert" => Code::Insert,
        "home" => Code::Home,
        "end" => Code::End,
        "pageup" => Code::PageUp,
        "pagedown" => Code::PageDown,
        "up" => Code::ArrowUp,
        "down" => Code::ArrowDown,
        "left" => Code::ArrowLeft,
        "right" => Code::ArrowRight,
        "pause" => Code::Pause,
        "scrolllock" => Code::ScrollLock,
        "printscreen" => Code::PrintScreen,
        "f1" => Code::F1,
        "f2" => Code::F2,
        "f3" => Code::F3,
        "f4" => Code::F4,
        "f5" => Code::F5,
        "f6" => Code::F6,
        "f7" => Code::F7,
        "f8" => Code::F8,
        "f9" => Code::F9,
        "f10" => Code::F10,
        "f11" => Code::F11,
        "f12" => Code::F12,
        "f13" => Code::F13,
        "f14" => Code::F14,
        "f15" => Code::F15,
        "f16" => Code::F16,
        "f17" => Code::F17,
        "f18" => Code::F18,
        "f19" => Code::F19,
        "f20" => Code::F20,
        "f21" => Code::F21,
        "f22" => Code::F22,
        "f23" => Code::F23,
        "f24" => Code::F24,
        _ => return None,
    })
}

/// How long a request for the microphone gets before it is sent again while
/// the call still reports the other state.
pub const MIC_RESEND: Duration = Duration::from_millis(400);

/// Whether to send the microphone state push to talk wants: when it changed,
/// or when the call still reports something else (the microphone button was
/// used, or a request raced with the next) and the last request is a moment
/// old. In push to talk the microphone is only open while the key is held.
pub fn should_send_mic(
    wanted_muted: bool,
    live_muted: bool,
    last_sent: Option<bool>,
    since_last: Option<Duration>,
) -> bool {
    if last_sent != Some(wanted_muted) {
        return true;
    }
    live_muted != wanted_muted && since_last.is_none_or(|since| since >= MIC_RESEND)
}

/// What holds the microphone open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The key, pressed while a Diddy window has focus.
    Window,
    /// The key, read from the system while Diddy is in the background.
    System,
}

/// What the caller does after a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Open the microphone.
    Open,
    /// Close the microphone.
    Close,
    /// Call [`PushToTalk::release_elapsed`] with `generation` after `delay`.
    CloseAfter {
        generation: u64,
        delay: Duration,
    },
}

/// The push-to-talk state of the call we are in.
#[derive(Clone, Debug, Default)]
pub struct PushToTalk {
    window: bool,
    system: bool,
    full_muted: bool,
    open: bool,
    /// The release that is waiting, by generation.
    pending: Option<u64>,
    generation: u64,
}

impl PushToTalk {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The key went down or up. `delay_ms` is the release delay setting.
    pub fn set_held(&mut self, source: Source, down: bool, delay_ms: u16) -> Step {
        match source {
            Source::Window => self.window = down,
            Source::System => self.system = down,
        }
        self.update(delay_ms)
    }

    /// Deafened or not: while deafened the microphone stays closed.
    pub fn set_full_muted(&mut self, full_muted: bool, delay_ms: u16) -> Step {
        self.full_muted = full_muted;
        self.update(delay_ms)
    }

    /// Forgets the held key and closes (the call ended, the mode was
    /// switched off).
    pub fn reset(&mut self) -> Step {
        let was_open = self.open;
        *self = Self {
            generation: self.generation + 1,
            ..Self::default()
        };
        if was_open { Step::Close } else { Step::Nothing }
    }

    /// The release delay of `generation` is over.
    pub fn release_elapsed(&mut self, generation: u64) -> Step {
        if self.pending != Some(generation) {
            return Step::Nothing;
        }
        self.pending = None;
        if self.open && !self.wanted() {
            self.open = false;
            Step::Close
        } else {
            Step::Nothing
        }
    }

    fn wanted(&self) -> bool {
        (self.window || self.system) && !self.full_muted
    }

    fn update(&mut self, delay_ms: u16) -> Step {
        if self.wanted() {
            self.pending = None;
            if self.open {
                return Step::Nothing;
            }
            self.open = true;
            return Step::Open;
        }
        if !self.open {
            self.pending = None;
            return Step::Nothing;
        }
        // Deafening closes at once; only letting go waits.
        let delay = if self.full_muted {
            Duration::ZERO
        } else {
            release_delay(delay_ms)
        };
        if delay.is_zero() {
            self.pending = None;
            self.open = false;
            return Step::Close;
        }
        if self.pending.is_some() {
            return Step::Nothing;
        }
        self.generation += 1;
        self.pending = Some(self.generation);
        Step::CloseAfter {
            generation: self.generation,
            delay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(control: bool, alt: bool, shift: bool, platform: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            platform,
            function: false,
        }
    }

    #[test]
    fn stored_keys_parse() {
        let key = parse_hotkey("ctrl+shift+space").expect("valid");
        assert!(key.ctrl && key.shift && !key.alt && !key.platform);
        assert_eq!(key.key, "space");
        assert_eq!(parse_hotkey("F13").expect("valid").key, "f13");
        assert_eq!(parse_hotkey("ctrl++").expect("valid").key, "+");
        assert_eq!(parse_hotkey("+").expect("valid").key, "+");
        assert_eq!(parse_hotkey(""), None);
        assert_eq!(parse_hotkey("ctrl+shift"), None);
        assert_eq!(parse_hotkey("hyper+a"), None);
    }

    #[test]
    fn a_press_needs_exactly_the_modifiers() {
        let key = parse_hotkey("ctrl+shift+space").expect("valid");
        assert!(key.is_pressed_by("space", &mods(true, false, true, false)));
        assert!(!key.is_pressed_by("space", &mods(true, false, false, false)));
        assert!(!key.is_pressed_by("space", &mods(true, true, true, false)));
        assert!(!key.is_pressed_by("enter", &mods(true, false, true, false)));
        assert!(key.is_released_by("space"));
        assert!(key.is_released_by_modifiers(&mods(false, false, true, false)));
        assert!(!key.is_released_by_modifiers(&mods(true, false, true, false)));
    }

    #[test]
    fn plain_text_keys_do_not_count_while_typing() {
        let letter = parse_hotkey("v").expect("valid");
        assert!(letter.counts_in_window(false));
        assert!(!letter.counts_in_window(true));
        assert!(!parse_hotkey("space").expect("valid").counts_in_window(true));
        assert!(parse_hotkey("f13").expect("valid").counts_in_window(true));
        assert!(
            parse_hotkey("ctrl+v")
                .expect("valid")
                .counts_in_window(true)
        );
        // Shift only changes what a letter types.
        assert!(
            !parse_hotkey("shift+v")
                .expect("valid")
                .counts_in_window(true)
        );
    }

    #[test]
    fn keys_are_stored_in_one_spelling() {
        for stored in ["a", "ctrl+alt+1", "shift+f13", "ctrl+shift+space", "ctrl++"] {
            let key = parse_hotkey(stored).expect("valid");
            assert_eq!(parse_hotkey(&key.to_setting()), Some(key));
        }
        // Modifiers in a fixed order, whatever order they were typed in.
        assert_eq!(
            parse_hotkey("shift+alt+ctrl+x").map(|key| key.to_setting()),
            Some("ctrl+alt+shift+x".into())
        );
    }

    #[test]
    fn keys_map_to_system_codes() {
        assert_eq!(system_code("space"), Some(Code::Space));
        assert_eq!(system_code("a"), Some(Code::KeyA));
        assert_eq!(system_code("7"), Some(Code::Digit7));
        assert_eq!(system_code("f13"), Some(Code::F13));
        assert_eq!(system_code("pagedown"), Some(Code::PageDown));
        assert_eq!(system_code("`"), Some(Code::Backquote));
        assert_eq!(system_code("+"), None);
        assert_eq!(system_code("pause"), Some(Code::Pause));
        let key = parse_hotkey("ctrl+shift+space").expect("valid");
        let system = key.system_hotkey().expect("nameable");
        assert_eq!(
            system,
            HotKey::new(
                Some(SystemModifiers::CONTROL | SystemModifiers::SHIFT),
                Code::Space
            )
        );
    }

    #[test]
    fn holding_opens_and_letting_go_waits_for_the_delay() {
        let mut ptt = PushToTalk::default();
        assert_eq!(ptt.set_held(Source::Window, true, 250), Step::Open);
        assert!(ptt.is_open());
        let Step::CloseAfter { generation, delay } = ptt.set_held(Source::Window, false, 250)
        else {
            panic!("letting go waits");
        };
        assert_eq!(delay, Duration::from_millis(250));
        assert!(ptt.is_open());
        assert_eq!(ptt.release_elapsed(generation), Step::Close);
        assert!(!ptt.is_open());
    }

    #[test]
    fn pressing_again_during_the_delay_keeps_it_open() {
        let mut ptt = PushToTalk::default();
        ptt.set_held(Source::Window, true, 250);
        let Step::CloseAfter { generation, .. } = ptt.set_held(Source::Window, false, 250) else {
            panic!("letting go waits");
        };
        assert_eq!(ptt.set_held(Source::Window, true, 250), Step::Nothing);
        assert_eq!(ptt.release_elapsed(generation), Step::Nothing);
        assert!(ptt.is_open());
    }

    #[test]
    fn no_delay_closes_at_once() {
        let mut ptt = PushToTalk::default();
        ptt.set_held(Source::System, true, 0);
        assert_eq!(ptt.set_held(Source::System, false, 0), Step::Close);
    }

    #[test]
    fn both_sources_must_let_go() {
        let mut ptt = PushToTalk::default();
        assert_eq!(ptt.set_held(Source::Window, true, 0), Step::Open);
        assert_eq!(ptt.set_held(Source::System, true, 0), Step::Nothing);
        assert_eq!(ptt.set_held(Source::Window, false, 0), Step::Nothing);
        assert_eq!(ptt.set_held(Source::System, false, 0), Step::Close);
    }

    #[test]
    fn deafened_never_opens_and_closes_at_once() {
        let mut ptt = PushToTalk::default();
        ptt.set_held(Source::Window, true, 250);
        assert_eq!(ptt.set_full_muted(true, 250), Step::Close);
        assert_eq!(ptt.set_held(Source::Window, true, 250), Step::Nothing);
        assert!(!ptt.is_open());
        assert_eq!(ptt.set_full_muted(false, 250), Step::Open);
    }

    #[test]
    fn reset_closes_and_drops_a_waiting_release() {
        let mut ptt = PushToTalk::default();
        ptt.set_held(Source::Window, true, 250);
        let Step::CloseAfter { generation, .. } = ptt.set_held(Source::Window, false, 250) else {
            panic!("letting go waits");
        };
        assert_eq!(ptt.reset(), Step::Close);
        assert_eq!(ptt.release_elapsed(generation), Step::Nothing);
        assert_eq!(ptt.reset(), Step::Nothing);
    }

    #[test]
    fn the_microphone_is_sent_when_it_changes_or_lags() {
        // First request, and a change.
        assert!(should_send_mic(true, false, None, None));
        assert!(should_send_mic(
            false,
            true,
            Some(true),
            Some(Duration::ZERO)
        ));
        // Sent and in step.
        assert!(!should_send_mic(
            true,
            true,
            Some(true),
            Some(Duration::ZERO)
        ));
        // Sent, the call has not caught up yet.
        assert!(!should_send_mic(
            true,
            false,
            Some(true),
            Some(Duration::from_millis(100))
        ));
        // The button opened it meanwhile: closed again a moment later.
        assert!(should_send_mic(
            true,
            false,
            Some(true),
            Some(Duration::from_millis(500))
        ));
    }

    #[test]
    fn the_delay_is_capped() {
        assert_eq!(release_delay(2000), Duration::from_millis(500));
        assert_eq!(release_delay(0), Duration::ZERO);
    }
}
