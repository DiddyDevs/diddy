import test from "node:test";
import assert from "node:assert/strict";

// Model a scrollport without native scroll anchoring. Each message takes 20px.
const log = {
  children: [],
  clientHeight: 100,
  get scrollHeight() { return this.children.length * 20; },
  get scrollTop() { return this.position; },
  set scrollTop(value) {
    this.position = Math.max(0, Math.min(value, this.scrollHeight - this.clientHeight));
  },
  replaceChildren() { this.children = []; this.scrollTop = 0; },
  getBoundingClientRect() { return {top: 10}; },
  get firstChild() { return this.children[0] ?? null; },
  insertBefore(line, before) {
    line.remove();
    this.children.splice(before ? this.children.indexOf(before) : this.children.length, 0, line);
  },
};

const elements = {push: {setAttribute() {}},access: {open: true}, messages: log, rooms: {children: []}};
globalThis.window = new EventTarget();
Object.defineProperty(globalThis, "localStorage", {value:{getItem:() => null}});
globalThis.document = {
  getElementById: id => elements[id] ??= {},
  createElement: () => ({
    dataset: {},
    get nextSibling() { return log.children[log.children.indexOf(this) + 1] ?? null; },
    remove() {
      const index = log.children.indexOf(this);
      if (index >= 0) log.children.splice(index, 1);
    },
    getBoundingClientRect() {
      const top = 10 + log.children.indexOf(this) * 20 - log.scrollTop;
      return {top, bottom: top + 20};
    },
  }),
};
await import("../web/access.js");

function openRoom(room) {
  diddyAccount(JSON.stringify({user:"reader", room, rooms:[]}));
}
function render(room, start, count) {
  diddyTranscript(room, JSON.stringify(Array.from({length:count}, (_, i) =>
    [String(start + i), "Message " + (start + i)])));
}

test("initial history and room changes open at the newest message", () => {
  openRoom("one");
  render("one", 0, 20);
  assert.equal(log.scrollTop, 300);
  log.scrollTop = 40;
  openRoom("two");
  render("two", 0, 30);
  assert.equal(log.scrollTop, 500);
});

test("incoming messages follow near the end and respect scrolling up until the reader returns", () => {
  openRoom("incoming");
  render("incoming", 0, 20);
  log.scrollTop = 297;
  render("incoming", 0, 21);
  assert.equal(log.scrollTop, 320);
  log.scrollTop = 105;
  render("incoming", 0, 22);
  assert.equal(log.scrollTop, 105);
  log.scrollTop = 340;
  render("incoming", 0, 23);
  assert.equal(log.scrollTop, 360);
});

test("evicting the oldest message keeps a partially visible message in place", () => {
  openRoom("eviction");
  render("eviction", 0, 50);
  log.scrollTop = 105;
  const reading = log.children[5];
  render("eviction", 1, 50);
  assert.equal(log.children[4], reading);
  assert.equal(log.scrollTop, 85);
});
