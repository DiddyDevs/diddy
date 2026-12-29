import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { preparePlugins } from "../web/plugins.js";

test("the image contains compatible WASI bindings", async t => {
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

test("sending a voice message drains the last partial worklet buffer", {timeout:2000}, async t => {
  await import("../web/calls.js");
  const ready = Promise.withResolvers();
  let processor;
  const track = {stop() {}};
  const stream = {getTracks:() => [track], getAudioTracks:() => [track]};
  const globals = {
    AudioWorkletProcessor:class { port = channel.port1; },
    registerProcessor:(_, Recorder) => { processor = new Recorder(); },
    AudioContext:class {
      audioWorklet = {addModule:url => import(url)};
      createMediaStreamSource() { return {connect:node => node}; }
      resume() { ready.resolve(); }
      close() {}
    },
    AudioWorkletNode:class { port = channel.port2; connect() {} },
  };
  const channel = new MessageChannel();
  Object.assign(globalThis, globals);
  navigator.mediaDevices = {getUserMedia:async () => stream};
  t.after(() => {
    channel.port1.close();
    channel.port2.close();
    delete navigator.mediaDevices;
    for (const key of Object.keys(globals)) delete globalThis[key];
  });
  const samples = [];
  const id = diddyRecord(null,48000,data => {samples.push(...data); return true;});
  await ready.promise;
  const input = Float32Array.from({length:1408}, (_,i) => i / 2048);
  processor.process([[input]]);
  await diddyStopRecording(id, true);
  assert.deepEqual(samples, [...input]);
});

test("a failed startup releases the browser tab lock", {timeout:2000}, async t => {
  let held;
  globalThis.window = {addEventListener() {}};
  globalThis.document = {getElementById:() => ({}), createElement:() => ({getContext:() => null})};
  Object.defineProperty(navigator, "locks", {configurable:true, value:{
    request:(_name, _options, enter) => held = enter({}),
  }});
  t.after(() => {
    delete globalThis.window;
    delete globalThis.document;
    delete navigator.locks;
  });
  await import("../web/start.js");
  assert.ok(held);
  await held;
});

test("chat player moves without restarting and is removed on revocation", t => {
  const frames = new Set();
  globalThis.document = {
    createElement(tag) {
      assert.equal(tag, "iframe");
      return {style:{}, remove() {frames.delete(this);}};
    },
    body:{append(frame) {frames.add(frame);}},
  };
  t.after(() => {
    diddyChatPlayer("", 0, 0, 0, 0);
    delete globalThis.document;
  });
  const youtube = "https://www.youtube-nocookie.com/embed/M7lc1UVf-VE?autoplay=1&controls=1&playsinline=1";
  const tiktok = "https://www.tiktok.com/player/v1/6718335390845095173?autoplay=1&controls=1";
  diddyChatPlayer(youtube, 10, 20, 400, 225);
  const [first] = frames;
  assert.equal(first.referrerPolicy, "strict-origin");
  assert.doesNotMatch(first.sandbox, /allow-popups|allow-top-navigation/);
  diddyChatPlayer(youtube, 10, 55, 400, 225);
  assert.deepEqual([...frames], [first]);
  assert.equal(first.style.top, "55px");
  diddyChatPlayer(tiktok, 10, 55, 400, 225);
  assert.equal(frames.has(first), false);
  assert.equal(frames.size, 1);
  diddyChatPlayer("", 0, 0, 0, 0);
  assert.equal(frames.size, 0);
});
