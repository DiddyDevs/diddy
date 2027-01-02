// The browser's half of a call, with a livekit-client that connects to nothing. What depends on
// how the real one treats keys is tested against that.
import test from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { BrowserCall, Player } from "../web/calls.js";
import { Keys, decoded, insist, kindOf, roundTrip, short, subject } from "../web/links.js";
import "../web/livekit.js";

const real = globalThis.LivekitClient;
const config = {muted:true, deafened:false, volume:1, voice:{}, system:false};
const jwt = `e30.${Buffer.from('{"sub":"me"}').toString("base64url")}.sig`;
const turn = () => new Promise(resolve => setTimeout(resolve, 5));

async function until(what) {
  for (let i = 0; i < 400; i++) {
    if (what()) return;
    await turn();
  }
  assert.fail(`never: ${what}`);
}

class MediaTrack extends EventTarget {
  enabled = true;
  readyState = "live";
  contentHint = "";
  constructor(kind) { super(); this.kind = kind; made.push(this); }
  stop() { this.readyState = "ended"; }
  clone() { return new MediaTrack(this.kind); }
  getConstraints() { return {}; }
  getSettings() { return {}; }
}
let made = [];

class Stream {
  constructor(tracks) { this.tracks = tracks; }
  getTracks() { return this.tracks; }
  getAudioTracks() { return this.tracks.filter(track => track.kind === "audio"); }
  getVideoTracks() { return this.tracks.filter(track => track.kind === "video"); }
}

class Node {
  gain = {};
  connect(to) { return to; }
  disconnect() {}
}

class Context extends Node {
  state = "running";
  createMediaStreamDestination() { return {stream:new Stream([new MediaTrack("audio")])}; }
  createMediaStreamSource() { return new Node(); }
  createGain() { return new Node(); }
  createBuffer() { return {copyToChannel() {}}; }
  createBufferSource() {
    const source = new Node();
    source.start = () => {};
    source.stop = () => source.onended?.();
    return source;
  }
  async resume() {}
  async close() { this.state = "closed"; }
}

// livekit-client's worker, which says yes to everything.
class FakeWorker extends EventEmitter {
  static all = [];
  posted = [];
  constructor() { super(); FakeWorker.all.push(this); }
  addEventListener(name, listener) { this.on(name, listener); }
  postMessage(message) {
    this.posted.push(message);
    if (message.kind === "init") {
      queueMicrotask(() => {
        const event = {data:{kind:"initAck", data:{enabled:false}}};
        this.onmessage?.(event);
        this.emit("message", event);
      });
    }
  }
  terminate() { this.terminated = true; }
}

class LocalTrack {
  isMuted = false;
  constructor(track) { this.mediaStreamTrack = track; this.kind = track.kind; }
  async mute() { this.isMuted = true; }
  async unmute() { this.isMuted = false; }
}

class Publication {
  isDesired = false;
  isMuted = false;
  asked = [];
  constructor(sid, source, isEncrypted) {
    Object.assign(this, {trackSid:sid, source, isEncrypted, kind:source.includes("audio") || source === "microphone" ? "audio" : "video"});
  }
  setSubscribed(on) { this.isDesired = on; this.asked.push(on ? "on" : "off"); }
  setEnabled(on) { this.asked.push(on ? "enabled" : "paused"); }
  setVideoDimensions({width, height}) { this.asked.push(`${width}x${height}`); }
}

class Room extends EventEmitter {
  static all = [];
  static refuse = undefined;
  static cannotPublish = false;
  remoteParticipants = new Map();
  published = [];
  constructor(options) {
    super();
    this.options = options;
    this.localParticipant = {
      identity:"", isLocal:true,
      publishTrack:async (track, options) => {
        if (Room.cannotPublish) throw new Error("no");
        const publication = {track, options, get isMuted() { return track.isMuted; },
          mute:() => track.mute(), unmute:() => track.unmute()};
        this.published.push(publication);
        return publication;
      },
      unpublishTrack:async track => {
        this.published = this.published.filter(it => it.track !== track);
      },
    };
    options.e2ee?.worker.postMessage({kind:"init"});
    Room.all.push(this);
  }
  async setE2EEEnabled(on) { this.encrypts = on; }
  async connect(url, jwt, options) {
    assert.equal(options.autoSubscribe, false);
    if (Room.refuse) throw Room.refuse;
    this.localParticipant.identity = "me";
    this.emit("connected");
    if (this.encrypts) this.emit("participantEncryptionStatusChanged", true, this.localParticipant);
  }
  async disconnect() { this.disconnected = true; }
  join(identity, ...publications) {
    const participant = {identity, isLocal:false,
      trackPublications:new Map(publications.map(it => [it.trackSid, it]))};
    this.remoteParticipants.set(identity, participant);
    this.emit("participantConnected", participant);
    return participant;
  }
  subscribed(publication, participant) {
    publication.track = {kind:publication.kind, attach() {}, detach() {}, async getRTCStatsReport() { return publication.stats; }};
    this.emit("trackSubscribed", publication.track, publication, participant);
    return publication.track;
  }
}

const fake = {...real, Room, LocalAudioTrack:LocalTrack, LocalVideoTrack:LocalTrack,
  isE2EESupported:() => true};

// What a browser has and Node does not.
function browser(t, media = {}) {
  made = [];
  Room.all = [];
  Room.refuse = undefined;
  Room.cannotPublish = false;
  FakeWorker.all = [];
  const values = {
    AudioContext:Context, MediaStream:Stream, Worker:FakeWorker,
    document:{createElement:tag => ({
      tagName:tag.toUpperCase(), volume:1, play:async () => {}, async setSinkId(id) { this.sink = id; },
    })},
  };
  for (const [name, value] of Object.entries(values)) {
    Object.defineProperty(globalThis, name, {configurable:true, writable:true, value});
  }
  const devices = new EventTarget();
  Object.assign(devices, {
    getUserMedia:async wanted => new Stream([new MediaTrack(wanted.audio ? "audio" : "video")]),
    getDisplayMedia:async () => new Stream([new MediaTrack("video"), new MediaTrack("audio")]),
  }, media);
  Object.defineProperty(navigator, "mediaDevices", {configurable:true, value:devices});
  t.after(() => {
    delete navigator.mediaDevices;
    for (const name of Object.keys(values)) delete globalThis[name];
  });
}

function start(options = config, sdk = fake) {
  const reports = [];
  const call = new BrowserCall(sdk, options, report => reports.push(report));
  return {call, reports, of:type => reports.filter(report => report.type === type)};
}

const live = () => made.filter(track => track.readyState === "live").length;

test("who is there is reported once connected, and nothing is subscribed by itself", async t => {
  browser(t);
  const {call, reports, of} = start();
  call.connect(1, "wss://sfu", jwt, false);
  await until(() => of("connected").length);
  const [room] = Room.all;
  const camera = new Publication("TR_1", "camera", false);
  const mia = room.join("mia", camera, new Publication("TR_2", "unknown", false));
  await until(() => of("room").length === 2);
  assert.deepEqual(reports.filter(it => it.type !== "own").map(it => it.type), ["connected", "room", "room"]);
  assert.deepEqual(of("connected")[0], {type:"connected", link:1, identity:"me", canPublish:true});
  assert.deepEqual(of("room")[1].people, [["mia", [["camera", "TR_1", false, false]]]]);
  assert.deepEqual(camera.asked, []);

  call.links.get(1).receive("TR_1", {enabled:false, size:null});
  assert.deepEqual(camera.asked, ["on", "paused"]);
  room.subscribed(camera, mia);
  call.links.get(1).receive("TR_1", {enabled:true, size:[480, 270]});
  assert.deepEqual(camera.asked.slice(-2), ["enabled", "480x270"]);
  assert.equal(call.player.streams.size, 1);
  call.links.get(1).receive("TR_1", null);
  assert.equal(camera.isDesired, false);
  assert.equal(call.player.streams.size, 0);
  await call.stop();
});

test("a stream that is wanted is asked for again after a lost connection", async t => {
  browser(t);
  const {call} = start();
  call.connect(1, "wss://sfu", jwt, false);
  await until(() => call.links.get(1).up);
  call.links.get(1).receive("TR_1", {enabled:true, size:null});
  const again = new Publication("TR_1", "microphone", false);
  Room.all[0].join("mia", again);
  await until(() => again.isDesired);
  await call.stop();
});

test("what is not encrypted is never played in an encrypted call", async t => {
  browser(t);
  const {call, of} = start();
  call.connect(1, "wss://sfu", jwt, true);
  await until(() => of("connected").length);
  const [room] = Room.all;
  assert.equal(room.encrypts, true);
  const clear = new Publication("TR_1", "microphone", false);
  const mia = room.join("mia", clear);
  call.links.get(1).receive("TR_1", {enabled:true, size:null});
  assert.equal(clear.isDesired, false);
  room.subscribed(clear, mia);
  assert.equal(call.player.streams.size, 0);
  await until(() => of("room").at(-1).people.length);
  assert.deepEqual(of("room").at(-1).people, [["mia", [["microphone", "TR_1", false, false]]]]);

  // It says that it is encrypted, and then no longer.
  const turned = new Publication("TR_2", "microphone", true);
  const tom = room.join("tom", turned);
  call.links.get(1).receive("TR_2", {enabled:true, size:null});
  room.subscribed(turned, tom);
  assert.equal(call.player.streams.size, 1);
  turned.isEncrypted = false;
  room.emit("trackMuted");
  await until(() => call.player.streams.size === 0);
  await call.stop();
});

test("a browser that cannot encrypt does not connect to an encrypted call", async t => {
  browser(t);
  for (const broken of ["no support", "no worker", "dead worker"]) {
    Room.all = [];
    if (broken === "no worker") delete globalThis.Worker;
    if (broken === "dead worker") {
      globalThis.Worker = class extends FakeWorker {
        postMessage() { queueMicrotask(() => this.emit("error", {})); }
      };
    }
    const {call, of} = start(config, broken === "no support" ? {...fake, isE2EESupported:() => false} : fake);
    call.connect(1, "wss://sfu", jwt, true);
    await until(() => of("closed").length);
    assert.equal(of("cannotEncrypt").length, 1, broken);
    assert.equal(of("closed")[0].refused, true);
    assert.equal(of("connected").length, 0);
    assert.ok(Room.all.every(room => !room.localParticipant.identity));
    await call.stop();
  }
  assert.ok(FakeWorker.all.every(worker => worker.terminated));
});

test("whoever is turned away does not try again", async t => {
  browser(t);
  Room.refuse = Object.assign(new Error("no\n<html>"), {reason:real.ConnectionErrorReason.NotAllowed});
  const {call, of} = start();
  call.connect(1, "wss://sfu", jwt, false);
  await until(() => of("closed").length);
  assert.deepEqual(of("closed"), [{type:"closed", link:1, refused:true, why:"no"}]);
  await call.stop();
});

test("a connection that is not wanted any more says nothing", async t => {
  browser(t);
  const {call, reports, of} = start();
  call.connect(1, "wss://sfu", jwt, true);
  call.disconnect(1);
  await turn();
  assert.equal(of("connected").length, 0);
  call.connect(2, "wss://sfu", jwt, false);
  await until(() => of("connected").length);
  call.disconnect(2);
  const before = reports.length;
  Room.all.at(-1).join("mia");
  Room.all.at(-1).emit("disconnected", 1);
  await turn();
  assert.equal(reports.length, before);
  await call.stop();
});

test("our streams follow to the next connection, as copies", async t => {
  browser(t);
  const {call} = start({...config, muted:false});
  call.connect(1, "wss://one", jwt, true);
  // Asked before it is up, which it is a moment later.
  await call.publishOn(1);
  await until(() => Room.all[0].published.length === 1);
  await call.camera(true);
  assert.deepEqual(Room.all[0].published.map(it => it.options.source), ["microphone", "camera"]);
  assert.equal(Room.all[0].published[1].options.videoCodec, "vp8");
  call.connect(2, "wss://two", jwt, true);
  await until(() => call.links.get(2).up);
  call.disconnect(1);
  await call.publishOn(2);
  assert.equal(Room.all[1].published.length, 2);
  assert.equal(call.own.camera.track.readyState, "live");
  assert.ok(FakeWorker.all[0].terminated && !FakeWorker.all[1].terminated);
  await call.stop();
  assert.equal(live(), 0);
  assert.ok(FakeWorker.all[1].terminated && Room.all[1].disconnected);
});

test("a camera that is turned off while it is published goes away again", async t => {
  browser(t);
  const {call, of} = start();
  call.connect(1, "wss://sfu", jwt, false);
  await until(() => call.links.get(1).up);
  await call.publishOn(1);
  const on = call.camera(true);
  await turn();
  const off = call.camera(false);
  await Promise.all([on, off]);
  assert.deepEqual(Room.all[0].published.map(it => it.options.source), ["microphone"]);
  Room.cannotPublish = true;
  await assert.rejects(call.camera(true), error => error.startsWith("Publish: "));
  assert.equal(call.own.camera, undefined);
  assert.equal(of("own").at(-1).camera, false);
  await call.stop();
  assert.equal(live(), 0);
});

test("a muted microphone is published muted and not captured, and a clip opens it", async t => {
  browser(t);
  const {call} = start();
  call.connect(1, "wss://sfu", jwt, false);
  await until(() => call.links.get(1).up);
  await call.publishOn(1);
  const [microphone] = Room.all[0].published;
  assert.ok(microphone.isMuted);
  assert.equal(call.microphone.stream ?? null, null);
  const ended = call.play(new Float32Array(480), 0.5);
  await turn();
  assert.equal(microphone.isMuted, false);
  call.stopClip();
  await ended;
  await turn();
  assert.ok(microphone.isMuted);
  // Leaving ends a clip as well.
  const last = call.play(new Float32Array(480), 0.5);
  await call.stop();
  await last;
});

test("a late permission after mute or leave opens nothing", async t => {
  for (const leave of [true, false]) {
    const request = Promise.withResolvers();
    browser(t, {getUserMedia:() => request.promise});
    const {call} = start({...config, muted:false});
    if (leave) await call.stop();
    else call.configure(config);
    const stream = new Stream([new MediaTrack("audio"), new MediaTrack("audio")]);
    request.resolve(stream);
    await turn();
    assert.ok(stream.tracks.every(track => track.readyState === "ended"));
    await call.stop();
  }
});

test("a camera or screen that is granted after leaving is let go of", async t => {
  for (const kind of ["camera", "share"]) {
    const request = Promise.withResolvers();
    browser(t, {getUserMedia:() => request.promise, getDisplayMedia:() => request.promise});
    const {call} = start();
    const pending = call[kind](kind === "camera" || {width:1, height:1, fps:15, bitrate:1});
    await call.stop();
    request.resolve(new Stream([new MediaTrack("video"), new MediaTrack("audio")]));
    await pending;
    assert.equal(live(), 0);
  }
});

test("a microphone that is gone falls back to another one, and says why when there is none", async t => {
  const asked = [];
  let there = true;
  browser(t, {getUserMedia:async ({audio}) => {
    asked.push(audio);
    if (audio.deviceId) throw Object.assign(new Error(), {name:"OverconstrainedError"});
    if (!there) throw Object.assign(new Error(), {name:"NotFoundError"});
    return new Stream([new MediaTrack("audio")]);
  }});
  const {call, of} = start({...config, muted:false, input:"usb"});
  await until(() => call.microphone.stream);
  assert.equal(asked.length, 2);
  // Chosen by hand it is an error, and what was open before is open again.
  await assert.rejects(call.input("other"), /undefined|OverconstrainedError/);
  await until(() => call.microphone.stream);
  there = false;
  call.microphone.stream.tracks[0].onended();
  assert.equal(of("own").at(-1).microphone, "NotReadableError");
  call.microphone.reopen();
  await until(() => of("own").at(-1).microphone === "NotFoundError");
  there = true;
  navigator.mediaDevices.dispatchEvent(new Event("devicechange"));
  await until(() => of("own").at(-1).microphone === null);
  await call.stop();
});

test("sound lost while publishing the screen leaves a video-only share", async t => {
  browser(t);
  const {call, of} = start({...config, system:true});
  call.connect(1, "wss://sfu", jwt, false);
  await until(() => call.links.get(1).up);
  await call.publishOn(1);
  const participant = Room.all[0].localParticipant;
  const publish = participant.publishTrack;
  for (const notify of [true, false]) {
    const video = Promise.withResolvers();
    const attempted = [];
    participant.publishTrack = async (track, options) => {
      attempted.push(options.source);
      if (options.source === "screen_share") await video.promise;
      return publish(track, options);
    };
    const sound = new MediaTrack("audio");
    const picture = new MediaTrack("video");
    navigator.mediaDevices.getDisplayMedia = async () => new Stream([picture, sound]);
    const pending = call.share({width:1, height:1, fps:15, bitrate:1});
    await until(() => attempted.length);
    sound.stop();
    if (notify) sound.dispatchEvent(new Event("ended"));
    video.resolve();
    await pending;
    assert.deepEqual(attempted, ["screen_share"]);
    assert.equal(picture.readyState, "live");
    // With system sound requested this report triggers the missing-audio notice.
    const own = of("own").at(-1);
    assert.deepEqual([own.screen, own.sound], [true, false]);
    await call.share(null);
  }
  await call.stop();
});

test("the sound of a share is only sent while that is switched on", async t => {
  browser(t);
  const options = {width:2560, height:1440, fps:15, bitrate:7000000};
  const {call, of} = start({...config, system:true});
  call.connect(1, "wss://sfu", jwt, false);
  await until(() => call.links.get(1).up);
  await call.publishOn(1);
  const sources = () => Room.all[0].published.map(it => it.options.source);
  await call.share(options);
  assert.deepEqual(sources(), ["microphone", "screen_share", "screen_share_audio"]);
  assert.deepEqual([of("own").at(-1).screen, of("own").at(-1).sound], [true, true]);
  call.configure(config);
  await until(() => sources().length === 2);
  // The browser's own button ends it.
  call.own.screen_share.track.dispatchEvent(new Event("ended"));
  await until(() => sources().length === 1);
  await call.share(options);
  assert.deepEqual(sources(), ["microphone", "screen_share"]);
  await call.stop();
  assert.equal(live(), 0);
});

function addVoice(player, name) {
  const track = {kind:"audio", attach() {}, detach() {}};
  player.levels[name] = [1, 0];
  player.attach(track, name, "microphone");
  return player.streams.get(track).element;
}

test("a failed speaker change restores voices and keeps the previous choice for arrivals", async t => {
  browser(t);
  const player = new Player();
  const voices = ["one", "two", "three"].map(name => addVoice(player, name));
  await player.choose("old");
  voices[1].setSinkId = async () => {
    assert.equal(voices[0].sink, "new");
    assert.equal(player.sink, "old");
    voices.push(addVoice(player, "during"));
    throw new Error("gone");
  };
  await assert.rejects(player.choose("new"), /gone/);
  assert.equal(player.sink, "old");
  voices.push(addVoice(player, "after"));
  await turn();
  assert.deepEqual(voices.map(element => element.sink), Array(5).fill("old"));
  assert.ok(voices.every(element => !element.muted));
});

test("a failed speaker restoration stays muted until routing succeeds", async t => {
  browser(t);
  const player = new Player();
  const first = addVoice(player, "one");
  const second = addVoice(player, "two");
  first.setSinkId = async id => {
    if (!id) throw new Error("cannot restore");
    first.sink = id;
  };
  second.setSinkId = async id => {
    if (id === "new") throw new Error("gone");
    second.sink = id;
  };
  await assert.rejects(player.choose("new"), /gone/);
  player.mix();
  assert.ok(first.muted);
  assert.ok(!second.muted);
  await player.choose("working");
  assert.ok(!first.muted);
  assert.equal(first.sink, "working");
});

test("a successful speaker change includes a voice attached during routing", async t => {
  browser(t);
  const player = new Player();
  const first = addVoice(player, "one");
  await player.choose("old");
  let arrival;
  first.setSinkId = async id => {
    arrival = addVoice(player, "two");
    assert.ok(arrival.muted);
    first.sink = id;
  };
  await player.choose("new");
  assert.equal(arrival.sink, "new");
  assert.ok(!arrival.muted);
});

function routedPlayer(t) {
  browser(t);
  const player = new Player();
  player.sink = "headphones";
  player.levels = {mia:[1, 1]};
  const routes = [];
  const track = {kind:"audio", attach() {}, detach() {}};
  const element = document.createElement("audio");
  element.setSinkId = id => new Promise((resolve, reject) => routes.push({id, resolve, reject}));
  t.mock.method(document, "createElement").mock.mockImplementationOnce(() => element);
  player.attach(track, "mia", "microphone");
  return {player, track, routes, element};
}

test("mixing waits for the selected speakers and uses the latest volume", async t => {
  const {player, routes, element} = routedPlayer(t);
  assert.ok(element.muted);
  player.volume = 0.4;
  player.mix();
  player.mix();
  assert.ok(element.muted);
  assert.equal(routes[0].id, "headphones");
  routes[0].resolve();
  await turn();
  assert.deepEqual([element.muted, element.volume], [false, 0.4]);
});

test("a failed speaker route is reported and stays muted across mixes", async t => {
  const warn = t.mock.method(console, "warn", () => {});
  const {player, routes, element} = routedPlayer(t);
  routes[0].reject(new Error("device gone"));
  await turn();
  assert.match(warn.mock.calls[0].arguments.join(" "), /device gone/);
  player.volume = 0.5;
  player.mix();
  player.mix();
  assert.ok(element.muted);
});

test("an earlier speaker route cannot unmute a switching or detached track", async t => {
  const {player, track, routes, element} = routedPlayer(t);
  const switching = player.choose("");
  await turn();
  routes[0].resolve();
  await turn();
  assert.equal(routes[1].id, "");
  player.mix();
  assert.ok(element.muted);
  player.detach(track);
  routes[1].resolve();
  await switching;
  assert.ok(element.muted);
});

test("nobody is heard before it is known who they are", t => {
  browser(t);
  const player = new Player();
  const track = {kind:"audio", attach() {}, detach() {}};
  player.attach(track, "mia", "microphone");
  const {element} = player.streams.get(track);
  assert.ok(element.muted);
  player.levels = {mia:[0.5, 1]};
  player.volume = 0.5;
  player.mix();
  assert.deepEqual([element.muted, element.volume], [false, 0.25]);
  player.deafened = true;
  player.mix();
  assert.ok(element.muted);
  player.detach(track);
  assert.equal(element.srcObject, null);
  assert.equal(player.streams.size, 0);
});

test("a call recovers from frames that did not decrypt once some do", async t => {
  browser(t);
  const {call, of} = start();
  call.connect(1, "wss://sfu", jwt, true);
  await until(() => of("connected").length);
  const [room] = Room.all;
  const link = call.links.get(1);
  const voice = new Publication("TR_1", "microphone", true);
  const mia = room.join("mia", voice);
  link.receive("TR_1", {enabled:true, size:null});
  room.subscribed(voice, mia);
  const heard = samples => new Map([["a", {type:"inbound-rtp", totalSamplesReceived:samples + 960, concealedSamples:960}]]);
  voice.stats = heard(0);
  await link.check();
  assert.equal(of("decrypting").length, 0);
  for (let i = 0; i < 2; i++) room.emit("encryptionError", new Error("MissingKey: at index 3"), mia);
  room.emit("encryptionError", new Error("MissingKey: ours"), room.localParticipant);
  assert.deepEqual(of("decrypting"), [{type:"decrypting", link:1, identity:"mia", problem:"MissingKey"}]);
  voice.stats = heard(480);
  await link.check();
  assert.equal(of("decrypting").length, 1, "one of the last seconds failed");
  voice.stats = heard(960);
  await link.check();
  assert.equal(of("decrypting").at(-1).problem, null);
  await call.stop();
});

// A key provider of the real livekit-client, and what its worker would be told.
function provided(keys, identity) {
  const told = [];
  const provider = keys.provider(() => identity);
  provider.on(real.KeyProviderEvent.SetKey, (info, current) =>
    told.push(`${info.participantIdentity} ${info.keyIndex}${current ? " current" : ""}`));
  return {provider, told};
}

test("our own key waits until it is used, everybody else's goes out at once", async () => {
  const keys = new Keys(real);
  keys.own("me");
  const {provider, told} = provided(keys, "me");
  const options = provider.getOptions();
  assert.deepEqual([options.keyringSize, options.ratchetWindowSize, options.sharedKey], [256, 0, false]);
  const bytes = new Uint8Array(32).fill(7);
  keys.set("me", 0, bytes);
  await keys.set("mia", 5, bytes);
  assert.deepEqual(told, ["mia 5"]);
  // In the order they were asked for, although importing the key takes a moment.
  keys.set("me", 1, bytes);
  await keys.use("me", 1);
  assert.deepEqual(told, ["mia 5", "me 1 current"]);
  const [mia] = provider.getKeys();
  assert.deepEqual([mia.key.algorithm.name, mia.key.extractable], ["HKDF", false]);
});

test("keys from before a connection reach it, and never an old one of ours", async () => {
  const keys = new Keys(real);
  const bytes = new Uint8Array(16);
  keys.set("me", 0, bytes);
  keys.use("me", 0);
  keys.set("me", 1, bytes);
  keys.use("me", 1);
  keys.set("me", 2, bytes);
  // The last key of all has the index of an old one of ours.
  keys.set("mia", 0, bytes);
  await keys.done;
  const {provider} = provided(keys, "me");
  assert.deepEqual(provider.getKeys().map(it => `${it.participantIdentity} ${it.keyIndex}`), ["me 1", "mia 0"]);
  assert.equal(provider.getLatestManuallySetKeyIndex(), 1);
  assert.equal(provided(keys, "stranger").provider.getLatestManuallySetKeyIndex(), -1);
});

test("the real livekit-client encrypts for everybody, with our key in use", async t => {
  browser(t);
  const window = {RTCRtpSender:class { createEncodedStreams() {} }};
  Object.defineProperty(globalThis, "window", {configurable:true, value:window});
  t.after(() => { delete globalThis.window; });
  assert.ok(real.isE2EESupported());
  const keys = new Keys(real);
  const bytes = new Uint8Array(16);
  keys.set("me", 0, bytes);
  keys.use("me", 0);
  keys.set("me", 1, bytes);
  keys.use("me", 1);
  keys.set("mia", 0, bytes);
  await keys.done;
  const worker = insist(new FakeWorker());
  const room = new real.Room({e2ee:{keyProvider:keys.provider(() => room.localParticipant.identity), worker}});
  await room.setE2EEEnabled(true);
  room.localParticipant.identity = "me";
  worker.posted.length = 0;
  room.emit(real.RoomEvent.SignalConnected);
  const sent = worker.posted.map(({kind, data}) => kind === "setKey"
    ? `${data.participantIdentity} ${data.keyIndex} ${data.updateCurrentKeyIndex}`
    : `${kind} ${data.participantIdentity} ${data.enabled}`);
  assert.deepEqual(sent, ["me 1 true", "mia 0 false", "enable me true"]);
  // A server that says that mia no longer encrypts is not believed.
  room.emit(real.RoomEvent.TrackPublished, {trackInfo:{encryption:0}}, {identity:"mia"});
  assert.deepEqual(worker.posted.at(-1), {kind:"enable", data:{enabled:true, participantIdentity:"mia", local:false}});
});

test("small rules", () => {
  assert.equal(subject(jwt), "me");
  assert.equal(subject("nonsense"), undefined);
  assert.equal(kindOf({source:"camera", kind:"video"}), "camera");
  assert.equal(kindOf({source:"camera", kind:"audio"}), undefined);
  assert.equal(kindOf({source:"unknown", kind:"audio"}), undefined);
  assert.equal(short(new Error("wss://x/rtc?access_token=secret&a=1 failed\nmore")), "wss://x/rtc?access_token=…&a=1 failed");
  const pair = more => ({type:"candidate-pair", nominated:true, state:"succeeded", ...more});
  const sent = {type:"remote-inbound-rtp", roundTripTime:0.08};
  assert.equal(roundTrip([pair({currentRoundTripTime:0.042}), sent]), 42);
  assert.equal(roundTrip([pair({nominated:false, currentRoundTripTime:0.001}), sent]), 80);
  assert.equal(roundTrip([]), undefined);
  assert.equal(roundTrip(undefined), undefined);
  assert.equal(decoded([{type:"inbound-rtp", framesDecoded:3}, {type:"codec"}]), 3);
});

test("a failed camera switch respects a later off request", async t => {
  browser(t);
  const {call} = start();
  await call.camera(true);
  const pending = Promise.withResolvers();
  const open = call.openCamera.bind(call);
  call.openCamera = id => id === "missing" ? pending.promise : open(id);
  const switching = call.cameraDevice("missing");
  await turn();
  await call.camera(false);
  pending.reject(new Error("unplugged"));
  await assert.rejects(switching);
  assert.equal(call.own.camera, undefined);
  await call.stop();
});

function switching(t) {
  const requests = [];
  browser(t, {getUserMedia:({audio}) => {
    const request = Promise.withResolvers();
    requests.push({
      audio, reject:request.reject,
      grant() {
        this.stream = new Stream([new MediaTrack("audio")]);
        request.resolve(this.stream);
      },
    });
    return request.promise;
  }});
  const options = {...config, muted:false, input:"A"};
  const {call} = start(options);
  requests[0].grant();
  return {call, options, requests};
}

test("volume and voice changes keep the pending microphone", async t => {
  const {call, options, requests} = switching(t);
  await until(() => call.microphone.stream);
  const choice = call.input("B");
  call.configure({...options, volume:0.5});
  assert.equal(requests.length, 2);
  const voice = {noiseSuppression:true};
  call.configure({...options, voice});
  assert.deepEqual(requests.map(r => r.audio.deviceId.exact), ["A", "B", "B"]);
  assert.equal(requests[2].audio.noiseSuppression, true);
  requests[2].grant();
  await choice;
  requests[1].grant();
  await turn();
  call.configure({...options, voice, input:"B"});
  assert.equal(requests.length, 3);
  assert.equal(call.microphone.stream, requests[2].stream);
  await call.stop();
  assert.equal(live(), 0);
});

test("mute, leave and a newer choice supersede a microphone prompt", async t => {
  for (const action of ["mute", "leave", "choose"]) {
    const {call, options, requests} = switching(t);
    await until(() => call.microphone.stream);
    const cancelled = assert.rejects(call.input("B"), /AbortError/);
    if (action === "mute") call.configure({...options, muted:true});
    if (action === "leave") await call.stop();
    if (action === "choose") {
      const current = call.input("C");
      requests[2].grant();
      await current;
    }
    requests[1].grant();
    await cancelled;
    await turn();
    assert.equal(requests[1].stream.tracks[0].readyState, "ended");
    assert.equal(call.microphone.stream, action === "choose" ? requests[2].stream : null);
    await call.stop();
    assert.equal(live(), 0);
  }
});

test("failed microphone choice restores the committed device with current processing", async t => {
  const {call, options, requests} = switching(t);
  await until(() => call.microphone.stream);
  const failed = assert.rejects(call.input("B"), /NotFoundError/);
  const voice = {echoCancellation:true};
  call.configure({...options, voice});
  requests[2].reject(new DOMException("Gone", "NotFoundError"));
  await failed;
  assert.deepEqual(requests[3].audio, {...voice, deviceId:{exact:"A"}});
  requests[3].grant();
  requests[1].grant();
  await until(() => call.microphone.stream);
  assert.equal(call.microphone.stream, requests[3].stream);
  await call.stop();
  assert.equal(live(), 0);
});

test("a picture is new when one arrives, not when the video's time runs on", async t => {
  browser(t);
  const videos = [];
  const create = document.createElement;
  document.createElement = tag => {
    const video = Object.assign(create(tag), {
      videoWidth:640, videoHeight:360, readyState:4, currentTime:1,
      requestVideoFrameCallback(next) { this.arrive = next; },
    });
    videos.push(video);
    return video;
  };
  const {call} = start();
  call.player.attach({kind:"video", attach() {}, detach() {}}, "mia", "screen_share");
  await call.camera(true);
  const [theirs, own] = videos;
  const seen = [];
  for (const [video, look] of [[theirs, () => call.look(["mia"], true)], [own, () => call.look(null, false)]]) {
    // Until the browser tells of the first one.
    assert.deepEqual(look(), [1, 640, 360]);
    video.getVideoPlaybackQuality = () => ({totalVideoFrames:7});
    assert.deepEqual(look(), [7, 640, 360]);
    video.arrive();
    const first = look();
    video.currentTime = 2;
    assert.deepEqual(look(), first);
    video.arrive();
    assert.notDeepEqual(look(), first);
    seen.push(first[0], look()[0]);
  }
  // Another video never has the number of this one.
  assert.equal(new Set(seen).size, 4);
  await call.stop();
});
