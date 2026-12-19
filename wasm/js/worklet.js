// An AudioWorklet that plays a project with the WebAssembly engine, in the audio thread.
//
//   await ctx.audioWorklet.addModule('/wasm/worklet.js');
//   const node = new AudioWorkletNode(ctx, 'daw-engine', { outputChannelCount: [2],
//     processorOptions: { module, project, files: { 'audio/a.wav': bytes }, playing: true } });
//
// `module` is a compiled WebAssembly.Module (it can be sent to the worklet; compile it once in
// the page). The node takes messages: {type:'load', project}, {type:'file', path, bytes},
// {type:'play', on}, {type:'seek', tick}, {type:'loop', range}, {type:'note', track, pitch,
// velocity, on}, {type:'param', device, name, value}. It posts {type:'stats', blocks, busy,
// max, position} when asked with {type:'stats'}: blocks processed, seconds spent in the engine
// and the longest block (measured only where the worklet has a clock).
import { DawEngine } from './engine.js';

class DawProcessor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const o = options.processorOptions;
    this.engine = DawEngine.createSync(o.module, sampleRate);
    for (const [path, bytes] of Object.entries(o.files ?? {})) this.engine.addFile(path, bytes);
    if (o.project) this.engine.load(o.project);
    // the first blocks pay for one-time set-up (tables, the JIT warming up): spend that here,
    // while stopped, rather than in a block that has to reach the speakers on time
    for (let i = 0; i < 8; i++) this.engine.process(128);
    if (o.playing) this.engine.play(true);
    this.blocks = 0; this.busy = 0; this.max = 0;
    const clock = globalThis.performance;
    this.now = clock ? () => clock.now() / 1000 : null;
    this.port.onmessage = (e) => this.message(e.data);
  }

  message(m) {
    const e = this.engine;
    try {
      switch (m.type) {
        case 'load': e.load(m.project); break;
        case 'file': e.addFile(m.path, m.bytes); break;
        case 'play': e.play(m.on); break;
        case 'seek': e.seek(m.tick); break;
        case 'loop': e.setLoop(m.range); break;
        case 'note': e.note(m.track, m.pitch, m.velocity ?? 100, m.on ?? true); break;
        case 'param': e.param(m.device, m.name, m.value); break;
        case 'stats': this.port.postMessage({ type: 'stats', blocks: this.blocks, busy: this.busy, max: this.max, position: e.position() }); break;
      }
    } catch (err) {
      this.port.postMessage({ type: 'error', message: String(err?.message ?? err) });
    }
  }

  process(_inputs, outputs) {
    const out = outputs[0];
    const n = out[0].length;
    const t0 = this.now?.();
    const x = this.engine.process(n);
    const l = out[0], r = out[1] ?? out[0];
    for (let i = 0; i < n; i++) { l[i] = x[2 * i]; r[i] = x[2 * i + 1]; }
    if (t0 !== undefined) { const d = this.now() - t0; this.busy += d; if (d > this.max) this.max = d; }
    this.blocks++;
    return true;
  }
}

registerProcessor('daw-engine', DawProcessor);
