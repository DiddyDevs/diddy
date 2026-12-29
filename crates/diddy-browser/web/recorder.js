// Batch ten render quanta per message instead of crossing into Wasm 375 times/s.
class Recorder extends AudioWorkletProcessor {
  samples = new Float32Array(1280);
  offset = 0;
  constructor() {
    super();
    this.port.onmessage = () => {
      this.finished = true;
      if (this.offset) this.port.postMessage(this.samples.slice(0, this.offset));
      // Ordered after every batch, including one already in transit.
      this.port.postMessage(null);
    };
  }
  process([channels]) {
    if (this.finished) return false;
    const mono = channels[0];
    if (!mono) return true;
    for (const sample of mono) {
      this.samples[this.offset++] = sample;
      if (this.offset === this.samples.length) {
        this.port.postMessage(this.samples);
        this.offset = 0;
      }
    }
    return true;
  }
}
registerProcessor("diddy-recorder", Recorder);
