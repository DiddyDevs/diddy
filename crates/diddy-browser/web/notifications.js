// No fetch handler and no message content, room IDs or credentials in storage.
self.addEventListener("push", event => {
  event.waitUntil((async () => {
    // An open tab syncs and notifies by itself, with the sender and the room.
    const windows = await self.clients.matchAll({type:"window", includeUncontrolled:true});
    if (windows.some(client => client.visibilityState === "visible")) return;
    await self.registration.showNotification("Diddy", {
      body:"New activity in Diddy", icon:"/icon.svg", tag:"diddy-activity",
    });
  })());
});
self.addEventListener("notificationclick", event => {
  event.notification.close();
  event.waitUntil((async () => {
    const windows = await self.clients.matchAll({type:"window", includeUncontrolled:true});
    const client = windows.find(client => new URL(client.url).pathname === "/");
    return client ? client.focus() : self.clients.openWindow("/");
  })());
});
