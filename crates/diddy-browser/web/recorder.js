// Batch ten render quanta per message instead of crossing into Wasm 375 times/s.
class Recorder extends AudioWorkletProcessor {
  samples = new Float32Array(1280);
  offset = 0;
  process([channels]) {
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
