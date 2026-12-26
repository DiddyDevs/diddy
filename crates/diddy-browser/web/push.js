const key = "diddy-web-push";
export const pushEnabled = () => Boolean(localStorage.getItem(key));

export async function forgetPush() {
  localStorage.removeItem(key);
  const registration = await navigator.serviceWorker?.getRegistration("/");
  const subscription = await registration?.pushManager?.getSubscription();
  await subscription?.unsubscribe();
}

export async function changePush(invoke) {
  if (pushEnabled()) {
    await invoke("push", localStorage.getItem(key), "", "");
    return forgetPush();
  }
  if (await Notification.requestPermission() !== "granted") throw new Error("Permission denied");
  const response = await fetch("/push/config", {credentials:"omit", redirect:"error", cache:"no-store"});
  if (!response.ok) throw new Error("Push is not configured");
  const {publicKey} = await response.json();
  await navigator.serviceWorker.register("/notifications.js");
  const registration = await navigator.serviceWorker.ready;
  const subscription = await registration.pushManager.subscribe({
    userVisibleOnly:true, applicationServerKey:publicKey,
  });
  const id = crypto.randomUUID();
  try {
    await invoke("push", id, location.origin + "/_matrix/push/v1/notify", JSON.stringify(subscription));
    localStorage.setItem(key, id);
  } catch (error) {
    await subscription.unsubscribe();
    throw error;
  }
}
