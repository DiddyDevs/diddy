import test from "node:test";
import assert from "node:assert/strict";

// Like insertBefore, moving an attached button detaches it and loses focus.
class Element {
  children = [];
  scrollTop = 0;
  replaceChildren() { this.children = []; }
  setAttribute(name, value) { this[name] = value; }
  get firstChild() { return this.children[0] ?? null; }
  get nextSibling() {
    const siblings = this.parentNode.children;
    return siblings[siblings.indexOf(this) + 1] ?? null;
  }
  remove() {
    if (!this.parentNode) return;
    if (document.activeElement === this) document.activeElement = null;
    const siblings = this.parentNode.children;
    siblings.splice(siblings.indexOf(this), 1);
    this.parentNode = null;
  }
  append(child) { this.insertBefore(child, null); }
  insertBefore(child, before) {
    child.remove();
    this.scrollTop = 0; // Simulate a scroll adjustment when the layout changes.
    this.children.splice(before ? this.children.indexOf(before) : this.children.length, 0, child);
    child.parentNode = this;
  }
}

const elements = new Map();
function byId(id) {
  if (!elements.has(id)) elements.set(id, new Element());
  return elements.get(id);
}
globalThis.window = new EventTarget();
globalThis.document = {getElementById:byId, createElement:() => new Element()};
Object.defineProperty(globalThis, "localStorage", {value:{getItem:() => null}});
await import("../web/access.js");
byId("access").open = true;
const list = byId("rooms");
function refresh(ids, unread = 0) {
  const rooms = ids.map(id => [id, id, id === "B" ? unread : 0]);
  diddyAccount(JSON.stringify({user:"alice", rooms}));
}
const order = () => list.children.map(button => button.value);

test("reordering around the focused room keeps the same button focused and the list scrolled", () => {
  refresh(["A", "B", "C"]);
  const focused = list.children[1];
  document.activeElement = focused;
  list.scrollTop = 40;
  refresh(["B", "C", "A"], 3);
  assert.deepEqual(order(), ["B", "C", "A"]);
  assert.equal(list.children[0], focused);
  assert.equal(document.activeElement, focused);
  assert.equal(focused.textContent, "B (3 unread)");
  assert.equal(list.scrollTop, 40);
  refresh(["C", "A", "B"]);
  assert.equal(focused.textContent, "B");
  assert.equal(document.activeElement, focused);
  assert.deepEqual(order(), ["C", "A", "B"]);
});

test("insertion and removal follow the snapshot without taking focus from another control", () => {
  const close = byId("access-close");
  document.activeElement = close;
  refresh(["A", "B", "C"]);
  refresh(["D", "A", "E", "C"]);
  assert.deepEqual(order(), ["D", "A", "E", "C"]);
  assert.equal(document.activeElement, close);
});
