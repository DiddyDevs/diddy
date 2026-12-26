import {test} from "node:test";
import assert from "node:assert/strict";
import {notify,subscriptionFor} from "./gateway.js";
const device = endpoint => ({
  app_id:"zip.diddy.web", pushkey:"test", data:{
    subscription:{endpoint, keys:{auth:"a".repeat(22),p256dh:"b".repeat(87)}},
  },
});
test("push subscriptions cannot direct a request to an arbitrary host", () => {
  for (const url of ["https://127.0.0.1/","http://web.push.apple.com/x",
    "https://fcm.googleapis.com.attacker.test/fcm/send/x","https://web.push.apple.com@localhost/",
    "https://web.push.apple.com:9443/x","https://fcm.googleapis.com/not-push"]) {
    assert.equal(subscriptionFor(device(url)), undefined);
  }
});
test("only generic activity reaches providers, expired push keys are rejected", async () => {
  const d = device("https://fcm.googleapis.com/fcm/send/test");
  const result = await notify({event_id:"$e",devices:[d]}, async (subscription, payload) => {
    assert.deepEqual(subscription,d.data.subscription);
    assert.equal(payload,"activity");
    throw {statusCode:410};
  });
  assert.deepEqual(result,{rejected:["test"]});
  await assert.rejects(notify({event_id:"$e",devices:[d]}, async () => {throw {statusCode:503};}));
});
test("a changed unread count is no activity", async () => {
  const send = async () => assert.fail("sent");
  const d = device("https://fcm.googleapis.com/fcm/send/test");
  assert.deepEqual(await notify({counts:{unread:0},devices:[d]}, send), {rejected:[]});
});
