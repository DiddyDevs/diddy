// Calls: this device's microphone, camera and screen, and what the others send. Rust asks for one
// call at a time (crates/diddy-call/src/browser), gets reports as JSON, and draws the pictures.
// What goes wrong is told in words for the log only.

import {Keys, Link, roundTrip, short} from "./links.js";
import {Sending} from "./sending.js";

const REOPEN_AFTER = 1000;

const running = new Set();
const stopAll = stream => stream?.getTracks().forEach(track => track.stop());
// Its name is what Rust tells the reasons apart by.
const fault = error => `${error?.name ?? "Error"}: ${short(error)}`;

async function faulty(work) {
  try {
    return await work;
  } catch (error) {
    throw fault(error);
  }
}

// Pictures that have arrived, over all videos: no two of them get the same number.
let arrivals = 0;

// Numbers what `stream` gets. The time of a video runs on while its picture stands still.
function watch(stream) {
  const video = stream.element;
  const arrived = () => {
    // Below zero, so that it is never one of `played`'s.
    stream.arrived = -++arrivals;
    video.requestVideoFrameCallback(arrived);
  };
  video.requestVideoFrameCallback?.(arrived);
}

// The nearest to it where the browser has not told of an arrival.
const played = video => video.getVideoPlaybackQuality?.().totalVideoFrames || video.currentTime;

// Sound and pictures of the others. Nobody is heard before it is said how loud.
export class Player {
  streams = new Map(); // By livekit-client's track.
  levels = {}; // By identity: how loud their voice is, and the sound of their screen.
  volume = 1;
  deafened = false;
  sink = "";
  switching = Promise.resolve();

  attach(track, identity, kind) {
    const element = document.createElement(track.kind);
    element.autoplay = true;
    element.playsInline = true;
    element.muted = true;
    track.attach(element);
    const stream = {identity, kind, element, routed:true};
    this.streams.set(track, stream);
    if (track.kind === "video") watch(stream);
    if (track.kind === "audio" && this.sink) {
      void this.routeStream(track, stream, this.sink).catch(error => {
        console.warn("Routing call audio:", short(error));
      });
    }
    this.mix();
  }

  detach(track) {
    const stream = this.streams.get(track);
    if (!stream) return;
    this.streams.delete(track);
    stream.element.muted = true;
    track.detach(stream.element);
    stream.element.srcObject = null;
  }

  mix() {
    for (const {identity, kind, element, routed} of this.streams.values()) {
      if (element.tagName !== "AUDIO") continue;
      const level = this.levels[identity]?.[kind === "screen_share_audio" ? 1 : 0] ?? 0;
      element.volume = Math.min(1, Math.max(0, level * this.volume));
      element.muted = !routed || !element.volume || this.deafened;
    }
  }

  route(element, id) {
    if (!element.setSinkId) return Promise.reject(new Error("no choice of speakers"));
    return element.setSinkId(id);
  }

  routeStream(track, stream, id) {
    stream.routed = false;
    stream.element.muted = true;
    // A late setSinkId can change the physical output even if we ignore its result.
    // Finish the previous switch before starting another on this element.
    const request = stream.request = {};
    const current = () => this.streams.get(track) === stream && stream.request === request;
    const previous = stream.pending;
    return stream.pending = (async () => {
      if (previous) await previous.catch(() => {});
      if (!current()) return;
      try {
        await this.route(stream.element, id);
      } catch (error) {
        if (current()) throw error;
        return;
      }
      if (!current()) return;
      stream.routed = true;
      this.mix();
    })();
  }

  choose(id) {
    // A second choice must wait for any restoration from the first.
    const choice = this.switching.then(() => this.switchTo(id));
    this.switching = choice.catch(() => {});
    return choice;
  }

  async switchTo(id) {
    // Probe the device before changing any playing element.
    await this.route(document.createElement("audio"), id);
    const changed = [];
    try {
      // The live iterator includes arrivals while earlier routes are pending.
      for (const [track, stream] of this.streams) {
        if (stream.element.tagName !== "AUDIO") continue;
        const routed = stream.routed;
        try {
          await this.routeStream(track, stream, id);
        } catch (error) {
          // A rejected setSinkId leaves a previously confirmed output unchanged.
          stream.routed = routed;
          throw error;
        }
        changed.push([track, stream]);
      }
      this.sink = id;
    } catch (error) {
      // Wait for every restoration. Failed routes stay muted across mixes.
      await Promise.allSettled(changed.map(([track, stream]) =>
        this.routeStream(track, stream, this.sink)));
      this.mix();
      throw error;
    }
  }

  // Browsers keep a page quiet until somebody clicks into it.
  resume() {
    for (const {element} of this.streams.values()) {
      if (element.paused) void element.play()?.catch(() => {});
    }
  }

  find(identities, kind) {
    for (const stream of this.streams.values()) {
      if (stream.kind === kind && identities.includes(stream.identity)) return stream;
    }
  }
}

// The microphone and the soundboard, mixed into one track. Capture is independent of what is
// published, so a muted participant can play a clip. A late permission prompt must never undo a
// mute.
export class Microphone {
  trouble = null; // Why it does not work, by the name of the browser's error.
  closed = false;

  constructor(changed, id) {
    this.id = id;
    this.changed = changed;
    this.context = new AudioContext();
    this.destination = this.context.createMediaStreamDestination();
    [this.track] = this.destination.stream.getAudioTracks();
    // Another one was plugged in, or the one that was chosen is back.
    this.onDevices = () => {
      if (this.trouble && this.trouble !== "NotAllowedError") this.reopen();
    };
    navigator.mediaDevices.addEventListener?.("devicechange", this.onDevices);
  }

  // Only choose() changes the device after startup.
  configure(voice) {
    if (this.closed) return;
    this.voice = voice;
    if (!voice) this.cancelChoice();
    const id = this.pending ? this.pending.id : this.id;
    const wanted = voice && (id ? {...voice, deviceId:{exact:id}} : voice);
    if (JSON.stringify(wanted) !== this.key) void this.open(wanted);
  }

  reopen() {
    if (!this.closed && this.wanted && !this.pending) void this.open(this.wanted);
  }

  release() {
    stopAll(this.stream);
    this.node?.disconnect();
    this.stream = this.node = null;
  }

  async open(wanted) {
    clearTimeout(this.timer);
    const request = this.request = {};
    // Release the old one first: some systems allow only one.
    this.release();
    this.wanted = wanted;
    this.key = JSON.stringify(wanted);
    if (!wanted) return this.report(null);
    try {
      const stream = await this.ask(wanted, request);
      if (this.closed || request !== this.request) return stopAll(stream);
      this.stream = stream;
      stream.getAudioTracks()[0].onended = () => {
        if (this.stream !== stream) return;
        this.report("NotReadableError");
        this.timer = setTimeout(() => this.reopen(), REOPEN_AFTER);
      };
      this.node = this.context.createMediaStreamSource(stream);
      this.node.connect(this.destination);
      void this.context.resume();
      if (this.pending) {
        this.id = this.pending.id;
        this.pending.resolve();
        this.pending = null;
      }
      this.report(null);
    } catch (error) {
      if (this.closed || request !== this.request) return;
      this.release();
      if (this.pending) {
        this.pending.reject(error);
        this.pending = null;
        this.key = undefined;
        this.configure(this.voice);
      } else {
        this.report(error?.name ?? "Error");
      }
    }
  }

  async ask(wanted, request) {
    try {
      return await navigator.mediaDevices.getUserMedia({audio:wanted});
    } catch (error) {
      const gone = ["OverconstrainedError", "NotFoundError"].includes(error?.name);
      if (this.closed || request !== this.request || this.pending || !gone || !wanted.deviceId) {
        throw error;
      }
      const {deviceId, ...rest} = wanted;
      return navigator.mediaDevices.getUserMedia({audio:rest});
    }
  }

  cancelChoice() {
    this.pending?.reject(new DOMException("Microphone selection superseded", "AbortError"));
    this.pending = null;
  }

  // Nothing is opened while muted: then the choice holds from the next time on.
  async choose(id) {
    if (this.closed) throw new DOMException("Call ended", "AbortError");
    if (this.pending && this.pending.id === id) return this.pending.promise;
    this.cancelChoice();
    if (!this.voice) {
      this.id = id;
      return;
    }
    const choice = {id};
    choice.promise = new Promise((resolve, reject) => Object.assign(choice, {resolve, reject}));
    this.pending = choice;
    this.key = undefined;
    this.configure(this.voice);
    return choice.promise;
  }

  report(trouble) {
    if (this.trouble === trouble) return;
    this.trouble = trouble;
    this.changed();
  }

  // Resolves when the clip is over.
  play(samples, gain) {
    const {context} = this;
    const buffer = context.createBuffer(1, samples.length, 48000);
    // A copy: the samples are in Rust's memory.
    buffer.copyToChannel(samples.slice(), 0);
    const source = this.clip = context.createBufferSource();
    source.buffer = buffer;
    source.connect(this.destination);
    const monitor = context.createGain();
    monitor.gain.value = gain;
    source.connect(monitor).connect(context.destination);
    void context.resume();
    const ended = new Promise(resolve => {
      source.onended = () => {
        source.disconnect();
        monitor.disconnect();
        if (this.clip === source) this.clip = null;
        resolve();
      };
    });
    source.start();
    return ended;
  }

  close() {
    this.closed = true;
    this.cancelChoice();
    clearTimeout(this.timer);
    navigator.mediaDevices.removeEventListener?.("devicechange", this.onDevices);
    this.clip?.stop();
    this.release();
    this.track.stop();
    // A context that is closed never ends its clip.
    this.clip?.onended?.();
    return this.context.close().catch(() => {});
  }
}

export class BrowserCall {
  links = new Map();
  player = new Player();
  sending = new Sending();
  own = {}; // Our camera and screen, as they are shown to ourselves.
  requests = {};
  closed = false;

  // `report` takes objects. `config` as in `configure`.
  constructor(sdk, config, report) {
    this.sdk = sdk;
    this.report = event => {
      if (!this.closed) report(event);
    };
    this.keys = new Keys(sdk);
    this.microphone = new Microphone(() => this.changed(), config.input);
    this.cameraId = config.camera;
    this.configure(config);
    running.add(this);
    void this.sending.put("microphone", this.microphone.track, {
      source:"microphone", dtx:true, audioPreset:sdk.AudioPresets.music,
    }, config.muted);
  }

  // The state of our own devices.
  changed() {
    this.report({
      type:"own", microphone:this.microphone.trouble, camera:Boolean(this.own.camera),
      screen:Boolean(this.own.screen_share), sound:this.sending.streams.has("screen_share_audio"),
    });
  }

  connect(id, url, jwt, encrypted) {
    if (this.closed) return;
    this.disconnect(id);
    const link = new Link(id, encrypted, this);
    this.links.set(id, link);
    void link.connect(url, jwt);
  }

  disconnect(id) {
    const link = this.links.get(id);
    this.links.delete(id);
    void link?.close();
  }

  // `wanted`: `enabled` and for pictures `size`, or nothing.
  receive(id, sid, wanted) {
    this.links.get(id)?.receive(sid, wanted);
  }

  // One that we are to publish on may come up only now.
  linkUp() {
    if (this.sending.link) void this.sending.sync();
  }

  setKey(identity, index, bytes) {
    void this.keys.set(identity, index, bytes);
  }

  useKey(identity, index) {
    void this.keys.use(identity, index);
  }

  async publishOn(id) {
    await faulty(this.sending.publishOn(this.links.get(id)));
  }

  configure(config) {
    if (this.closed) return;
    this.config = config;
    if (!config.system) void this.dropSound();
    this.player.volume = config.volume;
    this.player.deafened = config.deafened;
    this.player.mix();
    this.microphone.configure(config.muted ? null : config.voice);
    this.gate();
  }

  // A clip is heard although the microphone is off.
  gate() {
    this.sending.mute("microphone", this.config.muted && !this.microphone.clip);
  }

  setLevels(levels) {
    this.player.levels = levels;
    this.player.mix();
  }

  input(id) {
    return faulty(this.microphone.choose(id));
  }

  async output(id) {
    await faulty(this.player.choose(id ?? ""));
    // Our own clips follow where the browser can do that.
    await this.microphone.context.setSinkId?.(id ?? "").catch(() => {});
  }

  play(samples, gain) {
    const ended = this.microphone.play(samples, gain);
    this.gate();
    return ended.then(() => this.gate());
  }

  stopClip() {
    this.microphone.clip?.stop();
  }

  openCamera(id) {
    return navigator.mediaDevices.getUserMedia({video:{
      width:{ideal:1280}, height:{ideal:720}, frameRate:{ideal:30},
      ...(id && {deviceId:{exact:id}}),
    }});
  }

  // Opens the camera while the call connects. It is shown and sent once it is turned on.
  prepareCamera() {
    this.early = this.openCamera(this.cameraId);
    this.early.catch(() => {});
  }

  takeEarly() {
    const early = this.early;
    this.early = undefined;
    return early;
  }

  dropEarly() {
    this.takeEarly()?.then(stopAll, () => {});
  }

  // Whether a request is still the last one of its kind: permission prompts and pickers can
  // outlast a leave or a second click.
  request(kind) {
    const token = this.requests[kind] = {};
    return () => !this.closed && this.requests[kind] === token;
  }

  async camera(on, current = this.request("camera")) {
    if (!on) {
      this.dropEarly();
      return this.end("camera");
    }
    if (this.own.camera) return;
    const stream = await faulty(this.takeEarly() ?? this.openCamera(this.cameraId));
    if (!current()) return stopAll(stream);
    await this.show("camera", stream, {
      source:"camera", videoCodec:"vp8", backupCodec:false, simulcast:true,
    }, () => this.report({type:"cameraStopped"}));
  }

  // Goes back to the old one if the new one does not open, and says so by failing.
  async cameraDevice(id) {
    const old = this.cameraId;
    if (old === id) return;
    this.dropEarly();
    this.cameraId = id;
    if (!this.own.camera) return;
    const current = this.request("camera");
    await this.camera(false, current);
    if (!current()) return;
    try {
      await this.camera(true, current);
    } catch (error) {
      if (!current()) throw error;
      this.cameraId = old;
      await this.camera(true).catch(() => {});
      throw error;
    }
  }

  // `options`: how to share. What is shared the browser asks.
  async share(options) {
    const current = this.request("screen_share");
    if (!options) {
      await this.dropSound();
      return this.end("screen_share");
    }
    if (this.own.screen_share) return;
    const {width, height, fps, bitrate} = options;
    const stream = await faulty(navigator.mediaDevices.getDisplayMedia({
      video:{frameRate:fps, width:{max:width}, height:{max:height}},
      audio:this.config.system &&
        {echoCancellation:false, noiseSuppression:false, autoGainControl:false},
      systemAudio:this.config.system ? "include" : "exclude", selfBrowserSurface:"exclude",
    }));
    if (!current()) return stopAll(stream);
    const [picture] = stream.getVideoTracks();
    const [sound] = stream.getAudioTracks();
    // Text matters more than motion, unless that was asked for.
    picture.contentHint = options.smooth ? "motion" : "detail";
    // The browser has a button of its own to end it.
    picture.addEventListener("ended", () => {
      if (this.own.screen_share?.track === picture) void this.share(null);
    });
    // Sound can end independently while the picture is being published.
    let soundEnded = false;
    sound?.addEventListener("ended", () => {
      soundEnded = true;
      if (this.sound === sound) void this.dropSound();
    }, {once:true});
    if (sound && !this.config.system) sound.stop();
    try {
      await this.show("screen_share", new MediaStream([picture]), {
        source:"screen_share", videoCodec:"vp8", backupCodec:false, simulcast:false,
        screenShareEncoding:{maxBitrate:bitrate, maxFramerate:fps},
      });
    } catch (error) {
      sound?.stop();
      throw error;
    }
    if (!current() || !this.config.system || soundEnded || sound?.readyState !== "live") {
      return sound?.stop();
    }
    this.sound = sound;
    await this.sending.put("screen_share_audio", sound, {
      source:"screen_share_audio", dtx:false, forceStereo:true,
      audioPreset:this.sdk.AudioPresets.musicStereo,
    }).catch(() => this.dropSound());
    this.changed();
  }

  // It cannot be added again: the browser only offers sound when it is asked what to share.
  async dropSound() {
    if (!this.sound) return;
    this.sound.stop();
    this.sound = undefined;
    await this.sending.remove("screen_share_audio");
    this.changed();
  }

  async show(kind, stream, options, stopped) {
    const [track] = stream.getVideoTracks();
    const element = document.createElement("video");
    element.autoplay = element.playsInline = element.muted = true;
    element.srcObject = stream;
    void element.play()?.catch(() => {});
    this.own[kind] = {track, stream, element};
    watch(this.own[kind]);
    if (stopped) {
      track.addEventListener("ended", () => {
        if (this.own[kind]?.track !== track) return;
        void this.end(kind);
        stopped();
      });
    }
    try {
      await this.sending.put(kind, track, options);
    } catch (error) {
      if (this.own[kind]?.track === track) await this.end(kind);
      throw `Publish: ${short(error)}`;
    }
    this.changed();
  }

  async end(kind) {
    const own = this.own[kind];
    if (!own) return;
    delete this.own[kind];
    stopAll(own.stream);
    own.element.srcObject = null;
    this.changed();
    await this.sending.remove(kind);
  }

  // `identities` is null for our own.
  stream(identities, screen) {
    const kind = screen ? "screen_share" : "camera";
    return identities ? this.player.find(identities, kind) : this.own[kind];
  }

  // Which picture is the newest, and its size. The first number stays while the picture does.
  look(identities, screen) {
    const stream = this.stream(identities, screen);
    const video = stream?.element;
    if (!video?.videoWidth || !video.videoHeight || video.readyState < 2) return;
    return [stream.arrived ?? played(video), video.videoWidth, video.videoHeight];
  }

  // The newest picture in this size, as RGBA.
  frame(identities, screen, width, height) {
    const stream = this.stream(identities, screen);
    if (!stream) return;
    const canvas = stream.canvas ??= document.createElement("canvas");
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
    const context = canvas.getContext("2d", {willReadFrequently:true});
    context.drawImage(stream.element, 0, 0, width, height);
    return new Uint8Array(context.getImageData(0, 0, width, height).data.buffer);
  }

  async ping() {
    const track = this.sending.sent.get("microphone")?.publication.track;
    return roundTrip(await track?.getRTCStatsReport().catch(() => undefined));
  }

  resume() {
    if (this.microphone.context.state === "suspended") void this.microphone.context.resume();
    this.player.resume();
  }

  // Lets go of everything.
  async stop() {
    if (this.closed) return;
    this.closed = true;
    running.delete(this);
    this.dropEarly();
    this.sound?.stop();
    for (const [kind, own] of Object.entries(this.own)) {
      delete this.own[kind];
      stopAll(own.stream);
      own.element.srcObject = null;
    }
    const closing = [this.microphone.close(), this.sending.close()];
    for (const link of this.links.values()) closing.push(link.close());
    this.links.clear();
    await Promise.allSettled(closing);
  }
}

// The call reports in JSON. Fails with words for the log.
globalThis.diddyStartCall = (config, report) => faulty((async () => {
  if (!navigator.mediaDevices) {
    throw Object.assign(new Error("calls need HTTPS or localhost"), {name:"SecurityError"});
  }
  await import("./livekit.js");
  const sdk = globalThis.LivekitClient;
  sdk.setLogLevel("warn");
  // It warns of every frame that does not decrypt. We report that once.
  sdk.setLogLevel("error", sdk.LoggerNames.E2EE);
  return new BrowserCall(sdk, config, event => report(JSON.stringify(event)));
})());

globalThis.diddyDevices = async kind => {
  const devices = await navigator.mediaDevices?.enumerateDevices() ?? [];
  // Without permission they have neither names nor IDs.
  return devices.filter(device => device.kind === kind && device.deviceId)
    .map(device => [device.deviceId, device.label || device.kind]);
};

globalThis.addEventListener?.("pointerdown", () => {
  for (const call of running) call.resume();
});

const recordings = new Map();
let nextRecording = 0;
globalThis.diddyRecord = (device, sampleRate, deliver) => {
  if (!navigator.mediaDevices) throw "Microphone unavailable";
  const id = ++nextRecording;
  const context = new AudioContext({sampleRate});
  const recording = {context};
  recordings.set(id, recording);
  const fail = () => {
    if (!recordings.has(id)) return;
    deliver(new Float32Array(), true);
    diddyStopRecording(id);
  };
  (async () => {
    const stream = await navigator.mediaDevices.getUserMedia({audio:device ? {deviceId:device} : true});
    if (!recordings.has(id)) {
      stream.getTracks().forEach(track => track.stop());
      return;
    }
    recording.stream = stream;
    stream.getAudioTracks()[0].onended = fail;
    await context.audioWorklet.addModule(new URL("./recorder.js", import.meta.url));
    if (!recordings.has(id)) return;
    const node = recording.node = new AudioWorkletNode(context, "diddy-recorder", {channelCount:1,channelCountMode:"explicit"});
    node.port.onmessage = ({data}) => {
      if (!recordings.has(id)) return;
      if (data === null || !deliver(data, false)) diddyStopRecording(id);
    };
    node.onprocessorerror = fail;
    context.createMediaStreamSource(stream).connect(node).connect(context.destination);
    await context.resume();
  })().catch(fail);
  return id;
};
globalThis.diddyStopRecording = async (id, flush = false) => {
  const recording = recordings.get(id);
  if (!recording) return;
  stopAll(recording.stream);
  if (flush && recording.node) {
    // Stop capturing now, but keep the port open until the worklet acknowledges.
    // A suspended context or a dead processor must not strand the Send button.
    return new Promise(resolve => {
      recording.done = resolve;
      recording.timeout = setTimeout(() => diddyStopRecording(id), 1000);
      recording.node.port.postMessage("flush");
    });
  }
  recordings.delete(id);
  clearTimeout(recording.timeout);
  recording.node?.port.close();
  void recording.context.close();
  recording.done?.();
};
