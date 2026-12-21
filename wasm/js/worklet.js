// The Web DAW's player: the whole engine, in the browser's audio thread. The song plays here,
// from the project and its files, as do notes played live and controls being dragged; the server
// only keeps the project and tells every listener when the transport moves.
//
//   await ctx.audioWorklet.addModule('/engine/worklet.js');
//   const node = new AudioWorkletNode(ctx, 'daw-engine', { numberOfInputs: 0, outputChannelCount: [2],
//     processorOptions: { module, project } });   // module: a compiled WebAssembly.Module
//
// With processorOptions.preparedAudio it never decodes audio itself (seconds of work that would
// stop playback): it asks for what it lacks with {type:'need-audio', items:[{path, stretch}]} and
// takes {type:'audio', entries:[{key, sampleRate, frames}]} prepared by /engine/audio-worker.js.
//
// With processorOptions.light (or a {type:'light', on} message) it uses lighter devices: about
// half the CPU for a little more aliasing, for a phone or any machine that cannot keep up.
//
// Messages to it: {type:'load', project} (JSON text), {type:'file', path, bytes},
// {type:'play', on}, {type:'seek', tick}, {type:'loop', range}, {type:'note', track, pitch,
// velocity, on}, {type:'param', device, name, value}, {type:'track', track, revision, volume_db,
// pan}, {type:'probes', devices}, {type:'panic'}, {type:'light', on}, {type:'stats'}.
// From it: {type:'pos', tick, playing, time} about every 10 ms (time: the context's clock when
// that block plays), {type:'meters', meters} and {type:'probe', devices} about 25 times a second,
// {type:'missing', files} after a load (files the project refers to that it has not been given),
// {type:'stats', ...} when asked, {type:'error', message}.
import { DawEngine } from './engine.js';

class DawProcessor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const o = options.processorOptions || {};
    this.engine = DawEngine.createSync(o.module, sampleRate);
    // the page prepares audio in a worker and hands it over: never decode here
    this.prepared = !!o.preparedAudio;
    if (this.prepared) this.engine.preparedOnly(true);
    if (o.light) this.engine.light(true);
    for (const [path, bytes] of Object.entries(o.files ?? {})) this.engine.addFile(path, bytes);
    if (o.project) this.load(o.project);
    // the first blocks pay for one-time set-up (tables, the JIT warming up): spend that here,
    // while stopped, rather than in a block that has to reach the speakers on time
    for (let i = 0; i < 8; i++) this.engine.process(128);
    if (o.playing) this.engine.play(true);
    this.playing = !!o.playing;
    this.blocks = 0; this.probing = false;
    this.port.onmessage = (e) => this.message(e.data);
  }

  load(project) {
    this.engine.load(project);
    this.askForAudio();
  }

  /** Tell the page which audio the project needs and this engine lacks. */
  askForAudio() {
    if (this.prepared) {
      const items = this.engine.missingAudio();
      if (items.length) this.port.postMessage({ type: 'need-audio', items });
    } else {
      const missing = this.engine.missingFiles();
      if (missing.length) this.port.postMessage({ type: 'missing', files: missing });
    }
  }

  message(m) {
    const e = this.engine;
    try {
      switch (m.type) {
        case 'load': this.load(m.project); break;
        case 'file': e.addFile(m.path, m.bytes); break;
        case 'audio': for (const a of m.entries) e.importAudio(a.key, a.frames, a.sampleRate); break;
        case 'play': e.play(m.on); this.playing = !!m.on; this.report(); break;
        case 'seek': e.seek(m.tick); this.report(); break;
        case 'loop': e.setLoop(m.range); break;
        case 'note': e.note(m.track, m.pitch, m.velocity ?? 100, m.on ?? true); break;
        case 'param': e.param(m.device, m.name, m.value); break;
        case 'track': e.track(m.track, m.revision, m.volume_db ?? 0, m.pan ?? 0); break;
        case 'probes': e.setProbes(m.devices); this.probing = !!m.devices?.length; break;
        case 'panic': e.panic(); break;
        case 'light': e.light(m.on); break;
        case 'stats': this.port.postMessage({ type: 'stats', blocks: this.blocks, position: e.position(), playing: this.playing }); break;
      }
    } catch (err) {
      this.port.postMessage({ type: 'error', message: String(err?.message ?? err) });
    }
  }

  /** Where the playhead is: the block about to play starts at this tick at `time`. */
  report() { this.port.postMessage({ type: 'pos', tick: this.engine.position(), playing: this.playing, time: currentTime }); }

  process(_inputs, outputs) {
    const out = outputs[0];
    const n = out[0].length;
    if (this.blocks % 4 === 0) this.report();
    const x = this.engine.process(n);
    const l = out[0], r = out[1] ?? out[0];
    for (let i = 0; i < n; i++) { l[i] = x[2 * i]; r[i] = x[2 * i + 1]; }
    this.blocks++;
    if (this.blocks % 15 === 0) {
      const meters = this.engine.meters();
      for (const k in meters) { this.port.postMessage({ type: 'meters', meters }); break; }
      if (this.probing) { const devices = this.engine.probes(); if (devices.length) this.port.postMessage({ type: 'probe', devices }); }
    }
    return true;
  }
}

registerProcessor('daw-engine', DawProcessor);
