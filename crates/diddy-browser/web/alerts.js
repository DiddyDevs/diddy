// What the client asks of the browser to tell about new messages while its tab is behind others
// (crates/diddy-ui/src/browser_notifications.rs). Notifications go through the service worker:
// Android's Chrome lets a page show none itself. Nothing of them leaves the browser.
import {forgetPush, pushAvailable, pushEnabled, setPush, worker} from "./push.js";

const turns = new Map();

// Calls for one tag run one after the other, or a withdrawal overtakes its notification.
function inTurn(tag, work) {
  const done = (turns.get(tag) ?? Promise.resolve()).then(work)
    .catch(error => console.warn("A notification failed:", error?.name));
  turns.set(tag, done);
  void done.then(() => { if (turns.get(tag) === done) turns.delete(tag); });
  return done;
}

globalThis.diddyAlertAccess = () => {
  if (!navigator.serviceWorker) return "unsupported";
  if (!globalThis.Notification) {
    // An iPhone or iPad has them for a web app on the Home Screen only.
    return navigator.standalone === false ? "home-screen" : "unsupported";
  }
  return {granted:"allowed", denied:"denied"}[Notification.permission] ?? "ask";
};

globalThis.diddyAskAlerts = async () => {
  // Asked at once: browsers only do from a click.
  if (await Notification.requestPermission() !== "granted") return;
  await worker();
  // Without this a browser short of space may delete the encryption keys.
  navigator.storage?.persist?.().catch(() => {});
};

globalThis.diddyAlert = (tag, title, body) => inTurn(tag, async () => {
  if (globalThis.diddyAlertAccess() !== "allowed") return;
  const registration = await worker();
  // Silent, as Diddy plays its own sound. Shown again also where it replaces an earlier one.
  await registration.showNotification(title, {
    body, tag, icon:"/icon-192.png", silent:true, renotify:true, data:{at:Date.now()},
  });
  // What the push worker may have said meanwhile is told better now.
  for (const general of await registration.getNotifications({tag:"diddy-activity"})) general.close();
});

globalThis.diddyUnalert = tag => inTurn(tag, async () => {
  const registration = await navigator.serviceWorker?.getRegistration("/");
  for (const shown of await registration?.getNotifications({tag}) ?? []) shown.close();
});

globalThis.diddyBadge = unread => {
  (unread ? navigator.setAppBadge?.(unread) : navigator.clearAppBadge?.())?.catch(() => {});
};

// `open` gets the tag of a notification the user clicked.
globalThis.diddyAlertClicks = open => {
  navigator.serviceWorker?.addEventListener("message", event => {
    if (typeof event.data?.open === "string") open(event.data.open);
  });
  navigator.serviceWorker?.startMessages();
};

globalThis.diddyPushAvailable = pushAvailable;
globalThis.diddyPushEnabled = pushEnabled;
globalThis.diddySetPush = setPush;
globalThis.diddyForgetPush = account => void forgetPush(account).catch(() => {});
