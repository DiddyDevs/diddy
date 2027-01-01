// Notifications while Diddy is closed: one subscription of this browser at its push service, and for
// each account that wants them a pusher on its homeserver that names it. What is pushed says that
// something happened and no more, see crates/diddy-browser-server/src/push.rs.

const key = "diddy-web-push";

// The pusher keys by account. What was written before accounts had one each belongs to the first
// account that is asked for, the one on screen then.
function pushKeys(account) {
  const stored = localStorage.getItem(key);
  if (!stored) return {};
  try {
    return JSON.parse(stored);
  } catch {
    if (!account) return {};
    const keys = {[account]:stored};
    localStorage.setItem(key, JSON.stringify(keys));
    return keys;
  }
}

function keep(keys) {
  if (Object.keys(keys).length) localStorage.setItem(key, JSON.stringify(keys));
  else localStorage.removeItem(key);
}

export const pushEnabled = account => Boolean(account && pushKeys(account)[account]);
export const adoptPush = account => void pushKeys(account);

export async function worker() {
  await navigator.serviceWorker.register("/notifications.js");
  return navigator.serviceWorker.ready;
}

let config;
// The gateway's public key, `null` without one. Asked until the server has answered.
function pushConfig() {
  config ??= fetch("/push/config", {credentials:"omit", redirect:"error", cache:"no-store"})
    .then(response => response.ok ? response.json() : null)
    .catch(() => { config = undefined; return null; });
  return config;
}

export const pushAvailable = async () =>
  Boolean(navigator.serviceWorker && globalThis.PushManager && await pushConfig());

// Forgets the key of an account. Without any left, the browser stops taking pushes.
export async function forgetPush(account) {
  const keys = pushKeys();
  if (!keys[account]) return;
  delete keys[account];
  keep(keys);
  if (Object.keys(keys).length) return;
  const registration = await navigator.serviceWorker?.getRegistration("/");
  const subscription = await registration?.pushManager?.getSubscription();
  await subscription?.unsubscribe();
}

// `register(key, gateway, subscription)` sets the pusher of `account` on its homeserver, and removes
// it for an empty gateway and subscription.
export async function setPush(account, on, register) {
  if (!on) {
    const id = pushKeys(account)[account];
    if (id) await register(id, "", "");
    return forgetPush(account);
  }
  // First, while this is still the click: browsers only ask from one.
  if (await Notification.requestPermission() !== "granted") throw new Error("Permission denied");
  const server = await pushConfig();
  if (!server) throw new Error("Push is not configured");
  const registration = await worker();
  // The one there is already, once another account has subscribed.
  const subscription = await registration.pushManager.subscribe({
    userVisibleOnly:true, applicationServerKey:server.publicKey,
  });
  const id = crypto.randomUUID();
  try {
    await register(id, location.origin + "/_matrix/push/v1/notify", JSON.stringify(subscription));
    keep({...pushKeys(account), [account]:id});
  } catch (error) {
    if (!Object.keys(pushKeys(account)).length) await subscription.unsubscribe();
    throw error;
  }
}
