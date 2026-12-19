// The microphone recorder: hands captured blocks to the page, which saves them as a WAV take.
// (The song is played by the engine, /engine/worklet.js.)
// Captures the microphone as float PCM and hands it to the page in ~85 ms batches.
class Recorder extends AudioWorkletProcessor {
  constructor() {
    super();
    this.size = 4096;
    this.bufs = [new Float32Array(this.size), new Float32Array(this.size)];
    this.fill = 0;
    this.channels = 1;
  }
  process(inputs) {
    const inp = inputs[0];
    if (!inp || !inp[0] || !inp[0].length) return true;
    this.channels = Math.min(2, inp.length);
    const n = inp[0].length;
    for (let c = 0; c < this.channels; c++) this.bufs[c].set(inp[c], this.fill);
    this.fill += n;
    if (this.fill + n > this.size) {
      this.port.postMessage(this.bufs.slice(0, this.channels).map((b) => b.slice(0, this.fill)));
      this.fill = 0;
    }
    return true;
  }
}
registerProcessor('recorder', Recorder);
