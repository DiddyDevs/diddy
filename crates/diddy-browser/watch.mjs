// The YouTube IFrame API needs a non-opaque origin. Use only the fixed player
// from this checkout for that frame. No plugin-supplied script runs in it.
import { readFile, writeFile } from "node:fs/promises";
const page = await readFile("player.html", "utf8");
const scripts = /<script src="diddy.js"><\/script>\s*<script>([\s\S]*?)<\/script>/;
const player = page.match(scripts);
if (!player) throw new Error("Cannot locate the Watch together player");
await writeFile("web/watch.html", page.replace(scripts, '<script type="module" src="./player.js"></script>'));
await writeFile("web/player.js", 'import {diddy} from "./watch-channel.js";\n' + player[1]);
