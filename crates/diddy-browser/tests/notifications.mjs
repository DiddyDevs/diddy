import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";

const worker = readFileSync(new URL("../web/notifications.js", import.meta.url), "utf8");
const callback = {url:"https://example.org/callback.html", visibilityState:"visible"};
const app = {url:"https://example.org/?room=1", visibilityState:"hidden"};

function dispatch(type, windows, {shown = [], tag} = {}) {
  const handlers = {};
  const actions = [];
  const self = {
    addEventListener(name, handler) { handlers[name] = handler; },
    clients:{
      matchAll:async () => windows,
      openWindow:path => actions.push(path),
    },
    registration:{
      getNotifications:async () => shown,
      showNotification:(title, options) => actions.push(options.tag === "diddy-activity"
        ? "notify" : `${options.tag}: ${title}, ${options.body}, silent ${options.silent}`),
    },
  };
  runInNewContext(worker, {self, URL});
  let pending;
  handlers[type]({
    notification:{tag, close() {}},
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

test("a click tells the tab which notification it was", async () => {
  const opened = [];
  const client = {...app, focus() {}, postMessage(message) { opened.push(message.open); }};
  await dispatch("notificationclick", [callback, client], {tag:"main/!room:example.org"});
  await dispatch("notificationclick", [client], {tag:"diddy-activity"});
  assert.deepEqual(opened, ["main/!room:example.org"]);
});

test("a push shows what the tab has just shown again, not a second notification", async () => {
  const notification = (tag, title, age) => ({tag, title, body:"Hi", data:{at:Date.now() - age}});
  const general = {tag:"diddy-activity", title:"Diddy", body:"New activity in Diddy"};
  const old = notification("main/!old", "Carol", 60_000);
  const shown = [general, notification("main/!a", "Alice", 20_000), old, notification("main/!b", "Bob", 1_000)];
  assert.deepEqual(await dispatch("push", [app], {shown}), ["main/!b: Bob, Hi, silent true"]);
  assert.deepEqual(await dispatch("push", [app], {shown:[general, old]}), ["notify"]);
});
