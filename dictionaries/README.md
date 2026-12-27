# Dictionaries that are not part of Diddy

Hunspell dictionaries for spell checking whose license differs from Diddy's. No crate builds them in and no package
contains them: the app downloads one, from a fixed commit and with a checked SHA-256, when somebody writes in its
language. The files here are kept in this repository only so that they have a stable address.

| Folder | Files | Source | License |
| --- | --- | --- | --- |
| `de` | `de_DE.aff`, `de_DE.dic` | igerman98 by Björn Jacke, unchanged from `dictionaries/de` 3.0.0 of [wooorm/dictionaries](https://github.com/wooorm/dictionaries) | GPL-2.0 or GPL-3.0, see `de/COPYRIGHT` and the texts beside it |

The license of this repository does not apply to these folders, and theirs applies to nothing else.

Never change or move a file here that a released version of Diddy asks for: old versions ask for the commit they know,
and a new dictionary is a new commit with a new checksum in the app.
