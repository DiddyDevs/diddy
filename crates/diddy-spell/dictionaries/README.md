# Dictionaries

The English Hunspell dictionary bundled into Diddy for the composer's spell checking, taken
unchanged from [wooorm/dictionaries](https://github.com/wooorm/dictionaries) (UTF-8 version):

| Files | Source | License |
| --- | --- | --- |
| `en_US.aff`, `en_US.dic` | `dictionaries/en` 4.0.0, SCOWL/Hunspell en_US 2020.12.07 | MIT AND BSD, see `LICENSE-en_US` |

The German dictionary is not bundled here. Diddy downloads it from `dictionaries/de` at the pinned
commit in `crates/diddy-spell/src/lib.rs`, checks the SHA-256 of both files, and leaves spell
checking off if either fails. Its license is GPL-2.0 or GPL-3.0, see `dictionaries/de/` in the
repository.
