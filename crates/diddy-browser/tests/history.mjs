import test from "node:test";
import assert from "node:assert/strict";

const window = new EventTarget();
const panel = {open:false, close() { this.open = false; }};
// The entries and where the browser is on them.
const entries = [null];
let at = 0;
const history = {
  get state() { return entries[at]; },
  replaceState(state) { entries[at] = state; },
  pushState(state) { entries.splice(++at, Infinity, state); },
  go(delta) { at += delta; },
};
Object.assign(globalThis, {window, history, document:{getElementById:() => panel}});
await import("../web/history.js");

const arrivals = [];
assert.equal(diddyHistoryStart(number => arrivals.push(number)), 0);

function arrive() {
  const event = new Event("popstate");
  event.state = history.state;
  window.dispatchEvent(event);
}
const press = () => { history.go(-1); arrive(); };

test("each step gets a numbered entry, and back says which one the browser is on", () => {
  diddyHistoryPush(1);
  diddyHistoryPush(2);
  press();
  assert.deepEqual(arrivals.splice(0), [1]);
});

test("back closes the screen reader controls first and leaves the app where it is", () => {
  diddyHistoryPush(2);
  panel.open = true;
  press();
  assert.equal(panel.open, false);
  assert.deepEqual(history.state, {diddy:2});
  assert.deepEqual(arrivals.splice(0), []);
});

test("a move of Diddy's own is passed on, also under the controls", () => {
  panel.open = true;
  diddyHistoryGo(-1);
  arrive();
  assert.equal(panel.open, true);
  assert.deepEqual(arrivals.splice(0), [1]);
  panel.open = false;
});

test("a page that is reloaded starts on the entry it was on", () => {
  assert.equal(diddyHistoryStart(number => arrivals.push(number)), 1);
});

test("leaving the page asks only while a call runs", () => {
  const asks = () => {
    const event = new Event("beforeunload", {cancelable:true});
    window.dispatchEvent(event);
    return event.defaultPrevented;
  };
  assert.equal(asks(), false);
  diddyHistoryGuard(true);
  diddyHistoryGuard(true);
  assert.equal(asks(), true);
  diddyHistoryGuard(false);
  assert.equal(asks(), false);
});
