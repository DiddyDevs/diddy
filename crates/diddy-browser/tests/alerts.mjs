import test, {beforeEach} from "node:test";
import assert from "node:assert/strict";

// The tags up, and the one subscription of the browser.
const shown = new Map();
let subscription, ready;
const registration = {
  async showNotification(title, options) {
    shown.set(options.tag, {title, ...options, close:() => shown.delete(options.tag)});
  },
  async getNotifications({tag} = {}) {
    return [...shown.values()].filter(other => !tag || other.tag === tag);
  },
  pushManager:{
    async subscribe() {
      return subscription ??= {endpoint:"https://push.example.org/1", async unsubscribe() { subscription = undefined; }};
    },
    async getSubscription() { return subscription; },
  },
};
const stored = new Map();
const globals = {
  localStorage:{
    getItem:key => stored.get(key) ?? null,
    setItem:(key, value) => stored.set(key, value),
    removeItem:key => stored.delete(key),
  },
  navigator:{serviceWorker:{
    async register() {},
    get ready() { return ready; },
    async getRegistration() { return registration; },
  }},
  Notification:{permission:"granted", requestPermission:async () => "granted"},
  PushManager:class {},
  location:{origin:"https://diddy.example.org"},
  fetch:async () => ({ok:true, json:async () => ({publicKey:"key"})}),
};
for (const [name, value] of Object.entries(globals)) {
  Object.defineProperty(globalThis, name, {value, writable:true, configurable:true});
}
await import("../web/alerts.js");
const {forgetPush} = await import("../web/push.js");

beforeEach(() => {
  shown.clear();
  stored.clear();
  subscription = undefined;
  ready = Promise.resolve(registration);
});
const keys = () => JSON.parse(stored.get("diddy-web-push") ?? "{}");
// What the pushers of the homeservers were set to.
const pushers = [];
const register = async (key, gateway, to) => { pushers.push([key, gateway, to]); };

test("a withdrawal waits for its notification, also before the worker is ready", async () => {
  let start;
  ready = new Promise(resolve => { start = resolve; });
  const up = diddyAlert("main/!room", "Alice", "Hi");
  const down = diddyUnalert("main/!room");
  start(registration);
  await Promise.all([up, down]);
  assert.equal(shown.size, 0);
});

test("a notification of the tab takes the place of the general one", async () => {
  await registration.showNotification("Diddy", {tag:"diddy-activity"});
  await diddyAlert("main/!room", "Alice", "Hi");
  assert.deepEqual([...shown.keys()], ["main/!room"]);
  assert.equal(shown.get("main/!room").silent, true);
});

test("the key from before accounts had one each goes to the account on screen", () => {
  stored.set("diddy-web-push", "0b0e6a4e-old-key");
  assert.equal(diddyPushEnabled("main"), true);
  assert.equal(diddyPushEnabled("other"), false);
  assert.deepEqual(keys(), {main:"0b0e6a4e-old-key"});
});

test("two accounts share the subscription until the last one is gone", async () => {
  await diddySetPush("main", true, register);
  await diddySetPush("second", true, register);
  assert.deepEqual(Object.keys(keys()), ["main", "second"]);
  assert.notEqual(keys().main, keys().second);
  await forgetPush("main");
  assert.deepEqual(Object.keys(keys()), ["second"]);
  assert.ok(subscription);
  await forgetPush("unknown");
  assert.ok(subscription);
  await forgetPush("second");
  assert.equal(subscription, undefined);
  assert.equal(stored.size, 0);
});

test("turning it off removes the pusher of that account only", async () => {
  await diddySetPush("main", true, register);
  await diddySetPush("second", true, register);
  const key = keys().second;
  pushers.length = 0;
  await diddySetPush("second", false, register);
  assert.deepEqual(pushers, [[key, "", ""]]);
  assert.deepEqual(Object.keys(keys()), ["main"]);
  assert.ok(subscription);
});

test("a pusher the homeserver refuses leaves no subscription behind, unless another uses it", async () => {
  const refuse = async () => { throw new Error("refused"); };
  await assert.rejects(diddySetPush("main", true, refuse), /refused/);
  assert.equal(subscription, undefined);
  await diddySetPush("main", true, register);
  await assert.rejects(diddySetPush("second", true, refuse), /refused/);
  assert.ok(subscription);
  assert.deepEqual(Object.keys(keys()), ["main"]);
});

test("an iPhone in Safari is told to add Diddy to the Home Screen", () => {
  assert.equal(diddyAlertAccess(), "allowed");
  globalThis.Notification = undefined;
  navigator.standalone = false;
  assert.equal(diddyAlertAccess(), "home-screen");
  navigator.standalone = undefined;
  assert.equal(diddyAlertAccess(), "unsupported");
  globalThis.Notification = globals.Notification;
});
