/*
Copyright 2026 Element Creations Ltd.

SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Element-Commercial
Please see LICENSE in the repository root for full details.
*/

// Adapted from matrix-rust-rtc web/src/matrix-rtc-call.mjs, daf2e37.
// The Rust SDK drives the media engine and owns the Matrix session.
/** livekit-js `Track.Source` values that map onto roster stream kinds. */
const KNOWN_KINDS = new Set([
  'microphone',
  'camera',
  'screen_share',
  'screen_share_audio',
]);


export class BrowserCall {
  constructor(livekit, config) {
    this.livekit = livekit;
    this.config = config;
    this.rooms = new Map();
    this.pending = new Set();
    this.keyProvider = makePerParticipantKeyProvider(livekit);
    this.fetchJson = defaultFetchJson;
    this.members = new Map();
    this.levels = new Map();
    this.elements = new Map();
  }

  /** The delegate the wasm transport drives (see the transport module docs). */
  delegate() {
    const wrapper = this;
    return {
      fetchJson: (url, body) => wrapper.fetchJson(url, body),
      connect: (request, sink) => wrapper.connectRoom(request, sink),
      setKey: (identity, index, key) =>
        // livekit-js's provider: material, participant identity, key index.
        Promise.resolve(wrapper.keyProvider.setKey(key, identity, index)).then(
          (accepted) => accepted ?? true,
        ),
      // livekit-js moves the local sender with `setKey` for the local
      // participant; nothing further to do. Kept as a seam for versions (or
      // providers) where the sender index is a separate call.
      setLocalKeyIndex: () => {},

    };
  }
  async connectRoom(request, sink) {
    if (this.closed) throw new Error("Call ended");
    const worker = request.e2ee ? new Worker(new URL("./livekit-worker.js", import.meta.url)) : null;
    const room = new this.livekit.Room(worker ? {e2ee: {keyProvider:this.keyProvider, worker}} : {});
    this.pending.add(room);
    const key = request.connectionKey;
    const close = async () => {
      this.pending.delete(room);
      if (this.rooms.get(key) === room) this.rooms.delete(key);
      this.detach(room);
      await room.disconnect().finally(() => worker?.terminate());
    };
    room.once(this.livekit.RoomEvent.Disconnected, () => {
      if (this.rooms.get(key) === room) this.rooms.delete(key);
      this.detach(room);
      worker?.terminate();
    });
    let wanted = new Set();
    room.on(this.livekit.RoomEvent.TrackPublished, (pub, peer) => {
      if (wanted.has(peer.identity) && (!request.e2ee || pub.isEncrypted !== false)) pub.setSubscribed(true);
    });
    this.registerSink(room, sink, request.e2ee);
    try {
      if (worker) await room.setE2EEEnabled(true);
      await room.connect(request.sfuUrl, request.jwt, {autoSubscribe:false});
      if (this.closed) throw new Error("Call ended");
      this.pending.delete(room);
      this.rooms.set(key, room);
      if (this.own === key) await this.publish(key);
    } catch (error) {
      await close();
      throw error;
    }
    return {close, setWanted: ids => {
      wanted = new Set(ids);
      for (const peer of room.remoteParticipants.values()) {
        for (const pub of peer.trackPublications.values()) {
          const subscribe = wanted.has(peer.identity) && (!request.e2ee || pub.isEncrypted !== false);
          if (pub.isDesired !== subscribe) pub.setSubscribed(subscribe);
        }
      }
      this.mix();
    }};
  }

  /** The RoomEvent → sink translation table. */
  registerSink(room, sink, encrypted) {
    const { RoomEvent } = this.livekit;
    const kindOf = (publication) =>
      KNOWN_KINDS.has(publication?.source) ? publication.source : null;

    room.on(RoomEvent.ParticipantConnected, (participant) =>
      sink.remoteJoined(participant.identity),
    );
    room.on(RoomEvent.ParticipantDisconnected, (participant) =>
      sink.remoteLeft(participant.identity),
    );
    // In an encrypted call a track declared unencrypted is refused, whatever
    // the page's options: its frames would play as they come, and the SFU
    // relays that declaration (spec 038 R12).
    const refused = (publication) => Boolean(encrypted) && publication?.isEncrypted === false;
    room.on(RoomEvent.TrackSubscribed, (_track, publication, participant) => {
      const kind = kindOf(publication);
      if (!kind) return;
      if (refused(publication)) {
        publication.setSubscribed(false);
        sink.trackNotEncrypted(participant.identity, kind);
        return;
      }
      sink.trackAdded(participant.identity, kind);
      this.attach(room, participant, _track, kind);
    });
    room.on(RoomEvent.TrackUnsubscribed, (_track, publication, participant) => {
      const kind = kindOf(publication);
      if (kind && !refused(publication)) {
        sink.trackRemoved(participant.identity, kind);
        this.detach(room, _track);
      }
    });
    // Local publications too, so our own roster entry carries our streams.
    room.on(RoomEvent.LocalTrackPublished, (publication) => {
      const kind = kindOf(publication);
      if (kind) {
        sink.trackAdded(room.localParticipant.identity, kind);
        if (publication.track?.kind === "video") this.attach(room, room.localParticipant, publication.track, kind);
      }
    });
    room.on(RoomEvent.LocalTrackUnpublished, (publication) => {
      const kind = kindOf(publication);
      if (kind) sink.trackRemoved(room.localParticipant.identity, kind);
      if (publication.track) this.detach(room, publication.track);
    });
    room.on(RoomEvent.TrackMuted, (publication, participant) => {
      const kind = kindOf(publication);
      if (kind) sink.trackMuted(participant.identity, kind, true);
    });
    room.on(RoomEvent.TrackUnmuted, (publication, participant) => {
      const kind = kindOf(publication);
      if (kind) sink.trackMuted(participant.identity, kind, false);
    });
    room.on(RoomEvent.ActiveSpeakersChanged, (speakers) =>
      sink.activeSpeakers(
        speakers.map((speaker) => ({
          identity: speaker.identity,
          level: speaker.audioLevel ?? 0,
        })),
      ),
    );
    room.on(RoomEvent.Reconnecting, () => sink.reconnecting());
    room.on(RoomEvent.Reconnected, () => sink.reconnected());
    room.on(RoomEvent.Disconnected, (reason) => {

      sink.closed(String(reason ?? 'disconnected'));
      // LiveKit can still report track cleanup after disconnect. The room
      // keeps the wasm-bindgen sink alive until its last callback is gone.
    });
  }

  attach(room, peer, track, source) {
    const element = document.createElement(track.kind);
    element.autoplay = true;
    element.playsInline = true;
    element.muted = true;
    track.attach(element);
    this.elements.set(track, {room, id:peer.identity, source, element});
    this.mix();
  }

  detach(room, one) {
    for (const [track, item] of this.elements) {
      if (item.room !== room || (one && track !== one)) continue;
      item.element.muted = true;
      track.detach(item.element);
      this.elements.delete(track);
    }
  }

  mix() {
    for (const {id, source, element} of this.elements.values()) {
      if (element.tagName !== "AUDIO") continue;
      const member = this.members.get(id);
      const volume = this.levels.get(member)?.[source === "screen_share_audio" ? 1 : 0] ?? 0;
      element.volume = Math.min(1, Math.max(0, volume * this.config.volume));
      element.muted = !member || !volume || this.config.deafened;
    }
  }

  get room() { return this.rooms.get(this.own); }

  async publish(key) {
    this.own = key;
    const room = this.room;
    // MatrixRTC starts connecting in the background. Either this request or
    // connectRoom can arrive first, including on a later reconnect.
    if (!room || this.closed) return;
    if (this.published === room) return;
    this.published = room;
    if (this.config.output) await room.switchActiveDevice("audiooutput", this.config.output);
    if (this.closed || this.room !== room) return;
    if (!this.context) {
      this.context = new AudioContext();
    }
    if (!this.destination || !this.destination.stream.active) {
      this.destination = this.context.createMediaStreamDestination();
      this.mic?.connect(this.destination);
    }
    const [track] = this.destination.stream.getAudioTracks();
    await room.localParticipant.publishTrack(track, {source:"microphone", stopOnMute:false});
    if (!this.closed && this.room === room) this.configure(this.config);
  }

  // Capture is independent of the published track so a muted participant can
  // play a soundboard clip. A late permission prompt must never undo a mute.
  configure(next) {
    if (this.closed) return;
    if (!next.system && this.config.system) this.stopShareAudio();
    this.config = next;
    this.mix();
    const constraints = {...next.voice};
    if (next.input) constraints.deviceId = {exact:next.input};
    const key = next.muted ? null : JSON.stringify(constraints);
    const local = this.room?.localParticipant;
    const publication = local?.getTrackPublication("microphone");
    if (publication) {
      if (next.muted && !this.clip) void publication.mute();
      else void publication.unmute();
    }
    if (!this.destination || key === this.captureKey) return;
    this.captureKey = key;
    this.capture?.getTracks().forEach(track => track.stop());
    this.mic?.disconnect();
    this.mic = null;
    this.capture = null;
    this.denied = false;
    const request = this.request = {};
    if (!key) return;
    navigator.mediaDevices.getUserMedia({audio:constraints}).then(stream => {
      if (this.closed || request !== this.request) {
        stream.getTracks().forEach(track => track.stop());
        return;
      }
      this.capture = stream;
      this.mic = this.context.createMediaStreamSource(stream);
      this.mic.connect(this.destination);
      void this.context.resume();
    }).catch(() => {
      if (request === this.request) this.denied = true;
    });
  }

  play(samples, gain) {
    if (!this.context || this.clip || !samples.length) throw "Cannot play another clip yet";
    const ctx = this.context;
    const buffer = ctx.createBuffer(1, samples.length, 48000);
    buffer.copyToChannel(samples.slice(), 0);
    const source = this.clip = ctx.createBufferSource();
    source.buffer = buffer;
    source.connect(this.destination);
    const monitor = ctx.createGain();
    monitor.gain.value = gain;
    source.connect(monitor).connect(ctx.destination);
    this.configure(this.config);
    const ended = new Promise(resolve => {
      source.onended = () => {
        source.disconnect();
        monitor.disconnect();
        this.clip = null;
        if (!this.closed) this.configure(this.config);
        resolve();
      };
    });
    source.start();
    return ended;
  }

  frame(member, screen, width, height) {
    const source = screen ? "screen_share" : "camera";
    for (const item of this.elements.values()) {
      if (item.source !== source || this.members.get(item.id) !== member) continue;
      const video = item.element;
      if (!video.videoWidth || !video.videoHeight || video.readyState < 2) continue;
      const scale = Math.min(1, 1280/video.videoWidth, 960/video.videoHeight,
        Math.max(width/video.videoWidth, height/video.videoHeight));
      const w = Math.max(1, Math.round(video.videoWidth*scale));
      const h = Math.max(1, Math.round(video.videoHeight*scale));
      const canvas = item.canvas ??= document.createElement("canvas");
      if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
      const ctx = canvas.getContext("2d", {willReadFrequently:true});
      ctx.drawImage(video, 0, 0, w, h);
      return [w, h, ctx.getImageData(0, 0, w, h).data.buffer];
    }
  }

  stopShareAudio() {
    const local = this.room?.localParticipant;
    const track = local?.getTrackPublication("screen_share_audio")?.track;
    if (track) {
      track.stop();
      void local.unpublishTrack(track).catch(() => {});
    }
  }

  async setVideo(kind, value) {
    const room = this.room;
    if (!room || this.closed) throw new Error("The call is not connected");
    const local = room.localParticipant;
    const token = {};
    this[kind] = token;
    const publication = kind === "cameraRequest"
      ? await local.setCameraEnabled(Boolean(value), {deviceId:this.config.camera || undefined})
      : await local.setScreenShareEnabled(Boolean(value), {
          audio:Boolean(this.config.system), systemAudio:this.config.system ? "include" : "exclude",
          selfBrowserSurface:"exclude", video:{frameRate:value || 15},
        });
    if (kind === "shareRequest" && !this.config.system) this.stopShareAudio();
    // The device picker may finish after a leave or a second click.
    if (value && (this.closed || room !== this.room || this[kind] !== token)) {
      publication?.track?.stop();
      if (kind === "shareRequest") local.getTrackPublication("screen_share_audio")?.track?.stop();
    }
  }

  async stop() {
    this.closed = true;
    this.clip?.stop();
    for (const stream of [this.capture, this.destination?.stream]) {
      stream?.getTracks().forEach(track => track.stop());
    }
    await Promise.allSettled([...this.pending, ...this.rooms.values()].map(room => {
      this.detach(room);
      return room.disconnect();
    }));
    await this.context?.close();
  }
}

function makePerParticipantKeyProvider(livekit) {

  class PerParticipantKeyProvider extends livekit.BaseKeyProvider {
    constructor() {
      // No ratcheting: MSC4143 rotates by distributing whole new keys at new
      // indices. failureTolerance -1 keeps the cryptor trying (a key may
      // simply not have arrived yet). keyringSize 256 makes every index,
      // 0 to 255, usable (spec 038 R38); the wasm guard assumes the same.
      super({ sharedKey: false, ratchetWindowSize: 0, failureTolerance: -1, keyringSize: 256 });
    }

    /** The `FrameKeyRing` shape: raw bytes, participant identity, key index. */
    async setKey(material, participantIdentity, keyIndex) {
      const cryptoKey = await livekit.createKeyMaterialFromBuffer(material.buffer);
      this.onSetEncryptionKey(cryptoKey, participantIdentity, keyIndex);
      return true;
    }
  }
  return new PerParticipantKeyProvider();
}

async function defaultFetchJson(url, body) {
  const response = await fetch(url, {
    method: 'POST', credentials:'omit', redirect:'error',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  return { status: response.status, body: await response.text() };
}

let call;
globalThis.diddyMedia = async (action, data) => {
  const value = JSON.parse(data);
  if (action === "devices") {
    const devices = await navigator.mediaDevices?.enumerateDevices() ?? [];
    return devices.filter(d => d.kind === value && d.deviceId)
      .map(d => [d.deviceId, d.label || d.kind]);
  }
  if (action === "start") {
    if (!navigator.mediaDevices) throw "Calls need HTTPS or localhost";
    await import("./livekit.js");
    call = new BrowserCall(globalThis.LivekitClient, value);
    return call.delegate();
  }
  if (!call) return;
  const room = call.room;
  switch (action) {
    case "publish": return call.publish(value);
    case "config": return call.configure(value);
    case "roster":
      call.members = new Map(Object.entries(value).flatMap(([member, ids]) => ids.map(id => [id, member])));
      return call.mix();
    case "flags": {
      const local = room?.localParticipant;
      return Number(call.denied ?? false) | (call.config.system && local?.getTrackPublication("screen_share_audio")?.track?.mediaStreamTrack?.readyState === "live" ? 2 : 0) |
        (local?.isCameraEnabled ? 4 : 0) | (local?.isScreenShareEnabled ? 8 : 0);
    }
    case "camera": return call.setVideo("cameraRequest", value);
    case "share": return call.setVideo("shareRequest", value);
    case "input": return;
    case "cameraDevice": return room.switchActiveDevice("videoinput", value || "default");
    case "output": return room.switchActiveDevice("audiooutput", value || "default");
    case "stopClip": return call.clip?.stop();
    case "stop": {
      const current = call;
      call = undefined;
      return current.stop();
    }
  }
};
globalThis.diddyLevels = data => {
  if (!call) return;
  call.levels = new Map(JSON.parse(data).map(([member, voice, share]) => [member, [voice,share]]));
  call.mix();
};
globalThis.diddyFrame = (...args) => call?.frame(...args);
globalThis.diddyClip = (samples, gain) => call.play(samples, gain);
globalThis.addEventListener?.("pointerdown", () => {
  if (call?.context?.state === "suspended") void call.context.resume();
  for (const room of call?.rooms.values() ?? []) {
    if (!room.canPlaybackAudio) void room.startAudio();
  }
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
      if (recordings.has(id) && !deliver(data, false)) diddyStopRecording(id);
    };
    node.onprocessorerror = fail;
    context.createMediaStreamSource(stream).connect(node).connect(context.destination);
    await context.resume();
  })().catch(fail);
  return id;
};
globalThis.diddyStopRecording = id => {
  const recording = recordings.get(id);
  if (!recording) return;
  recordings.delete(id);
  recording.node?.port.close();
  recording.stream?.getTracks().forEach(track => track.stop());
  void recording.context.close();
};
