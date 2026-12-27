// The hints in index.html: a missing one costs a round trip, a wrong one a second download.
import test from "node:test";
import assert from "node:assert/strict";
import {access, readFile} from "node:fs/promises";

const web = new URL("../web/", import.meta.url);
const page = await readFile(new URL("index.html", web), "utf8");
const links = [...page.matchAll(/<link ([^>]*)>/g)].map(([, tag]) =>
  Object.fromEntries([...tag.matchAll(/([a-z]+)(?:="([^"]*)")?/g)].map(([, name, value]) => [name, value ?? ""])));
const hinted = rel => links.filter(link => link.rel === rel).map(link => link.href);
// Made by wasm-bindgen, after these tests.
const built = ["diddy.js", "diddy_bg.wasm"];

async function imports(name) {
  const source = await readFile(new URL(name, web), "utf8");
  return [...source.matchAll(/^import (?:.* from )?"\.\/([^"]+)";/gm)].map(([, file]) => file);
}

test("every module the page starts with is asked for at once", async () => {
  const needed = new Set();
  const open = ["start.js"];
  while (open.length) {
    for (const file of await imports(open.pop())) {
      if (!needed.has(file)) open.push(file);
      needed.add(file);
    }
  }
  assert.ok(needed.size > 5);
  const modules = hinted("modulepreload");
  assert.deepEqual([...needed].filter(file => !modules.includes(file)), []);
  assert.deepEqual(
    modules.filter(file => !needed.has(file)),
    ["diddy.js", "plugins/games/games.js", "plugins/watch-together/watch-together.js"],
  );
});

test("the hinted files exist", async () => {
  for (const {href} of links) {
    if (!built.includes(href)) await access(new URL(href, web));
  }
});

test("a preload is the request fetch() makes", () => {
  const preloads = links.filter(link => link.rel === "preload");
  assert.deepEqual(preloads.map(link => link.href), ["diddy_bg.wasm", "plugins/catalog.json"]);
  for (const link of preloads) {
    assert.equal(link.as, "fetch");
    // CORS without credentials for other origins: the mode of a plain fetch().
    assert.equal(link.crossorigin, "");
  }
});
