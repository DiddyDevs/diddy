//! The recovery key: when to ask for it and what to send.

/// What the SDK says of the account's recovery, as far as it matters here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Not known yet.
    Unknown,
    /// There is no recovery key to enter.
    Disabled,
    Enabled,
    /// There is one, and this session misses some of what it protects.
    Incomplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verification {
    Unknown,
    Verified,
    Unverified,
}

/// Whether to show the banner that asks for the recovery key.
pub fn needed(verification: Verification, recovery: Recovery) -> bool {
    match recovery {
        Recovery::Incomplete => true,
        Recovery::Enabled => verification == Verification::Unverified,
        Recovery::Unknown | Recovery::Disabled => false,
    }
}

const BASE58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const KEY_LENGTH: std::ops::RangeInclusive<usize> = 46..=50;

/// Prepares what was typed: a key may be pasted with spaces or line breaks,
/// which are stripped; anything else is a passphrase and stays as typed apart
/// from the ends. The same rule as `diddy_core`'s. `None` if nothing is left.
pub fn input(typed: &str) -> Option<String> {
    let compact: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    let is_key = KEY_LENGTH.contains(&compact.chars().count())
        && compact.chars().all(|c| BASE58.contains(c));
    let input = if is_key {
        compact
    } else {
        typed.trim().to_owned()
    };
    (!input.is_empty()).then_some(input)
}

/// What to say when entering the key failed. `wrong`: the key itself was
/// refused, not only the attempt.
pub fn failure(wrong: bool) -> &'static str {
    if wrong {
        diddy_i18n::t!("That recovery key doesn't look right.")
    } else {
        diddy_i18n::t!("That recovery key or passphrase did not work")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_banner_asks_only_where_a_key_can_help() {
        use Recovery as R;
        use Verification as V;
        for verification in [V::Unknown, V::Verified, V::Unverified] {
            assert!(!needed(verification, R::Unknown));
            assert!(!needed(verification, R::Disabled));
            assert!(needed(verification, R::Incomplete));
        }
        assert!(needed(V::Unverified, R::Enabled));
        assert!(!needed(V::Verified, R::Enabled));
        assert!(!needed(V::Unknown, R::Enabled));
    }

    #[test]
    fn a_key_loses_its_spaces_and_a_passphrase_keeps_them() {
        let key = "EsTc 5rr14 Jhp Uc1hwCQrHpQWbNqXbbFqD3rBdBXPCjPw12zQ";
        let compact: String = key.split_whitespace().collect();
        assert_eq!(input(&format!("  {key}\n")), Some(compact));
        assert_eq!(
            input("  correct horse  battery "),
            Some("correct horse  battery".into())
        );
        assert_eq!(input(" \n"), None);
    }
}
