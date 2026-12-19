# gpui_renderer_wgpu (patched)

`gpui_renderer_wgpu` 0.3.0 from crates.io (GPUI's Linux renderer and text
system), patched in through `[patch.crates-io]` in the workspace `Cargo.toml`.

The only change is in `src/cosmic_text_system.rs`, marked "Diddy patch":
families loaded as members of a font's fallback list (`FontFallbacks`) no
longer need a glyph for `m`. Upstream skips such faces, so Noto Color Emoji
never joined Diddy's emoji fallback list and cosmic-text drew emoji with
DejaVu Sans' monochrome glyphs instead (#644). Primary fonts keep the check.

When GPUI is upgraded, check whether upstream fixed this; if not, re-apply
the patch to the new version, otherwise delete this directory and the patch
entry.

The crate is excluded from the workspace: its tests need GPUI's test fonts,
which are not part of the published crate.
