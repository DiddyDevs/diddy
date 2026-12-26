import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { EventEmitter } from "node:events";
import { BrowserCall } from "../web/calls.js";
import { preparePlugins } from "../web/plugins.js";
import "../web/livekit.js";

const sdk = globalThis.LivekitClient;
const config = {muted:true, deafened:false, volume:1};

test("the image contains compatible LiveKit and WASI bindings", async t => {
  assert.equal(typeof sdk.Room, "function");
  assert.equal(typeof sdk.createKeyMaterialFromBuffer, "function");
  new BrowserCall(sdk, config);
  t.mock.method(globalThis, "fetch", async url => new Response(await readFile(url), {
    headers:{"Content-Type":"application/wasm"},
  }));
  await preparePlugins();
  const event = {tag:"call-started",val:{
    roomId:"!r:test", ownUserId:"@a:test", ownDeviceId:"A", devices:[{userId:"@a:test",deviceId:"A"}],
  }};
  for (const id of ["games", "watch-together"]) {
    const handle = diddyLoadPlugin(id);
    const effects = new Map();
    const result = diddyPluginEvent(handle, JSON.stringify(event), (name, data) => {
      effects.set(name, JSON.parse(data));
      return JSON.stringify({Ok:({settings:[],language:"en",encryptedDevices:[],displayName:"A"})[name] ?? null});
    });
    assert.equal(result, undefined);
    assert.ok(effects.get("setPage").includes("diddy.js"));
    assert.ok(effects.get("setCallView").button.label);
    assert.ok(effects.has("setTicks"));
    diddyUnloadPlugin(handle);
    assert.throws(() => diddyLoadPlugin("third-party"));
  }
});

test("the own focus can connect before or after MatrixRTC asks to publish", async () => {
  for (const first of [true,false]) {
    const call = new BrowserCall(sdk,config);
    let count = 0;
    const room = {localParticipant:{
      publishTrack:async () => { count++; },
      getTrackPublication:() => undefined,
    }};
    call.context = {};
    call.destination = {stream:{active:true,getAudioTracks:() => [{}]}};
    if (first) await call.publish("own");
    call.rooms.set("own",room);
    if (call.own === "own") await call.publish("own");
    if (!first) await call.publish("own");
    await call.publish("own");
    assert.equal(count,1);
  }
});

test("a late microphone grant after mute or leave stops every track", async () => {
  for (const leave of [true,false]) {
    const request = Promise.withResolvers();
    let stopped = 0;
    const call = new BrowserCall(sdk, config);
    call.destination = {};
    Object.defineProperty(navigator, "mediaDevices", {
      configurable:true, value:{getUserMedia:() => request.promise},
    });
    try {
      call.configure({...config, muted:false});
      if (leave) await call.stop();
      else call.configure(config);
      request.resolve({getTracks:() => [{stop:() => stopped++}, {stop:() => stopped++}]});
      await request.promise;
      assert.equal(stopped,2);
      assert.equal(call.capture,null);
    } finally {
      delete navigator.mediaDevices;
    }
  }
});

test("an unencrypted publication in an encrypted call never reaches playback", () => {
  const call = new BrowserCall(sdk,config);
  const room = new EventEmitter();
  const refused = [];
  call.registerSink(room,{trackNotEncrypted:(...args) => refused.push(args)},true);
  const pub = {source:"microphone",isEncrypted:false,setSubscribed:on => assert.equal(on,false)};
  room.emit(sdk.RoomEvent.TrackSubscribed,{},pub,{identity:"peer"});
  assert.deepEqual(refused,[["peer","microphone"]]);
  assert.equal(call.elements.size,0);
});

test("only mapped members are audible and deafen silences them again", () => {
  const call = new BrowserCall(sdk,config);
  const element = {tagName:"AUDIO"};
  call.elements.set({}, {id:"peer", source:"microphone", element});
  call.mix();
  assert.ok(element.muted);
  call.members.set("peer","member");
  call.levels.set("member",[0.5,0]);
  call.mix();
  assert.equal(element.muted,false);
  assert.equal(element.volume,0.5);
  call.configure({...config,deafened:true});
  assert.ok(element.muted);
});

test("audio replacements are atomic on quota failure and reset independently", async () => {
  await import("../web/sounds.js");
  const items = new Map();
  const storage = {
    getItem:key => items.get(key) ?? null,
    setItem:(key,value) => items.set(key,value),
    removeItem:key => items.delete(key),
  };
  Object.defineProperty(globalThis,"localStorage",{configurable:true,value:storage});
  try {
    const bytes = Uint8Array.from({length:40000}, (_,i) => i % 256);
    diddyStoreAudio("a","ring.wav",bytes);
    diddyStoreAudio("b","mute.ogg",bytes);
    storage.setItem = () => { throw new Error("quota"); };
    assert.throws(() => diddyStoreAudio("a","other.mp3",new Uint8Array()), /quota/);
    assert.deepEqual(diddyReadAudio("a"), bytes);
    assert.equal(diddyAudioName("a"),"ring.wav");
    diddyRemoveAudio("a");
    assert.equal(diddyReadAudio("a"),null);
    assert.equal(diddyAudioName("b"),"mute.ogg");
  } finally {
    delete globalThis.localStorage;
  }
});

test("sign-in answers reach only the originating attempt", {timeout:3000}, async () => {
  await import("../web/login.js");
  const result = Promise.withResolvers();
  const first = diddyListen("first", () => result.reject(new Error("wrong attempt")));
  const second = diddyListen("second", result.resolve);
  const channel = new BroadcastChannel("diddy-login-second");
  try {
    channel.postMessage("unrelated");
    channel.postMessage("?state=second&code=example");
    assert.equal(await result.promise, "/?state=second&code=example");
    assert.throws(() => diddyNavigate(null,"javascript:void(0)"));
  } finally {
    diddyCloseListener(first);
    diddyCloseListener(second);
    channel.close();
  }
});

test("the Watch together frame executes only packaged application code", async () => {
  const page = await readFile(new URL("../web/watch.html",import.meta.url),"utf8");
  assert.doesNotMatch(page, /<script>|src="diddy.js"/);
  assert.match(page, /type="module" src=".\/player.js"/);
  const player = await readFile(new URL("../web/player.js",import.meta.url),"utf8");
  assert.match(player,/event.source !== frame.contentWindow/);
  assert.match(player,/EMBED_ORIGINS.includes\(event.origin\)/);
});

test("a camera or display grant cannot restart capture after leaving", async () => {
  for (const kind of ["cameraRequest","shareRequest"]) {
    const call = new BrowserCall(sdk,config);
    const grant = Promise.withResolvers();
    const localParticipant = {
      setCameraEnabled:() => grant.promise,
      setScreenShareEnabled:() => grant.promise,
      getTrackPublication:() => undefined,
    };
    call.own = "own";
    call.rooms.set("own", {localParticipant, disconnect:async () => {}});
    let stopped = false;
    const pending = call.setVideo(kind,true);
    await call.stop();
    grant.resolve({track:{stop:() => {stopped = true;}}});
    await pending;
    assert.ok(stopped);
  }
});

test("closing the timeline video leaves the background decoder alive", async () => {
  await import("../web/video.js");
  const videos = [];
  globalThis.document = {createElement:tag => {
    if (tag !== "video") return {};
    const video = {
      play:async () => {video.paused = false;},
      pause:() => {video.paused = true;},
      removeAttribute:key => delete video[key],
      load:() => {},
    };
    videos.push(video);
    return video;
  }};
  try {
    const data = new Uint8Array(4);
    const backdrop = diddyOpenBackdrop(data);
    diddyRunBackdrop(backdrop,true,0);
    diddyOpenVideo(data,0,false);
    diddyVideo("close",0);
    assert.ok(videos[0].src && videos[0].muted && videos[0].loop);
    assert.equal(videos[1].src,undefined);
    diddyCloseBackdrop(backdrop);
    assert.equal(videos[0].src,undefined);
  } finally {
    delete globalThis.document;
  }
});

test("turning off system sound during the picker releases a late audio grant", async () => {
  const call = new BrowserCall(sdk, {...config,system:true});
  const grant = Promise.withResolvers();
  let published = false, stopped = false;
  const track = {stop:() => {stopped = true;}};
  const localParticipant = {
    setScreenShareEnabled:(_, options) => {
      assert.equal(options.systemAudio,"include");
      assert.equal(options.audio,true);
      return grant.promise;
    },
    getTrackPublication:source => published && source === "screen_share_audio" ? {track} : undefined,
    unpublishTrack:async value => {assert.equal(value,track); published = false;},
  };
  call.own = "own";
  call.rooms.set("own", {localParticipant});
  const pending = call.setVideo("shareRequest",15);
  call.configure({...config,system:false});
  published = true;
  grant.resolve({});
  await pending;
  assert.ok(stopped);
  assert.equal(published,false);
});

test("private previews are bounded and omit credentials, redirects and referrers", async t => {
  const {preview} = await import("../web/preview.js");
  const fetch = t.mock.method(globalThis,"fetch", async (_,options) => {
    assert.equal(options.credentials,"omit");
    assert.equal(options.redirect,"error");
    assert.equal(options.referrerPolicy,"no-referrer");
    return new Response("abcdefgh", {headers:{"content-type":"text/html"}});
  });
  const [type,body] = await preview("https://example.org/", "text/html", 3, 3000);
  assert.equal(type,"text/html");
  assert.equal(new TextDecoder().decode(body),"abc");
  await assert.rejects(preview("http://example.org/", "*/*", 3, 3000));
  await assert.rejects(preview("https://me@example.org/", "*/*", 3, 3000));
  assert.equal(fetch.mock.callCount(),1);
});

test("two component instances exchange game invitations and watch state", async t => {
  t.mock.method(globalThis, "fetch", async url => new Response(await readFile(url), {
    headers:{"Content-Type":"application/wasm"},
  }));
  await preparePlugins();
  const devices = [{userId:"@ava:test",deviceId:"A"},{userId:"@mia:test",deviceId:"B"}];
  for (const id of ["games","watch-together"]) {
    const clients = devices.map(() => ({handle:diddyLoadPlugin(id),pages:[]}));
    const pending = [];
    function send(i, event) {
      const client = clients[i];
      const result = diddyPluginEvent(client.handle, JSON.stringify(event), (name, data) => {
        const input = JSON.parse(data);
        if (name === "pagePost") client.pages.push(input);
        if (name === "sendCallMessage" || name === "sendEncryptedCallMessage") {
          const [eventType,content,to] = input;
          if (to.some(d => d.userId === devices[1-i].userId)) pending.push([1-i,{
            tag:"call-message", val:{eventType,content,sender:devices[i].userId},
          }]);
        }
        return JSON.stringify({Ok:({settings:[],language:"en",encryptedDevices:[devices[1-i]],
          displayName:String(input),httpGet:1})[name] ?? null});
      });
      assert.equal(result,undefined);
    }
    function deliver() {
      for (let round = 0; pending.length && round < 40; round++) send(...pending.shift());
      assert.equal(pending.length,0);
    }
    for (const [i, device] of devices.entries()) {
      send(i, {tag:"call-started",val:{
        roomId:"!r:test", ownUserId:device.userId, ownDeviceId:device.deviceId, devices,
      }});
      send(i, {tag:"page",val:{tag:"connected",val:"https://example.org"}});
    }
    deliver();
    if (id === "games") {
      const command = (i,value) => {
        send(i,{tag:"page",val:{tag:"message",val:JSON.stringify(value)}});
        deliver();
      };
      command(0,{do:"open",kind:"poker",options:{}});
      assert.equal(JSON.parse(clients[1].pages.at(-1)).can_join,true);
      command(1,{do:"join"});
      assert.equal(JSON.parse(clients[0].pages.at(-1)).can_start,true);
    } else {
      send(0,{tag:"ui-action",val:{id:"start",value:"https://www.youtube.com/watch?v=abcdefghijk"}});
      deliver();
      for (const {pages} of clients) assert.ok(pages.some(s => s.includes("/embed/abcdefghijk")));
    }
    for (const client of clients) diddyUnloadPlugin(client.handle);
  }
});
