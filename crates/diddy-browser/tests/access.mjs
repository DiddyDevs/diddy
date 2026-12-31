import test from "node:test";
import assert from "node:assert/strict";

const elements = new Map();
function byId(id) {
  if (!elements.has(id)) elements.set(id, {
    children:[], replaceChildren() {}, setAttribute() {},
    focus() { document.activeElement = this; },
  });
  return elements.get(id);
}
globalThis.window = new EventTarget();
globalThis.document = Object.assign(new EventTarget(), {getElementById:byId});
Object.defineProperty(globalThis, "localStorage", {value:{getItem() {}, removeItem() {}}});
await import("../web/access.js");
byId("access").open = true;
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
