//! Code blocks: the header label, when a block is collapsed, and syntax highlighting.
//!
//! Highlighting runs syntect's grammars (the Sublime Text packages) and sorts
//! every token into a [`Token`] kind; the theme decides the colours, so the same
//! result works in light and dark themes.

use std::ops::Range;
use std::str::FromStr;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use syntect::highlighting::{
    Color, HighlightIterator, HighlightState, Highlighter, ScopeSelectors, StyleModifier, Theme,
    ThemeItem, ThemeSettings,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

pub const COLLAPSE_AFTER_LINES: usize = 14;
/// The height of a collapsed block's content.
pub const COLLAPSED_HEIGHT: f32 = 300.;
/// The height of a line of code.
pub const LINE_HEIGHT: f32 = 19.;
/// How long "Copied" stays after copying.
pub const COPIED_FOR: std::time::Duration = std::time::Duration::from_secs(2);
/// Blocks longer than this are not highlighted, so a huge paste stays cheap.
const HIGHLIGHT_MAX_BYTES: usize = 64 * 1024;

/// The header of a code block: the language the sender named, else "Code".
pub fn label(language: Option<&str>) -> String {
    match language.map(str::trim).filter(|lang| !lang.is_empty()) {
        Some(lang) => lang.to_owned(),
        None => diddy_i18n::t!("Code").to_owned(),
    }
}

/// Whether the copy button still says "Copied", `copied_at` being when it was pressed.
pub fn shows_copied(copied_at: Option<web_time::Instant>, now: web_time::Instant) -> bool {
    copied_at.is_some_and(|at| now.saturating_duration_since(at) < COPIED_FOR)
}

/// Whether a block is long enough to be collapsed.
pub fn is_collapsible(text: &str) -> bool {
    text.trim_end().lines().count() > COLLAPSE_AFTER_LINES
}

/// The lines of `text` that a collapsed block has room for, the last one maybe
/// cut off by its edge. Only these are laid out, so a long block costs no more
/// than a short one in every frame.
pub fn collapsed_head(text: &str) -> &str {
    // Enough to fill the height; the padding above them only adds to it.
    let lines = (COLLAPSED_HEIGHT / LINE_HEIGHT).ceil() as usize;
    match text.match_indices('\n').nth(lines - 1) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// The `tokens`, which are in order, of the first `len` bytes of their text.
pub fn tokens_within(
    tokens: &[(Range<usize>, Token)],
    len: usize,
) -> impl Iterator<Item = (Range<usize>, Token)> + '_ {
    tokens
        .iter()
        .take_while(move |(range, _)| range.start < len)
        .map(move |(range, token)| (range.start..range.end.min(len), *token))
}

/// The highlighted pieces of a block: byte ranges and what they are.
pub type Tokens = Vec<(Range<usize>, Token)>;

/// What a highlighted piece of code is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Token {
    Comment,
    Keyword,
    String,
    /// Numbers and literals such as `true` and `null`.
    Constant,
    Function,
    /// Types, classes and HTML tag names.
    Type,
    /// HTML attributes and JSON keys.
    Attribute,
}

impl Token {
    const ALL: [Token; 7] = [
        Token::Comment,
        Token::Keyword,
        Token::String,
        Token::Constant,
        Token::Function,
        Token::Type,
        Token::Attribute,
    ];

    /// The scopes of the grammars that belong to the kind, in theme selector syntax.
    fn selectors(self) -> &'static str {
        match self {
            Token::Comment => "comment",
            Token::Keyword => "keyword, storage, keyword.operator.word",
            Token::String => "string, string.quoted",
            Token::Constant => "constant.numeric, constant.language, constant.character",
            Token::Function => "entity.name.function, support.function, variable.function",
            Token::Type => {
                "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, \
                 support.type, support.class, storage.type.numeric, entity.name.tag"
            }
            Token::Attribute => "entity.other.attribute-name, meta.mapping.key string",
        }
    }

    /// The kind as a colour code, to carry it through syntect's highlighter.
    fn code(self) -> u8 {
        self as u8 + 1
    }

    fn from_code(code: u8) -> Option<Token> {
        Token::ALL.get(usize::from(code).checked_sub(1)?).copied()
    }
}

/// How long the grammars stay after a block was highlighted.
pub const KEEP_GRAMMARS: std::time::Duration = std::time::Duration::from_secs(30);

/// The grammars, as long as somebody holds them ([`grammars`]): with their
/// compiled patterns they take several megabytes, and the result is kept with
/// the message.
static SYNTAXES: Mutex<Weak<SyntaxSet>> = Mutex::new(Weak::new());

/// The grammars, read now if nobody holds them: call it off the UI thread.
pub fn grammars() -> Arc<SyntaxSet> {
    let mut loaded = SYNTAXES.lock().unwrap_or_else(PoisonError::into_inner);
    loaded.upgrade().unwrap_or_else(|| {
        let syntaxes = Arc::new(SyntaxSet::load_defaults_newlines());
        *loaded = Arc::downgrade(&syntaxes);
        syntaxes
    })
}

/// A theme whose "colours" are [`Token`] codes in the red channel.
static TOKENS: LazyLock<Theme> = LazyLock::new(|| Theme {
    settings: ThemeSettings {
        foreground: Some(Color::BLACK),
        ..ThemeSettings::default()
    },
    scopes: Token::ALL
        .iter()
        .filter_map(|kind| {
            Some(ThemeItem {
                scope: ScopeSelectors::from_str(kind.selectors()).ok()?,
                style: StyleModifier {
                    foreground: Some(Color {
                        r: kind.code(),
                        g: 0,
                        b: 0,
                        a: 255,
                    }),
                    ..StyleModifier::default()
                },
            })
        })
        .collect(),
    ..Theme::default()
});

/// The grammar for the language a sender named, by name or file extension.
fn syntax_for<'a>(syntaxes: &'a SyntaxSet, language: &str) -> Option<&'a SyntaxReference> {
    let lower = language.trim().to_ascii_lowercase();
    let name = match lower.as_str() {
        // There is no TypeScript grammar among the defaults; JavaScript's is close.
        "ts" | "typescript" | "tsx" | "jsx" | "mjs" | "cjs" | "javascript" | "node" => "js",
        "sh" | "shell" | "bash" | "zsh" | "console" | "shellscript" => "sh",
        "py" | "python" | "python3" => "py",
        "rs" | "rust" => "rs",
        "htm" | "html" | "xhtml" => "html",
        "jsonc" | "json5" => "json",
        "yml" => "yaml",
        "c++" => "cpp",
        "c#" | "csharp" => "cs",
        other => other,
    };
    syntaxes
        .find_syntax_by_token(name)
        .or_else(|| syntaxes.find_syntax_by_name(language.trim()))
}

/// Whether [`highlight`] is worth calling: a language is named and the text is
/// not too long.
pub fn highlights(text: &str, language: Option<&str>) -> bool {
    language.is_some_and(|language| !language.trim().is_empty())
        && text.len() <= HIGHLIGHT_MAX_BYTES
}

/// The highlighted pieces of `text` as byte ranges, in order and without gaps
/// between tokens of the same kind. Unknown or missing languages give none.
///
/// Slow the first time a language is seen: call it off the UI thread.
pub fn highlight(text: &str, language: Option<&str>) -> Tokens {
    if !highlights(text, language) {
        return Vec::new();
    }
    let syntaxes = grammars();
    let Some(syntax) = language.and_then(|language| syntax_for(&syntaxes, language)) else {
        return Vec::new();
    };
    let highlighter = Highlighter::new(&TOKENS);
    let mut parse = ParseState::new(syntax);
    let mut state = HighlightState::new(&highlighter, ScopeStack::new());
    let mut tokens: Tokens = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let Ok(ops) = parse.parse_line(line, &syntaxes) else {
            // A grammar that fails on this text: what was found so far stays.
            break;
        };
        let mut at = offset;
        for (style, piece) in HighlightIterator::new(&mut state, &ops, line, &highlighter) {
            let range = at..at + piece.len();
            at = range.end;
            let Some(kind) = Token::from_code(style.foreground.r) else {
                continue;
            };
            match tokens.last_mut() {
                Some((last, last_kind)) if *last_kind == kind && last.end == range.start => {
                    last.end = range.end;
                }
                _ => tokens.push((range, kind)),
            }
        }
        offset += line.len();
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds_of<'a>(text: &'a str, language: &str) -> Vec<(&'a str, Token)> {
        highlight(text, Some(language))
            .into_iter()
            .map(|(range, kind)| (&text[range], kind))
            .collect()
    }

    #[test]
    fn the_label_is_the_language_or_code() {
        assert_eq!(label(Some("rust")), "rust");
        assert_eq!(label(Some("  ")), "Code");
        assert_eq!(label(None), "Code");
    }

    #[test]
    fn only_code_in_a_named_language_is_highlighted() {
        assert!(highlights("let x = 1;", Some("rust")));
        assert!(!highlights("let x = 1;", None));
        assert!(!highlights("let x = 1;", Some(" ")));
        assert!(!highlights(
            &"x".repeat(HIGHLIGHT_MAX_BYTES + 1),
            Some("rust")
        ));
    }

    #[test]
    fn copied_shows_for_two_seconds() {
        let at = std::time::Instant::now();
        assert!(!shows_copied(None, at));
        assert!(shows_copied(Some(at), at));
        assert!(shows_copied(
            Some(at),
            at + std::time::Duration::from_millis(1900)
        ));
        assert!(!shows_copied(Some(at), at + COPIED_FOR));
    }

    #[test]
    fn blocks_over_fourteen_lines_collapse() {
        let lines = |n: usize| vec!["x"; n].join("\n");
        assert!(!is_collapsible(&lines(14)));
        assert!(is_collapsible(&lines(15)));
        // A trailing newline is no line of its own.
        assert!(!is_collapsible(&format!("{}\n", lines(14))));
    }

    #[test]
    fn a_collapsed_block_lays_out_the_lines_that_fit() {
        let lines = |n: usize| (1..=n).map(|i| i.to_string()).collect::<Vec<_>>();
        // The 16th line is cut off by the edge, a 17th would be below it.
        for n in [1, 14, 15, 16] {
            let text = lines(n).join("\n");
            assert_eq!(collapsed_head(&text), text, "{n} lines");
        }
        for n in [17, 1000] {
            let text = lines(n).join("\n");
            assert_eq!(collapsed_head(&text), lines(16).join("\n"), "{n} lines");
        }
    }

    #[test]
    fn the_lines_of_a_collapsed_block_fill_its_height() {
        let head = "x\n".repeat(100);
        let shown = collapsed_head(&head).split('\n').count() as f32;
        assert!(shown * LINE_HEIGHT >= COLLAPSED_HEIGHT);
        assert!((shown - 1.) * LINE_HEIGHT < COLLAPSED_HEIGHT);
    }

    #[test]
    fn empty_lines_count_in_a_collapsed_block() {
        let text = format!("{}end", "\n".repeat(20));
        // Sixteen empty lines: fifteen breaks between them.
        assert_eq!(collapsed_head(&text), "\n".repeat(15));
    }

    #[test]
    fn tokens_stop_at_the_end_of_the_shown_text() {
        let tokens = [
            (0..2, Token::Keyword),
            (4..9, Token::String),
            (9..12, Token::Comment),
        ];
        let within = |len| tokens_within(&tokens, len).collect::<Vec<_>>();
        assert_eq!(within(12), tokens);
        // One that runs past the end is cut, one that starts there is left out.
        assert_eq!(within(9), tokens[..2]);
        assert_eq!(within(6), [(0..2, Token::Keyword), (4..6, Token::String)]);
        assert_eq!(within(4), tokens[..1]);
        assert!(within(0).is_empty());
    }

    #[test]
    fn rust_is_highlighted() {
        let tokens = kinds_of("fn main() { let s = \"hi\"; } // done\n", "rust");
        assert!(tokens.contains(&("fn", Token::Keyword)), "{tokens:?}");
        assert!(tokens.contains(&("main", Token::Function)), "{tokens:?}");
        assert!(
            tokens
                .iter()
                .any(|(text, kind)| text.contains("hi") && *kind == Token::String)
        );
        assert!(
            tokens
                .iter()
                .any(|(text, kind)| text.contains("done") && *kind == Token::Comment)
        );
    }

    #[test]
    fn common_languages_are_highlighted() {
        // Held, or every text reads them anew.
        let _grammars = grammars();
        for (language, text) in [
            ("js", "const x = 1; // one\n"),
            ("typescript", "let n: number = 2;\n"),
            ("python", "def f():\n    return 'a'\n"),
            ("json", "{\"key\": true}\n"),
            ("bash", "echo \"hi\" # say\n"),
            ("html", "<p class=\"a\">x</p>\n"),
        ] {
            assert!(!highlight(text, Some(language)).is_empty(), "{language}");
        }
    }

    #[test]
    fn json_keys_and_html_attributes_are_attributes() {
        let tokens = kinds_of("<a href=\"x\">y</a>\n", "html");
        assert!(tokens.contains(&("href", Token::Attribute)), "{tokens:?}");
        assert!(tokens.contains(&("a", Token::Type)), "{tokens:?}");
    }

    #[test]
    fn unknown_or_missing_languages_stay_plain() {
        assert!(highlight("fn main() {}", None).is_empty());
        assert!(highlight("fn main() {}", Some("no-such-language")).is_empty());
    }

    #[test]
    fn ranges_are_in_order_and_on_char_boundaries() {
        let text = "let ä = \"ö\"; // ü\nlet b = 2;\n";
        let tokens = highlight(text, Some("rust"));
        let mut end = 0;
        for (range, _) in &tokens {
            assert!(range.start >= end);
            assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
            end = range.end;
        }
        assert!(end <= text.len());
    }
}
