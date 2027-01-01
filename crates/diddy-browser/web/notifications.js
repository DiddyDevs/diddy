// No fetch handler and no message content, room IDs or credentials in storage.
function isAppWindow(client) {
  return new URL(client.url).pathname === "/";
}

// The push says only that something happened, see crates/diddy-browser-server/src/push.rs.
const GENERAL = "diddy-activity";
// How old a notification of the page may be and still be the one a push is about.
const FRESH = 30_000;

self.addEventListener("push", event => {
  event.waitUntil((async () => {
    // A visible Diddy tab syncs and notifies by itself, with the sender and the room.
    const windows = await self.clients.matchAll({type:"window", includeUncontrolled:true});
    if (windows.some(client => client.visibilityState === "visible" && isAppWindow(client))) return;
    // Browsers demand a notification for each push, and a tab behind others may have shown the
    // real one already: that one is shown again, not a second about the same message.
    const shown = await self.registration.getNotifications();
    const [fresh] = shown
      .filter(other => other.tag !== GENERAL && Date.now() - other.data?.at < FRESH)
      .sort((a, b) => b.data.at - a.data.at);
    await self.registration.showNotification(fresh?.title ?? "Diddy", fresh ? {
      body:fresh.body, tag:fresh.tag, data:fresh.data, icon:"/icon-192.png", silent:true,
    } : {
      body:"New activity in Diddy", tag:GENERAL, icon:"/icon-192.png",
    });
  })());
});
self.addEventListener("notificationclick", event => {
  const tag = event.notification.tag;
  event.notification.close();
  event.waitUntil((async () => {
    const windows = await self.clients.matchAll({type:"window", includeUncontrolled:true});
    const apps = windows.filter(isAppWindow);
    if (!apps.length) return self.clients.openWindow("/");
    // Only the tab that runs Diddy listens.
    if (tag && tag !== GENERAL) apps.forEach(client => client.postMessage({open:tag}));
    return apps[0].focus();
  })());
});
