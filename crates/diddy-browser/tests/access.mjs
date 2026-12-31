import test from "node:test";
import assert from "node:assert/strict";

class Element {
  children = [];
  dataset = {};
  setAttribute() {}
  replaceChildren() { this.children = []; }
  append(child) { child.parentNode = this; this.children.push(child); }
  remove() { this.parentNode.children = this.parentNode.children.filter(el => el !== this); }
  insertBefore(child, before) {
    assert.equal(before, undefined);
    this.append(child);
  }
}

test("the accessible heading follows the selected room in each account snapshot", async () => {
  const elements = new Map();
  function getElementById(id) {
    if (!elements.has(id)) elements.set(id, new Element());
    return elements.get(id);
  }
  globalThis.document = {getElementById, createElement: () => new Element()};
  globalThis.window = new EventTarget();
  Object.defineProperty(globalThis, "localStorage", {value: {getItem() {}, removeItem() {}}});
  getElementById("access").open = true;
  await import("../web/access.js");

  const heading = getElementById("room-heading");
  const log = getElementById("messages");
  function snapshot(user, room, rooms, expected) {
    diddyAccount(JSON.stringify({user, room, rooms}));
    assert.equal(heading.textContent, expected);
    assert.equal(heading.hidden, !expected);
  }
  const a = ["a", "Alpha", 0], b = ["b", "Beta", 2];
  snapshot("one", "a", [a], "Alpha");
  diddyTranscript("a", '[["1","From Alpha"]]');
  snapshot("one", "b", [a], "");
  diddyTranscript("b", '[["2","From Beta"]]');
  diddyTranscript("a", '[["3","Late Alpha"]]');
  assert.deepEqual(log.children.map(el => el.textContent), ["From Beta"]);
  assert.equal(heading.textContent, "");
  snapshot("one", "b", [a, b], "Beta");
  snapshot("one", "b", [a], "");
  assert.equal(log.children[0].textContent, "From Beta");
  snapshot("one", "b", [b], "Beta");
  snapshot("two", "b", [], "");
  assert.equal(log.children.length, 0);
  snapshot("two", "b", [b], "Beta");
  snapshot("two", null, [b], "");
  snapshot("two", "a", [a], "Alpha");
  diddyAccount("null");
  assert.equal(heading.textContent, "");
  assert.equal(heading.hidden, true);
});
