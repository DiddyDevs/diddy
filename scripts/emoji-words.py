#!/usr/bin/env python3
"""Writes the words that find an emoji (crates/diddy-ui/src/emoji/words/) from emojibase-data.

    npm pack emojibase-data && tar xf emojibase-data-*.tgz
    scripts/emoji-words.py package

en.tsv: emoji, further shortcodes (space), keywords (|)
de.tsv: emoji, name, keywords (|)

The further shortcodes are those of JoyPixels and Emojibase, which the previous client knew.
Left out: the ones of GitHub, which the `emojis` crate has, one that a second emoji uses as well,
and those of two letters ("no", "in"), which are more often text than an emoji.
"""

import json
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "crates/diddy-ui/src/emoji/words"
SHORTEST = 3


def main(package):
    def read(path):
        return json.loads((package / path).read_text(encoding="utf-8"))

    def codes(name):
        return {
            hexcode: [code] if isinstance(code, str) else code
            for hexcode, code in read(f"en/shortcodes/{name}.json").items()
        }

    github, joypixels, emojibase = codes("github"), codes("joypixels"), codes("emojibase")
    taken = {code for own in github.values() for code in own}
    emoji = [entry for entry in read("en/compact.json") if "group" in entry]
    further = {entry["hexcode"]: [] for entry in emoji}
    for source in (joypixels, emojibase):
        for entry in emoji:
            for code in source.get(entry["hexcode"], []):
                if len(code) >= SHORTEST and code not in taken:
                    taken.add(code)
                    further[entry["hexcode"]].append(code)

    def keywords(entry):
        name = entry["label"].lower()
        words = dict.fromkeys(tag.lower() for tag in entry.get("tags", []))
        return "|".join(word for word in words if word != name)

    def write(language, rows):
        lines = ["\t".join(row) + "\n" for row in rows if any(row[1:])]
        (OUT / f"{language}.tsv").write_text("".join(lines), encoding="utf-8", newline="\n")

    write(
        "en",
        ((e["unicode"], " ".join(further[e["hexcode"]]), keywords(e)) for e in emoji),
    )
    german = (entry for entry in read("de/compact.json") if "group" in entry)
    write("de", ((e["unicode"], e["label"], keywords(e)) for e in german))


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(Path(sys.argv[1]))
