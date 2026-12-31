//! `cargo xtask i18n [--check]`: collects the interface texts that the
//! `diddy_i18n` macros (`t!`, `tc!`, `tn!`, `t_mark!`) name in `crates/*/src`
//! into `crates/diddy-i18n/locales/en.json`, the English source translators
//! start from. `--check` (and a test) fail while that file is out of date.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use diddy_i18n::file::{self, Key, LocaleFile, Meta, Text};
use diddy_i18n::plural::Category;

/// The English source, relative to the workspace root.
pub const SOURCE_FILE: &str = "crates/diddy-i18n/locales/en.json";

/// Crates whose texts are not the interface's: the macros' own examples and
/// tests, and this tool.
const SKIPPED_CRATES: [&str; 2] = ["diddy-i18n", "xtask"];

pub fn run(root: &Path, check: bool) -> Result<()> {
    let expected = generate(root)?;
    let path = root.join(SOURCE_FILE);
    let current = fs::read_to_string(&path).unwrap_or_default();
    if current == expected {
        println!("{SOURCE_FILE} is up to date");
        return Ok(());
    }
    if check {
        bail!("{SOURCE_FILE} is out of date: run `cargo xtask i18n` and commit it");
    }
    fs::write(&path, expected).with_context(|| format!("writing {}", path.display()))?;
    println!("wrote {SOURCE_FILE}");
    Ok(())
}

/// What `en.json` has to contain for the sources under `root`.
pub fn generate(root: &Path) -> Result<String> {
    let mut found = Vec::new();
    for path in sources(root)? {
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        found.extend(
            extract(&text)
                .with_context(|| format!("in {relative}"))?
                .into_iter()
                .map(|text| (relative.clone(), text)),
        );
    }
    Ok(file::write(&source_file(found)?))
}

/// Every `.rs` file of the crates that may have interface texts, sorted.
fn sources(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let crates = root.join("crates");
    for entry in fs::read_dir(&crates).with_context(|| format!("listing {}", crates.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !SKIPPED_CRATES.contains(&name.as_str()) {
            collect(&entry.path().join("src"), &mut files)?;
        }
    }
    files.sort();
    Ok(files)
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, files)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

/// One text a macro names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub context: Option<String>,
    /// The English singular of a plural text.
    pub one: Option<String>,
    pub text: String,
    pub line: usize,
}

/// The English file for `found` (file, text) pairs: in the order found, each
/// text once.
fn source_file(found: Vec<(String, Found)>) -> Result<LocaleFile> {
    let mut entries: Vec<(Key, Text)> = Vec::new();
    let mut seen: BTreeMap<Key, (usize, String)> = BTreeMap::new();
    for (path, found) in found {
        let key = Key::new(found.context.as_deref(), &found.text);
        let text = match &found.one {
            None => Text::Single(found.text.clone()),
            Some(one) => Text::Plural(BTreeMap::from([
                (Category::One, one.clone()),
                (Category::Other, found.text.clone()),
            ])),
        };
        match seen.get(&key) {
            None => {
                seen.insert(
                    key.clone(),
                    (entries.len(), format!("{path}:{}", found.line)),
                );
                entries.push((key, text));
            }
            Some((index, _)) if entries[*index].1 == text => {}
            Some((_, first)) => bail!(
                "{path}:{} names {key} differently than {first}: a plural text needs the same \
                 singular everywhere, and a text is either plural or not (use a context to tell them apart)",
                found.line
            ),
        }
    }
    Ok(LocaleFile {
        meta: Meta {
            code: "en".into(),
            name: "English".into(),
            english_name: "English".into(),
            authors: Vec::new(),
        },
        entries,
    })
}

const MACROS: [(&str, usize); 4] = [("t", 1), ("tc", 2), ("tn", 2), ("t_mark", 1)];

/// The texts the macros in the Rust source `text` name, skipping comments
/// and string contents.
pub fn extract(text: &str) -> Result<Vec<Found>> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    let mut line = 1;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\n' => {
                line += 1;
                i += 1;
            }
            '/' if matches!(next, Some('/' | '*')) => {
                let end = skip_trivia(&chars, i);
                line += chars[i..end].iter().filter(|c| **c == '\n').count();
                i = end;
            }
            '"' => {
                let (_, end) = string(&chars, i)?;
                line += chars[i..end].iter().filter(|c| **c == '\n').count();
                i = end;
            }
            'r' | 'b' if raw_or_byte_string_start(&chars, i).is_some() => {
                let (_, end) = string(&chars, i)?;
                line += chars[i..end].iter().filter(|c| **c == '\n').count();
                i = end;
            }
            '\'' => i = char_literal_end(&chars, i),
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let name: String = chars[start..i].iter().collect();
                let Some((_, literals)) = MACROS.iter().find(|(m, _)| *m == name) else {
                    continue;
                };
                // Look ahead without moving the scanner, which counts lines as it goes.
                let mut at = skip_trivia(&chars, i);
                if chars.get(at) != Some(&'!') {
                    continue;
                }
                at = skip_trivia(&chars, at + 1);
                if !matches!(chars.get(at), Some('(' | '{' | '[')) {
                    continue;
                }
                at += 1;
                let mut texts = Vec::new();
                for n in 0..*literals {
                    if n > 0 {
                        at = skip_trivia(&chars, at);
                        if chars.get(at) != Some(&',') {
                            break;
                        }
                        at += 1;
                    }
                    at = skip_trivia(&chars, at);
                    let start = if chars.get(at) == Some(&'"') {
                        Some(at)
                    } else {
                        raw_or_byte_string_start(&chars, at)
                    };
                    let Some(start) = start else { break };
                    let (value, end) = string(&chars, start)?;
                    texts.push(value);
                    at = end;
                }
                if texts.len() != *literals {
                    bail!("line {line}: {name}! needs {literals} string literal(s) first");
                }
                let mut texts = texts.into_iter();
                let (context, one, text) = match name.as_str() {
                    "tc" => (texts.next(), None, texts.next()),
                    "tn" => (None, texts.next(), texts.next()),
                    _ => (None, None, texts.next()),
                };
                found.push(Found {
                    context,
                    one,
                    text: text.unwrap_or_default(),
                    line,
                });
            }
            _ => i += 1,
        }
    }
    Ok(found)
}

fn skip_trivia(chars: &[char], mut at: usize) -> usize {
    loop {
        at = skip_space(chars, at);
        match &chars[at..] {
            ['/', '/', ..] => {
                while at < chars.len() && chars[at] != '\n' {
                    at += 1;
                }
            }
            ['/', '*', ..] => {
                at += 2;
                let mut depth = 1;
                while depth > 0 && at < chars.len() {
                    match &chars[at..] {
                        ['/', '*', ..] => {
                            depth += 1;
                            at += 2;
                        }
                        ['*', '/', ..] => {
                            depth -= 1;
                            at += 2;
                        }
                        _ => at += 1,
                    }
                }
            }
            _ => return at,
        }
    }
}

fn skip_space(chars: &[char], mut at: usize) -> usize {
    while chars.get(at).is_some_and(|c| c.is_whitespace()) {
        at += 1;
    }
    at
}

/// Where the opening quote's prefix starts if `r"`, `r#"`, `b"`, `br#"` … start
/// at `i`.
fn raw_or_byte_string_start(chars: &[char], i: usize) -> Option<usize> {
    let mut at = i;
    if chars.get(at) == Some(&'b') {
        at += 1;
    }
    if chars.get(at) == Some(&'r') {
        at += 1;
        while chars.get(at) == Some(&'#') {
            at += 1;
        }
    }
    (at > i && chars.get(at) == Some(&'"') && (i == 0 || !is_ident(chars[i - 1]))).then_some(i)
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Reads the string literal starting at `start` (`"`, `r#"`, `b"` …): its
/// value and the index after it.
fn string(chars: &[char], start: usize) -> Result<(String, usize)> {
    let mut at = start;
    if chars.get(at) == Some(&'b') {
        at += 1;
    }
    let raw = chars.get(at) == Some(&'r');
    let mut hashes = 0;
    if raw {
        at += 1;
        while chars.get(at) == Some(&'#') {
            hashes += 1;
            at += 1;
        }
    }
    at += 1; // the opening quote
    let mut value = String::new();
    while at < chars.len() {
        let c = chars[at];
        if c == '"'
            && chars[at + 1..]
                .iter()
                .take(hashes)
                .filter(|c| **c == '#')
                .count()
                == hashes
        {
            return Ok((value, at + 1 + hashes));
        }
        if c == '\\' && !raw {
            let escaped = chars
                .get(at + 1)
                .copied()
                .context("unfinished string escape")?;
            at += 2;
            match escaped {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                '0' => value.push('\0'),
                '\\' | '"' | '\'' => value.push(escaped),
                '\n' => at = skip_space(chars, at),
                'u' => {
                    if chars.get(at) != Some(&'{') {
                        bail!("expected opening brace after \\u");
                    }
                    at += 1;
                    let mut code = 0;
                    let mut digits = 0;
                    loop {
                        let c = *chars.get(at).context("unterminated \\u escape")?;
                        at += 1;
                        match c {
                            '}' if digits > 0 => break,
                            '_' if digits > 0 => continue,
                            _ => {
                                let digit =
                                    c.to_digit(16).context("expected hex digit in \\u escape")?;
                                if digits == 6 {
                                    bail!("more than six digits in \\u escape");
                                }
                                code = code * 16 + digit;
                                digits += 1;
                            }
                        }
                    }
                    value.push(
                        char::from_u32(code).context("invalid Unicode scalar in \\u escape")?,
                    );
                }
                'x' => {
                    let hex = chars.get(at..at + 2).context("truncated \\x escape")?;
                    let high = hex[0]
                        .to_digit(16)
                        .context("invalid first digit in \\x escape")?;
                    let low = hex[1]
                        .to_digit(16)
                        .context("invalid second digit in \\x escape")?;
                    if high > 7 && chars[start] != 'b' {
                        bail!("non-ASCII \\x escape in string literal");
                    }
                    value.push(char::from((high * 16 + low) as u8));
                    at += 2;
                }
                other => bail!("unknown escape \\{other}"),
            }
            continue;
        }
        value.push(c);
        at += 1;
    }
    bail!("unterminated string literal")
}

/// The index after a char literal at `i`, or after the `'` of a lifetime.
fn char_literal_end(chars: &[char], i: usize) -> usize {
    match (chars.get(i + 1), chars.get(i + 2)) {
        (Some('\\'), _) => {
            let mut at = i + 3;
            while at < chars.len() && chars[at] != '\'' {
                at += 1;
            }
            at + 1
        }
        (Some(_), Some('\'')) => i + 3,
        _ => i + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str) -> Vec<(Option<String>, Option<String>, String)> {
        extract(source)
            .unwrap()
            .into_iter()
            .map(|f| (f.context, f.one, f.text))
            .collect()
    }

    fn single(text: &str) -> (Option<String>, Option<String>, String) {
        (None, None, text.to_owned())
    }

    #[test]
    fn every_macro_is_found() {
        let found = texts(
            r##"
            let a = t!("Language");
            let b = diddy_i18n::t!("Hello {{name}}", name = x);
            let c = tc!("verb", "Open");
            let d = tn!(
                "{{count}} member",
                "{{count}} members",
                n
            );
            const E: &str = t_mark!(r#"Say "hi""#);
            "##,
        );
        assert_eq!(
            found,
            [
                single("Language"),
                single("Hello {{name}}"),
                (Some("verb".into()), None, "Open".into()),
                (
                    None,
                    Some("{{count}} member".into()),
                    "{{count}} members".into()
                ),
                single("Say \"hi\""),
            ]
        );
    }

    #[test]
    fn macro_delimiters_and_comments_preserve_keys_and_lines() {
        for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
            let source = format!(
                r#"// t!["ignored"]
                t /* nested /* tc!("ignored", "too") */
                  */ ! // t_mark!{{"ignored"}}
                  {open} /* label */ "Settings" {close};
                tc!{open}"verb" /* context */, // translation
                    "Open"{close};
                tn ! /* plural */ {open} "member", /* nested /* comment */ */
                    "members", n {close};
                t_mark!{open}r"Title"{close};"#
            );
            let found = extract(&source).unwrap();
            assert_eq!(
                found.iter().map(|f| f.line).collect::<Vec<_>>(),
                [2, 5, 7, 9]
            );
            assert_eq!(found[2].one.as_deref(), Some("member"));
            let file =
                source_file(found.into_iter().map(|f| ("a.rs".into(), f)).collect()).unwrap();
            let keys: Vec<_> = file.entries.into_iter().map(|(key, _)| key).collect();
            assert_eq!(
                keys,
                [
                    Key::new(None, "Settings"),
                    Key::new(Some("verb"), "Open"),
                    Key::new(None, "members"),
                    Key::new(None, "Title"),
                ]
            );
        }
    }

    #[test]
    fn missing_literal_reports_the_macro_line() {
        let error = extract("\n tc /*\n */ ! [\"verb\", // missing\n TEXT]").unwrap_err();
        assert_eq!(
            error.to_string(),
            "line 2: tc! needs 2 string literal(s) first"
        );
    }

    #[test]
    fn comments_strings_and_lookalikes_are_skipped() {
        let found = texts(
            r#"
            // t!("in a comment")
            /* t!("in /* a nested */ block") */
            let s = "t!(\"in a string\")";
            let c = '"'; let l: &'a str = at!("x"); format!("{}", t!("Yes"));
            let q = '\''; let r#t = 1;
            "#,
        );
        assert_eq!(found, [single("Yes")]);
    }

    #[test]
    fn escapes_are_unescaped() {
        let found = texts(
            r#"t!("A\tB \u{2026} \"q\" \
            continued")"#,
        );
        assert_eq!(found, [single("A\tB … \"q\" continued")]);
    }

    #[test]
    fn rust_hex_and_unicode_escapes() {
        let found = texts(r#"b"\xFF"; t!("\x41\n\u{1F_600}\u{4__2_}\\")"#);
        assert_eq!(found, [single("A\n😀B\\")]);
    }

    #[test]
    fn malformed_escapes_return_errors() {
        for escape in [
            r"\u",
            r"\u123}",
            r"\u{",
            r"\u{41",
            r"\u{}",
            r"\u{_1}",
            r"\u{0000001}",
            r"\u{D800}",
            r"\u{110000}",
            r"\x",
            r"\x4",
            r"\x+1",
            r"\xFG",
            r"\x80",
        ] {
            for suffix in ["", "\")"] {
                let source = format!("t!(\"{escape}{suffix}");
                let Err(error) = extract(&source) else {
                    panic!("accepted {source}");
                };
                assert!(
                    error.to_string().contains(&escape[..2]),
                    "{source}: {error}"
                );
            }
        }
    }

    #[test]
    fn lines_are_counted() {
        let found = extract("\n\nlet s = \"a\nb\";\nt!(\"x\")").unwrap();
        assert_eq!(found[0].line, 5);
    }

    #[test]
    fn a_macro_without_a_literal_fails() {
        assert!(extract("t!(TEXT)").is_err());
        assert!(extract("tc!(\"verb\")").is_err());
    }

    #[test]
    fn texts_are_listed_once_and_plurals_must_agree() {
        let found = |text: &str, one: Option<&str>| {
            (
                "a.rs".to_owned(),
                Found {
                    context: None,
                    one: one.map(str::to_owned),
                    text: text.into(),
                    line: 1,
                },
            )
        };
        let file = source_file(vec![found("B", None), found("A", None), found("B", None)]).unwrap();
        let keys: Vec<&str> = file.entries.iter().map(|(k, _)| k.text.as_str()).collect();
        assert_eq!(keys, ["B", "A"]);
        assert!(source_file(vec![found("n", Some("one")), found("n", Some("1"))]).is_err());
        assert!(source_file(vec![found("n", Some("one")), found("n", None)]).is_err());
    }

    #[test]
    fn en_json_is_up_to_date() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let expected = generate(&root).unwrap();
        let current = fs::read_to_string(root.join(SOURCE_FILE)).unwrap();
        assert!(
            current == expected,
            "{SOURCE_FILE} is out of date: run `cargo xtask i18n` and commit it"
        );
    }
}
