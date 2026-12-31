// No fetch handler and no message content, room IDs or credentials in storage.
function isAppWindow(client) {
  return new URL(client.url).pathname === "/";
}

self.addEventListener("push", event => {
  event.waitUntil((async () => {
    // A visible Diddy tab syncs and notifies by itself, with the sender and the room.
    const windows = await self.clients.matchAll({type:"window", includeUncontrolled:true});
    if (windows.some(client => client.visibilityState === "visible" && isAppWindow(client))) return;
    await self.registration.showNotification("Diddy", {
      body:"New activity in Diddy", icon:"/icon.svg", tag:"diddy-activity",
    });
  })());
});
self.addEventListener("notificationclick", event => {
  event.notification.close();
  event.waitUntil((async () => {
    const windows = await self.clients.matchAll({type:"window", includeUncontrolled:true});
    const client = windows.find(isAppWindow);
    return client ? client.focus() : self.clients.openWindow("/");
  })());
});
