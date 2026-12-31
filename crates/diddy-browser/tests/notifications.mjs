import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";

const worker = readFileSync(new URL("../web/notifications.js", import.meta.url), "utf8");
const callback = {url:"https://example.org/callback.html", visibilityState:"visible"};
const app = {url:"https://example.org/?room=1", visibilityState:"hidden"};

function dispatch(type, windows) {
  const handlers = {};
  const actions = [];
  const self = {
    addEventListener(name, handler) { handlers[name] = handler; },
    clients:{
      matchAll:async () => windows,
      openWindow:path => actions.push(path),
    },
    registration:{showNotification:() => actions.push("notify")},
  };
  runInNewContext(worker, {self, URL});
  let pending;
  handlers[type]({
    notification:{close() {}},
    waitUntil(promise) { pending = promise; },
  });
  return pending.then(() => actions);
}

test("only a visible Diddy tab suppresses push notifications", async () => {
  for (const windows of [[], [app], [callback], [callback, app]]) {
    assert.deepEqual(await dispatch("push", windows), ["notify"]);
  }
  const visible = {...app, visibilityState:"visible"};
  assert.deepEqual(await dispatch("push", [callback, visible]), []);
});

test("notification clicks focus Diddy or open it when only the callback is available", async () => {
  let focused = false;
  const client = {...app, focus() { focused = true; }};
  assert.deepEqual(await dispatch("notificationclick", [callback, client]), []);
  assert.ok(focused);
  assert.deepEqual(await dispatch("notificationclick", [callback]), ["/"]);
});
