// What we send in a call. A stream outlives the connection it goes over: whichever one we are to
// publish on next gets it as well.

import {short} from "./links.js";

const TRY_AGAIN = 2000;

export class Sending {
  streams = new Map(); // What we want to send, by kind.
  sent = new Map(); // What goes out: the stream, its connection and livekit-client's publication.
  link = undefined;
  closed = false;

  // Resolves once it is published. Between two connections that is later, and not waited for.
  async put(kind, track, options, muted = false) {
    const stream = {track, options, muted};
    this.streams.set(kind, stream);
    const failed = await this.sync();
    if (failed.has(stream)) {
      if (this.streams.get(kind) === stream) this.streams.delete(kind);
      throw failed.get(stream);
    }
  }

  async remove(kind) {
    if (this.streams.delete(kind)) await this.sync();
  }

  // Does not wait its turn, as nobody may hear us from now on.
  mute(kind, muted) {
    const stream = this.streams.get(kind);
    if (!stream || stream.muted === muted) return;
    stream.muted = muted;
    this.apply(this.sent.get(kind));
  }

  apply(sent) {
    if (!sent || sent.publication.isMuted === sent.stream.muted) return;
    const done = sent.stream.muted ? sent.publication.mute() : sent.publication.unmute();
    done.catch(error => console.debug("Muting failed:", short(error)));
  }

  async publishOn(link) {
    this.link = link;
    const failed = await this.sync();
    for (const stream of this.streams.values()) {
      if (failed.has(stream)) throw failed.get(stream);
    }
  }

  // One at a time. Who asks meanwhile gets the result of one more round.
  sync() {
    if (this.waiting) return this.waiting;
    const before = this.running ?? Promise.resolve();
    const round = this.waiting = before.then(() => {
      this.waiting = undefined;
      return this.round();
    });
    return this.running = round;
  }

  async round() {
    const failed = new Map();
    clearTimeout(this.timer);
    for (const kind of new Set([...this.sent.keys(), ...this.streams.keys()])) {
      const {link} = this;
      const stream = this.streams.get(kind);
      const old = this.sent.get(kind);
      if (old?.stream === stream && old?.link === link) continue;
      if (old) {
        this.sent.delete(kind);
        await old.link.unpublish(old.publication);
      }
      if (this.closed || !stream || !link?.up) continue;
      try {
        const publication = await link.publish(stream.track, stream.options, stream.muted);
        // Another round follows if it is not wanted any more, and takes it back.
        this.sent.set(kind, {stream, link, publication});
        this.apply(this.sent.get(kind));
      } catch (error) {
        console.warn(`Publishing ${kind} failed:`, short(error));
        failed.set(stream, error);
      }
    }
    if (failed.size && !this.closed) this.timer = setTimeout(() => void this.sync(), TRY_AGAIN);
    return failed;
  }

  close() {
    this.closed = true;
    clearTimeout(this.timer);
    this.streams.clear();
    return this.sync();
  }
}
