import test from "node:test";
import assert from "node:assert/strict";

// Like insertBefore, moving an attached button detaches it and loses focus.
class Element {
  dataset = {};
  children = [];
  scrollTop = 0;
  focus() { document.activeElement = this; }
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
globalThis.document = Object.assign(new EventTarget(), {getElementById:byId, createElement:() => new Element()});
Object.defineProperty(globalThis, "localStorage", {value:{getItem:() => null, removeItem() {}}});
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

const field = byId("message");
const feedback = byId("feedback");
function select(room, user = "@a:test") {
  diddyAccount(JSON.stringify(room ? {room, user, rooms:[]} : null));
}
function send(text) {
  const pending = Promise.withResolvers();
  byId("send-button").focus();
  diddyAccess(() => pending.promise, "");
  field.value = text;
  const done = byId("compose").onsubmit({preventDefault() {}});
  assert.equal(field.disabled, true);
  return {...pending, done};
}

test.beforeEach(() => {
  select(null);
  field.disabled = false;
});

test("a delayed success leaves another room's send and focus alone", async () => {
  select("one");
  const first = send("first");
  select("two");
  assert.equal(field.disabled, false);
  const second = send("second");
  byId("rooms").focus();
  first.resolve();
  await first.done;
  assert.equal(field.disabled, true);
  assert.equal(field.value, "second");
  assert.equal(document.activeElement, byId("rooms"));
  second.resolve();
  await second.done;
  assert.equal(field.disabled, false);
  assert.equal(field.value, "");
  assert.equal(document.activeElement, byId("rooms"));
});

test("a failed send preserves the draft for retry only in its own room", async () => {
  select("one");
  const first = send("retry");
  first.reject("offline");
  await first.done;
  assert.equal(field.disabled, false);
  assert.equal(field.value, "retry");
  assert.equal(feedback.textContent, "offline");
  assert.equal(document.activeElement, field);
  const retry = send("retry");
  select("two");
  byId("rooms").focus();
  feedback.textContent = "new status";
  retry.reject("late failure");
  await retry.done;
  assert.equal(feedback.textContent, "new status");
  assert.equal(document.activeElement, byId("rooms"));
});

test("returning to a pending room restores its lock without reclaiming focus", async () => {
  select("one");
  const first = send("first");
  select("two");
  select("one");
  assert.equal(field.disabled, true);
  byId("rooms").focus();
  first.resolve();
  await first.done;
  assert.equal(field.disabled, false);
  assert.equal(document.activeElement, byId("rooms"));
});

test("logout invalidates pending sends even after signing back into the same room", async () => {
  select("one");
  const first = send("first");
  select(null);
  select("one");
  assert.equal(field.disabled, false);
  const second = send("second");
  first.resolve();
  await first.done;
  assert.equal(field.disabled, true);
  assert.equal(field.value, "second");
  second.resolve();
  await second.done;
  assert.equal(field.disabled, false);
});

test("same-room refresh keeps the send pending and success restores focus", async () => {
  select("one");
  const pending = send("hello");
  select("one");
  assert.equal(field.disabled, true);
  pending.resolve();
  await pending.done;
  assert.equal(field.disabled, false);
  assert.equal(field.value, "");
  assert.equal(document.activeElement, field);
});

test("the accessible heading follows the selected room in each account snapshot", () => {
  const heading = byId("room-heading");
  const log = byId("messages");
  log.getBoundingClientRect = () => ({top: 0});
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
