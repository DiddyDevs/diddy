// [removed: tainted lines]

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

// [removed: tainted lines]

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
