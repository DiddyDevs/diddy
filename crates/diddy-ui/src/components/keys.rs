//! The names of keys, as each system writes them.

use gpui::Modifiers;

/// A key with its modifiers: `Ctrl+Shift+Z` on Windows and Linux, `⌘⇧Z` on a Mac. The arrows
/// are drawn as arrows everywhere.
pub fn keys_label(modifiers: &Modifiers, key: &str, mac: bool) -> String {
    let mut parts = Vec::new();
    // In the order macOS and GPUI write them.
    for (pressed, name, symbol) in [
        (modifiers.control, "Ctrl", "^"),
        (modifiers.alt, "Alt", "⌥"),
        (modifiers.platform && mac, "", "⌘"),
        (modifiers.shift, "Shift", "⇧"),
        (modifiers.platform && !mac, "Super", ""),
    ] {
        if pressed {
            parts.push((if mac { symbol } else { name }).to_owned());
        }
    }
    parts.push(key_name(key, mac));
    parts.join(if mac { "" } else { "+" })
}

/// A key by itself, as it is written on the keyboard.
fn key_name(key: &str, mac: bool) -> String {
    let symbol = match key {
        "up" => "↑",
        "down" => "↓",
        "left" => "←",
        "right" => "→",
        "enter" if mac => "↩",
        "escape" if mac => "⎋",
        "tab" if mac => "⇥",
        "backspace" if mac => "⌫",
        _ => {
            let mut chars = key.chars();
            return match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            };
        }
    };
    symbol.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modifiers(control: bool, alt: bool, shift: bool, platform: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            platform,
            ..Modifiers::default()
        }
    }

    #[test]
    fn key_labels_read_like_windows_and_linux() {
        let ctrl_shift = modifiers(true, false, true, false);
        assert_eq!(keys_label(&ctrl_shift, "m", false), "Ctrl+Shift+M");
        assert_eq!(keys_label(&Modifiers::default(), "escape", false), "Escape");
        let alt_shift = modifiers(false, true, true, false);
        assert_eq!(keys_label(&alt_shift, "down", false), "Alt+Shift+↓");
        let ctrl = modifiers(true, false, false, false);
        assert_eq!(keys_label(&ctrl, "-", false), "Ctrl+-");
        assert_eq!(keys_label(&ctrl, "+", false), "Ctrl++");
        let logo = modifiers(false, false, false, true);
        assert_eq!(keys_label(&logo, "k", false), "Super+K");
    }

    #[test]
    fn key_labels_read_like_a_mac() {
        let command = modifiers(false, false, false, true);
        assert_eq!(keys_label(&command, "k", true), "⌘K");
        let command_shift = modifiers(false, false, true, true);
        assert_eq!(keys_label(&command_shift, "z", true), "⌘⇧Z");
        assert_eq!(keys_label(&command, "enter", true), "⌘↩");
        let option_command = modifiers(false, true, false, true);
        assert_eq!(keys_label(&option_command, "left", true), "⌥⌘←");
        assert_eq!(keys_label(&Modifiers::default(), "up", true), "↑");
    }
}
