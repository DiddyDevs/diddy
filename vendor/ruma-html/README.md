# ruma-html (patched)

`ruma-html` 0.10.0 from crates.io (the HTML parser and sanitizer of Matrix
messages, used by the SDK's sanitizer and by Diddy's `from_html`), patched in
through `[patch.crates-io]` in the workspace `Cargo.toml`. Upstream's `LICENSE`
(MIT) comes from the ruma repository; the published crate has none.

In `src/sanitizer_config/clean.rs`, check every attribute with a URI scheme
rule, including those after an unrelated attribute. The regression test is
`checks_uri_schemes_after_unrelated_attributes` in diddy-core.

The changes in `src/html.rs`, each marked "Diddy patch" (#870):

- `Html::parse` feeds the parser in small pieces and stops once the elements
  and comments created weigh more than `MAX_WEIGHT` (about the bytes of their
  start tags). A parser opens open formatting tags again in every paragraph, so
  35 KB of them took 2.6 GB. No normal event comes near the limit; what is over
  it is dropped. The source is also cut at `MAX_SOURCE`, for the work that
  grows with its square without creating elements. The byte order mark is
  removed before parsing, because the tokenizer would drop one at the start of
  every piece.
- `Node` is dropped in a loop: a deep tree overflowed the stack.
- Tests of both.

`html5ever` is 0.40 instead of upstream's 0.39, with one type spelled out in
`src/sanitizer_config/clean.rs` that the newer `string_cache` leaves open.

The manifest is rewritten without upstream's lint list and integration tests
(their files are not copied); `rustfmt.toml` keeps upstream's formatting.

When the SDK moves to another `ruma-html`, check whether upstream bounds what it
builds; otherwise copy the new version and re-apply the changes.
