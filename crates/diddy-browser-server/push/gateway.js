// Stateless Matrix HTTP push gateway. No Matrix access token, notification
// text, account, room or event identifier is sent to the browser provider.
import webpush from "web-push";
import {createServer} from "node:http";
import {pathToFileURL} from "node:url";

export function subscriptionFor(device) {
  try {
    if (device.app_id !== "zip.diddy.web" || typeof device.pushkey !== "string") return;
    const {endpoint,keys} = device.data.subscription;
    const url = new URL(endpoint);
    if (url.protocol !== "https:" || url.port || url.username || url.password || url.hash) return;
    const host = url.hostname;
    const allowed = host === "fcm.googleapis.com" && url.pathname.startsWith("/fcm/send/") ||
      host === "updates.push.services.mozilla.com" && url.pathname.startsWith("/wpush/") ||
      host === "web.push.apple.com" && url.pathname.startsWith("/") ||
      host.endsWith(".notify.windows.com") && url.pathname.startsWith("/w/");
    if (!allowed || url.href.length > 4096 ||
        !/^[\w-]{87}$/.test(keys.p256dh) || !/^[\w-]{22}$/.test(keys.auth)) return;
    return {endpoint:url.href,keys:{auth:keys.auth,p256dh:keys.p256dh}};
  } catch {
    return undefined;
  }
}

export async function notify({event_id, devices}, send) {
  const rejected = [];
  // Homeservers also push new unread counts, e.g. after reading on another
  // device. Those name no event and are no activity.
  if (!event_id) return {rejected};
  for (const device of devices) {
    const subscription = subscriptionFor(device);
    if (!subscription) {
      if (typeof device?.pushkey === "string") rejected.push(device.pushkey);
      continue;
    }
    try {
      await send(subscription, "activity", {TTL:300,timeout:5000});
    } catch (error) {
      if (![404,410].includes(error.statusCode)) throw error;
      rejected.push(device.pushkey);
    }
  }
  return {rejected};
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const {VAPID_CONTACT, VAPID_PUBLIC_KEY, VAPID_PRIVATE_KEY} = process.env;
  webpush.setVapidDetails(VAPID_CONTACT, VAPID_PUBLIC_KEY, VAPID_PRIVATE_KEY);
  let busy = 0;
  createServer({requestTimeout:10000}, async (req,res) => {
    res.setHeader("Content-Type","application/json");
    res.setHeader("Cache-Control","no-store");
    if (req.method === "GET" && req.url === "/push/config") {
      return res.end(JSON.stringify({publicKey:VAPID_PUBLIC_KEY}));
    }
    if (req.method !== "POST" || req.url !== "/_matrix/push/v1/notify") return res.writeHead(404).end();
    if (busy >= 16) return res.writeHead(429).end();
    busy++;
    try {
      const chunks = [];
      let size = 0;
      for await (const chunk of req) {
        size += chunk.length;
        if (size > 65536) return res.writeHead(413).end();
        chunks.push(chunk);
      }
      const {notification} = JSON.parse(Buffer.concat(chunks).toString());
      const devices = notification?.devices;
      if (!Array.isArray(devices) || devices.length > 32) return res.writeHead(400).end();
      const result = await notify(notification, (...args) => webpush.sendNotification(...args));
      res.end(JSON.stringify(result));
    } catch (error) {
      res.writeHead(error instanceof SyntaxError ? 400 : 502).end();
    } finally {
      busy--;
    }
  }).listen(8081);
}
