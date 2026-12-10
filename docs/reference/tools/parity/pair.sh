#!/bin/sh
# Screenshots the old client (display $OLD, default :98) and Diddy (display $NEW, default :99)
# and writes NAME-old.png, NAME-new.png and NAME-pair.png (side by side at 50 %) to OUT_DIR.
# usage: pair.sh OUT_DIR NAME     (needs ImageMagick)
set -eu
out=$1 name=$2
import -display "${OLD:-:98}" -window root "$out/$name-old.png"
import -display "${NEW:-:99}" -window root "$out/$name-new.png"
convert "$out/$name-old.png" "$out/$name-new.png" -resize 50% +append "$out/$name-pair.png"
echo "$out/$name-pair.png"
