# Translating Diddy

Diddy's interface texts are written in English in the code. Every other
language is a JSON file with the translations: the ones that ship with Diddy
are in `crates/diddy-i18n/locales/`, and anyone can load their own file in
**Settings → Appearance → Language**.

## The file

```json
{
  "_meta": {
    "code": "de",
    "name": "Deutsch",
    "englishName": "German",
    "authors": ["Your Name"]
  },
  "texts": {
    "Language": "Sprache",
    "Saved the template as {{path}}.": "Die Vorlage wurde als {{path}} gespeichert.",
    "{{count}} members": {
      "one": "{{count}} Mitglied",
      "other": "{{count}} Mitglieder"
    }
  },
  "contexts": {
    "verb": { "Open": "Öffnen" }
  }
}
```

- `_meta.code` is the language code (`de`, `pt-BR`), `name` the language's own
  name, `englishName` its English name, `authors` a list of names.
- In `texts`, the key is the English text and the value its translation.
  Translate the values, never the keys.
- `{{name}}` is a placeholder Diddy fills in. Keep every placeholder of the
  English text; do not add new ones.
- A text that depends on a number has plural forms. Its key is the English
  plural; give the forms your language needs (`zero`, `one`, `two`, `few`,
  `many`, `other`; `other` is always needed). A form may leave out
  `{{count}}`.
- `contexts` holds texts whose English wording means different things in
  different places, grouped by a short hint.
- Leave a text out (or empty) and it shows in English. A file for a regional
  variant (`pt-BR`) only needs the texts that differ from the base language
  (`pt`); the rest comes from there, then from English.

## Your own file, without building Diddy

1. In **Settings → Appearance → Language**, pick your language if Diddy has
   it, or English, and press **Export template**. The template lists every
   text, translated where the language already has it and in English
   otherwise.
2. Set `_meta` to your language and translate the texts.
3. Press **Load language file…**. Diddy checks the file and names what is
   wrong; a good file is kept on this device and picked right away. A file of
   a language Diddy ships replaces that language until you press
   **Remove language file**.

Texts that English no longer has (after an update reworded them) are
skipped when a file is loaded, so an older file keeps working. A file that
cannot be used any more is listed there with the reason; your choice of
language stays until you load a corrected one.

**System** follows the operating system's language when Diddy has it, else
its base language, else English.

## Adding a language to Diddy

1. Save your file as `crates/diddy-i18n/locales/<code>.json` and add it to
   `BUNDLED_JSON` in `crates/diddy-i18n/src/lib.rs`.
2. Run `cargo test -p diddy-i18n`: it fails on placeholder mistakes and on
   texts English no longer has.

## For developers

Write interface texts with the macros of `diddy_i18n`:

```rust
use diddy_i18n::{t, tc, tn, t_mark};

t!("Language")                                         // &'static str
t!("Saved the template as {{path}}.", path = shown)    // String
tc!("verb", "Open")                                    // a context
tn!("{{count}} member", "{{count}} members", n)        // plural forms
const SIZES: [&str; 2] = [t_mark!("Small"), t_mark!("Large")];
diddy_i18n::text(SIZES[0])                             // where it is shown
```

`cargo xtask i18n` collects every text these macros name into
`crates/diddy-i18n/locales/en.json`, the source of the template; a test fails
while that file is out of date. A reworded English text is a new text: update
or remove its translations in the shipped files, which the test also checks.
