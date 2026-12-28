// The connections of a call to its media servers, over livekit-client. The rules are in Rust
// (crates/diddy-call/src/browser_rules.rs): what is here does what it is told and says what it
// sees. Reports are plain objects with a `type`.

// How often to try to connect before giving up, unless the server says no.
const ATTEMPTS = 3;
const BETWEEN_ATTEMPTS = 1000;
// How long the worker that encrypts may take to answer.
const WORKER_WITHIN = 10000;
const CHECK_EVERY = 2000;

const sleep = time => new Promise(resolve => setTimeout(resolve, time));

function within(promise, time, what) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`${what} takes too long`)), time);
  });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

// For the log: one line, and never the token that is part of an address.
export function short(error) {
  const [line] = String(error?.message ?? error).split("\n");
  return line.replace(/access_token=[^&\s]*/g, "access_token=…").slice(0, 200);
}

// Whom a token is for. The signature is the server's business.
export function subject(jwt) {
  try {
    const claims = jwt.split(".")[1].replaceAll("-", "+").replaceAll("_", "/");
    const bytes = Uint8Array.from(atob(claims), char => char.charCodeAt(0));
    return JSON.parse(new TextDecoder().decode(bytes)).sub;
  } catch {
    return undefined;
  }
}

// The media keys of a call, for all its connections.
//
// livekit-client encrypts with whatever key of ours it was given last, while the others need a
// moment to get a new one. So ours wait here until they are used; everybody else's go out at once.
export class Keys {
  known = new Map(); // By identity, and then by index.
  ours = new Map(); // The index in use, by identity. Undefined until the first one is.
  providers = new Set();
  done = Promise.resolve();

  constructor(sdk) {
    this.sdk = sdk;
  }

  // Everything happens in the order it was asked for, although keys take a moment to import.
  next(step) {
    return this.done = this.done.then(step).catch(error => {
      console.warn("A media key was not taken:", short(error));
    });
  }

  own(identity) {
    if (identity && !this.ours.has(identity)) this.ours.set(identity, undefined);
  }

  set(identity, index, bytes) {
    // A copy: the bytes are in Rust's memory, which goes on without us.
    const importing = this.sdk.createKeyMaterialFromBuffer(bytes.slice().buffer);
    importing.catch(() => {}); // Said below.
    return this.next(async () => {
      const key = await importing;
      if (!this.known.has(identity)) this.known.set(identity, new Map());
      this.known.get(identity).set(index, key);
      if (!this.ours.has(identity) || this.ours.get(identity) === index) this.hand(identity, index);
    });
  }

  use(identity, index) {
    return this.next(() => {
      this.ours.set(identity, index);
      this.hand(identity, index);
    });
  }

  hand(identity, index) {
    const key = this.known.get(identity)?.get(index);
    if (!key) return;
    const current = this.ours.get(identity) === index;
    const info = {key, participantIdentity:identity, keyIndex:index};
    for (const provider of this.providers) {
      provider.emit(this.sdk.KeyProviderEvent.SetKey, info, current);
    }
  }

  // What a connection that comes up is given. Of ours only the one in use: livekit-client would
  // go back to an older one if somebody else's newest key had the same index.
  handed() {
    const all = [];
    for (const [identity, keys] of this.known) {
      for (const [index, key] of keys) {
        if (this.ours.has(identity) && this.ours.get(identity) !== index) continue;
        all.push({key, participantIdentity:identity, keyIndex:index});
      }
    }
    return all;
  }

  // For one connection. `identity`: ours there.
  provider(identity) {
    const keys = this;
    const Provider = class extends this.sdk.BaseKeyProvider {
      getKeys() { return keys.handed(); }
      getLatestManuallySetKeyIndex() { return keys.ours.get(identity()) ?? -1; }
    };
    // PROTOCOL.md 3.6. Keys are replaced and never ratcheted, and a frame that cannot be decrypted
    // says nothing about the next one.
    const provider = new Provider({ratchetWindowSize:0, keyringSize:256, failureTolerance:-1});
    this.providers.add(provider);
    return provider;
  }

  forget(provider) {
    this.providers.delete(provider);
    provider?.removeAllListeners();
  }
}

// livekit-client lets the media of somebody through as it is once one of their streams is not
// encrypted, and ours until it has heard that we encrypt. In an encrypted call nobody's is.
export function insist(worker) {
  const post = worker.postMessage.bind(worker);
  worker.postMessage = (message, transfer) => {
    if (message?.kind === "enable") message = {...message, data:{...message.data, enabled:true}};
    return transfer ? post(message, transfer) : post(message);
  };
  return worker;
}

const KINDS = {microphone:"audio", camera:"video", screen_share:"video", screen_share_audio:"audio"};
// Undefined for what is not part of a call, or says to be something it is not.
export const kindOf = publication =>
  KINDS[publication.source] === publication.kind ? publication.source : undefined;

// How many frames of a stream could be decoded, of which there are none while it does not decrypt.
export function decoded(stats) {
  let count = 0;
  stats?.forEach(stat => {
    if (stat.type !== "inbound-rtp") return;
    count += stat.framesDecoded ?? (stat.totalSamplesReceived ?? 0) - (stat.concealedSamples ?? 0);
  });
  return count;
}

// The way to the server and back in milliseconds, of the path in use or else of what we send.
export function roundTrip(stats) {
  let path, sent;
  stats?.forEach(stat => {
    if (stat.type === "candidate-pair" && stat.nominated && stat.state === "succeeded") {
      path = stat.currentRoundTripTime || path;
    } else if (stat.type === "remote-inbound-rtp") {
      sent = stat.roundTripTime || sent;
    }
  });
  const seconds = path ?? sent;
  return seconds && Math.round(seconds * 1000);
}

export class Link {
  up = false;
  over = false;
  wanted = new Map(); // What to receive, by the server's name for the stream.
  played = new Map(); // The streams that are attached, with how much of them was decoded.
  problems = new Map(); // By identity: why nothing decrypts, or null once it does.
  failed = new Set(); // Whose frames did not decrypt since the last check.

  // `call` has the keys, plays streams and takes reports.
  constructor(id, encrypted, call) {
    this.id = id;
    this.encrypted = encrypted;
    this.call = call;
    this.sdk = call.sdk;
  }

  tell(type, more) {
    if (!this.over) this.call.report({type, link:this.id, ...more});
  }

  async connect(url, jwt) {
    try {
      if (this.encrypted) await this.encrypt(jwt);
      else this.room = new this.sdk.Room(this.options());
    } catch (error) {
      this.tell("cannotEncrypt", {why:short(error)});
      return this.end(true, "this browser cannot encrypt calls");
    }
    if (this.over) return;
    this.listen();
    for (let attempt = 1; !this.over; attempt++) {
      try {
        return await this.room.connect(url, jwt, {autoSubscribe:false, maxRetries:0});
      } catch (error) {
        if (this.over) return;
        const reasons = this.sdk.ConnectionErrorReason;
        const refused = [reasons.NotAllowed, reasons.ServiceNotFound].includes(error?.reason);
        if (refused || attempt === ATTEMPTS) return this.end(refused, short(error));
      }
      await sleep(BETWEEN_ATTEMPTS);
    }
  }

  options(e2ee) {
    return {
      // Only the sizes that somebody receives are encoded.
      dynacast:true, adaptiveStream:false, webAudioMix:false,
      // Everything we publish is a copy, see `publish`.
      stopLocalTrackOnUnpublish:true,
      ...(e2ee && {e2ee}),
    };
  }

  async encrypt(jwt) {
    if (typeof Worker === "undefined" || !this.sdk.isE2EESupported()) {
      throw new Error("no worker or no access to encoded frames");
    }
    const {keys} = this.call;
    // Others find us by the name in the token, and our keys come under it.
    keys.own(subject(jwt));
    const worker = this.worker = insist(new Worker(new URL("./livekit-worker.js", import.meta.url)));
    const alive = new Promise((resolve, reject) => {
      worker.addEventListener("message", resolve, {once:true});
      worker.addEventListener("error", () => reject(new Error("the worker failed")), {once:true});
    });
    this.provider = keys.provider(() => this.room?.localParticipant.identity);
    // Not its newer option `encryption`: that one forgets that older Safaris cannot encrypt
    // a camera in several sizes.
    this.room = new this.sdk.Room(this.options({keyProvider:this.provider, worker}));
    this.secured = new Promise(resolve => {
      this.room.on(this.sdk.RoomEvent.ParticipantEncryptionStatusChanged, (on, who) => {
        if (on && who?.isLocal) resolve();
      });
    });
    await within(alive, WORKER_WITHIN, "starting the worker");
    if (!this.over) await this.room.setE2EEEnabled(true);
  }

  listen() {
    const {RoomEvent, DisconnectReason} = this.sdk;
    const {room} = this;
    room.on(RoomEvent.Connected, () => {
      this.up = true;
      const me = room.localParticipant;
      if (this.encrypted) this.call.keys.own(me.identity);
      this.tell("connected", {identity:me.identity, canPublish:me.permissions?.canPublish ?? true});
      this.update();
      if (this.encrypted) this.timer = setInterval(() => void this.check(), CHECK_EVERY);
      this.call.linkUp();
    });
    for (const event of [RoomEvent.Reconnecting, RoomEvent.SignalReconnecting]) {
      room.on(event, () => this.up && this.tell("reconnecting"));
    }
    room.on(RoomEvent.Reconnected, () => {
      this.update();
      this.tell("reconnected");
    });
    room.on(RoomEvent.Disconnected, reason => {
      // While it is not up, `connect` hears of it.
      if (!this.up) return;
      const turnedAway = [DisconnectReason.DUPLICATE_IDENTITY, DisconnectReason.PARTICIPANT_REMOVED,
        DisconnectReason.JOIN_FAILURE, DisconnectReason.USER_REJECTED].includes(reason);
      this.end(turnedAway, DisconnectReason[reason] ?? "the connection ended");
    });
    room.on(RoomEvent.TrackSubscribed, (track, publication, participant) => {
      this.play(track, publication, participant);
      this.changed();
    });
    room.on(RoomEvent.TrackUnsubscribed, track => {
      this.drop(track);
      this.changed();
    });
    room.on(RoomEvent.TrackSubscriptionFailed, (sid, participant) => {
      // To be asked for again.
      participant.trackPublications.get(sid)?.setSubscribed(false);
      setTimeout(() => this.changed(), BETWEEN_ATTEMPTS);
    });
    for (const event of ["ParticipantConnected", "ParticipantDisconnected", "TrackPublished",
      "TrackUnpublished", "TrackMuted", "TrackUnmuted"]) {
      room.on(RoomEvent[event], () => this.changed());
    }
    room.on(RoomEvent.ActiveSpeakersChanged, () => {
      const people = [room.localParticipant, ...room.remoteParticipants.values()];
      this.tell("speaking", {everybody:people.map(it =>
        [it.identity, it.isSpeaking, Number.isFinite(it.audioLevel) ? it.audioLevel : 0])});
    });
    room.on(RoomEvent.EncryptionError, (error, participant) => this.notDecrypted(error, participant));
  }

  play(track, publication, participant) {
    const kind = kindOf(publication);
    if (this.over || !kind || !this.mayReceive(publication)) return;
    this.played.set(track, {sid:publication.trackSid, identity:participant.identity, decoded:0});
    this.call.player.attach(track, participant.identity, kind);
  }

  drop(track) {
    if (this.played.delete(track)) this.call.player.detach(track);
  }

  // What is not encrypted would play as if nothing were wrong, and the other way round be noise.
  mayReceive(publication) {
    return Boolean(publication.isEncrypted) === this.encrypted;
  }

  // Events come after the fact and in groups, so they only say that something is different.
  changed() {
    if (this.pending) return;
    this.pending = true;
    queueMicrotask(() => {
      this.pending = false;
      this.update();
    });
  }

  update() {
    if (!this.up || this.over) return;
    const people = [];
    for (const [identity, participant] of this.room.remoteParticipants) {
      const streams = [];
      for (const publication of participant.trackPublications.values()) {
        this.ask(publication);
        const kind = kindOf(publication);
        if (kind) {
          streams.push([kind, publication.trackSid, publication.isMuted,
            Boolean(publication.isEncrypted)]);
        }
      }
      people.push([identity, streams]);
    }
    this.tell("room", {people});
  }

  receive(sid, wanted) {
    if (wanted) this.wanted.set(sid, wanted);
    else this.wanted.delete(sid);
    for (const participant of this.room?.remoteParticipants.values() ?? []) {
      const publication = participant.trackPublications.get(sid);
      if (publication) this.ask(publication);
    }
  }

  // Safe to repeat. A connection that was lost comes back with nothing subscribed.
  ask(publication) {
    const wanted = this.mayReceive(publication) ? this.wanted.get(publication.trackSid) : undefined;
    if (publication.isDesired !== Boolean(wanted)) publication.setSubscribed(Boolean(wanted));
    if (!wanted) {
      if (publication.track) this.drop(publication.track);
      return;
    }
    publication.setEnabled(wanted.enabled);
    // livekit-client forgets a size that is asked for before the stream is here.
    if (publication.track && wanted.size) {
      const [width, height] = wanted.size;
      publication.setVideoDimensions({width, height});
    }
  }

  notDecrypted(error, participant) {
    const problem = /^(MissingKey|InvalidKey)/.exec(error?.message)?.[1];
    if (!problem || !participant || participant.isLocal) {
      // Our own frames are dropped then, and not sent in the clear.
      console.warn("Encrypting a call:", short(error));
      return;
    }
    this.failed.add(participant.identity);
    this.decrypting(participant.identity, problem);
  }

  decrypting(identity, problem) {
    if (this.problems.get(identity) === problem) return;
    this.problems.set(identity, problem);
    this.tell("decrypting", {identity, problem});
  }

  // livekit-client says when frames do not decrypt, and not when they do again.
  async check() {
    const failed = this.failed;
    this.failed = new Set();
    for (const [track, stream] of this.played) {
      if (this.problems.get(stream.identity) === null) continue;
      const count = decoded(await track.getRTCStatsReport().catch(() => undefined));
      if (this.over || !this.played.has(track)) continue;
      const more = count > stream.decoded;
      stream.decoded = count;
      if (more && !failed.has(stream.identity) && !this.failed.has(stream.identity)) {
        this.decrypting(stream.identity, null);
      }
    }
  }

  // The caller keeps `track`: what is published is a copy, as livekit-client ends its tracks
  // together with the connection.
  async publish(track, options, muted) {
    if (this.encrypted) {
      // Until livekit-client's worker says that it encrypts for us, frames would go out in the clear.
      await within(this.secured, WORKER_WITHIN, "encryption");
      await this.call.keys.done;
    }
    if (this.over) throw new Error("the connection is gone");
    const copy = track.clone();
    copy.contentHint = track.contentHint;
    try {
      const {LocalAudioTrack, LocalVideoTrack} = this.sdk;
      const local = new (track.kind === "audio" ? LocalAudioTrack : LocalVideoTrack)(copy, undefined, true);
      if (muted) await local.mute();
      return await this.room.localParticipant.publishTrack(local, options);
    } catch (error) {
      copy.stop();
      throw error;
    }
  }

  async unpublish(publication) {
    const track = publication.track;
    if (!track) return;
    track.mediaStreamTrack?.stop();
    if (!this.over) {
      await this.room.localParticipant.unpublishTrack(track, true).catch(error => {
        console.debug("Unpublishing failed:", short(error));
      });
    }
  }

  // It ended by itself.
  end(refused, why) {
    if (this.over) return;
    this.tell("closed", {refused, why});
    void this.close();
  }

  // Nothing is reported or played from now on.
  close() {
    this.over = true;
    this.up = false;
    clearInterval(this.timer);
    for (const track of this.played.keys()) this.call.player.detach(track);
    this.played.clear();
    if (this.provider) this.call.keys.forget(this.provider);
    // Does nothing where it is closed already, and gives up on a connection that is being made.
    return this.closing ??= Promise.resolve(this.room?.disconnect())
      .catch(error => console.debug("Disconnecting failed:", short(error)))
      .finally(() => {
        this.room?.removeAllListeners();
        this.worker?.terminate();
      });
  }
}
