// The Web DAW engine in WebAssembly, for JavaScript: the same Rust engine the server runs,
// compiled with no imports at all (it cannot reach the network, files or the page; it only
// computes on its own memory). Works in a page, a worker, an AudioWorklet and Node.
//
//   const engine = await DawEngine.create(moduleOrBytes, 48000);
//   engine.addFile('audio/kick.wav', bytes);   // each file of engine.missingFiles()
//   engine.load(projectJson);
//   engine.play(true);
//   const block = engine.process(128);         // Float32Array, interleaved stereo

// An AudioWorklet's global scope has neither TextEncoder nor TextDecoder (Chromium's has no
// `performance` either): fall back to a small UTF-8 codec there.
const enc = globalThis.TextEncoder ? new TextEncoder() : { encode: utf8Encode };
const dec = globalThis.TextDecoder ? new TextDecoder() : { decode: utf8Decode };

export function utf8Encode(s) {
  const out = [];
  for (const ch of s) {
    const c = ch.codePointAt(0);
    if (c < 0x80) out.push(c);
    else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 63));
    else if (c < 0x10000) out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    else out.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
  }
  return new Uint8Array(out);
}

export function utf8Decode(b) {
  let s = '';
  for (let i = 0; i < b.length;) {
    const c = b[i++];
    let cp;
    if (c < 0x80) cp = c;
    else if (c < 0xe0) cp = ((c & 31) << 6) | (b[i++] & 63);
    else if (c < 0xf0) cp = ((c & 15) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63);
    else cp = ((c & 7) << 18) | ((b[i++] & 63) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63);
    s += String.fromCodePoint(cp);
  }
  return s;
}

export class DawEngine {
  /** @param {WebAssembly.Module | BufferSource} module  @param {number} sampleRate */
  static async create(module, sampleRate) {
    const m = module instanceof WebAssembly.Module ? module : await WebAssembly.compile(module);
    return new DawEngine(new WebAssembly.Instance(m, {}), sampleRate);
  }

  /** Synchronous, for an AudioWorklet constructor (it may not await). */
  static createSync(module, sampleRate) {
    return new DawEngine(new WebAssembly.Instance(module, {}), sampleRate);
  }

  constructor(instance, sampleRate) {
    this.x = instance.exports;
    this.sampleRate = sampleRate;
    this.s = this.x.daw_new(sampleRate);
  }

  // copy bytes into the module's memory for the duration of `fn(ptr, len)`
  #with(bytes, fn) {
    const len = bytes.length;
    const ptr = this.x.daw_alloc(len);
    new Uint8Array(this.x.memory.buffer, ptr, len).set(bytes);
    try { return fn(ptr, len); } finally { this.x.daw_free(ptr, len); }
  }

  #text() {
    return dec.decode(new Uint8Array(this.x.memory.buffer, this.x.daw_text(this.s), this.x.daw_text_len(this.s)));
  }

  /** Add (or replace) a file of the project, by its path relative to the project folder. */
  addFile(path, bytes) {
    const p = enc.encode(path);
    const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    this.#with(p, (pp, pl) => this.#with(data, (dp, dl) => this.x.daw_add_file(this.s, pp, pl, dp, dl)));
  }

  /** Load a project: its JSON text or object. Throws with the reason if it is not one. */
  load(project) {
    const json = typeof project === 'string' ? project : JSON.stringify(project);
    if (this.#with(enc.encode(json), (p, l) => this.x.daw_load(this.s, p, l)) !== 0) throw new Error(this.#text());
  }

  /** Apply commands (as the server's API takes them); returns their results. All or none. */
  apply(commands) {
    const r = this.#with(enc.encode(JSON.stringify(commands)), (p, l) => this.x.daw_apply(this.s, p, l));
    const t = this.#text();
    if (r !== 0) throw new Error(t);
    return JSON.parse(t);
  }

  /** The loaded project (an object). */
  project() {
    this.x.daw_project(this.s);
    return JSON.parse(this.#text() || 'null');
  }

  /** Paths of the files the loaded project refers to that have not been added. */
  missingFiles() {
    this.x.daw_missing_files(this.s);
    return JSON.parse(this.#text());
  }

  play(on) { this.x.daw_set_playing(this.s, on ? 1 : 0); }
  seek(tick) { this.x.daw_seek(this.s, tick); }
  /** The playhead, in ticks. */
  position() { return this.x.daw_position(this.s); }
  /** Loop ticks [from, to); null stops looping. */
  setLoop(range) { this.x.daw_set_loop(this.s, range ? range[0] : 0, range ? range[1] : 0); }

  note(track, pitch, velocity, on) {
    this.#with(enc.encode(track), (p, l) => this.x.daw_note(this.s, p, l, pitch, velocity, on ? 1 : 0));
  }

  /** Set a device's parameter now, without changing the project (a control being dragged). */
  param(device, name, value) {
    const n = enc.encode(name);
    this.#with(enc.encode(device), (dp, dl) => this.#with(n, (np, nl) => this.x.daw_param(this.s, dp, dl, np, nl, value)));
  }

  /** The next `frames` frames, interleaved stereo; a view valid until the next call. */
  process(frames) {
    const ptr = this.x.daw_process(this.s, frames);
    // reuse the view while it still fits: no garbage per block on the audio thread (a new one
    // only when the module's memory grew, which detaches the old buffer, or the block moved)
    const v = this.view;
    if (!v || v.buffer !== this.x.memory.buffer || v.byteOffset !== ptr || v.length !== frames * 2) {
      this.view = new Float32Array(this.x.memory.buffer, ptr, frames * 2);
    }
    return this.view;
  }

  /** Render with options {from, to (ticks; default the whole song), tail, oversample, tracks,
   *  dry_master} at the engine's rate (a copy, interleaved stereo). */
  renderWith(opts = {}) {
    const n = Number(this.#with(enc.encode(JSON.stringify(opts)), (p, l) => this.x.daw_render_json(this.s, p, l)));
    if (n < 0) throw new Error(this.#text());
    return new Float32Array(this.x.memory.buffer, this.x.daw_out(this.s), n * 2).slice();
  }

  /** Each track's loudest sample since the last call: {track: [left, right]}. */
  meters() {
    this.x.daw_meters(this.s);
    return JSON.parse(this.#text());
  }

  /** Choose the devices to measure: [{id, fft}]. */
  setProbes(list) {
    this.#with(enc.encode(JSON.stringify(list || [])), (p, l) => this.x.daw_set_probes(this.s, p, l));
  }

  /** What the watched devices measured (levels, gain reduction, spectra). */
  probes() {
    this.x.daw_probes(this.s);
    return JSON.parse(this.#text());
  }

  /** Hear a fader or pan being dragged: offsets on what `revision` of the project sets. */
  track(track, revision, volumeDb, pan) {
    this.#with(enc.encode(track), (p, l) => this.x.daw_track(this.s, p, l, revision, volumeDb, pan));
  }

  /** Play only audio handed over with importAudio: never decode, resample or stretch (the
   *  player in the audio thread, which must not stop for seconds to do that). */
  preparedOnly(on) { this.x.daw_prepared_only(this.s, on ? 1 : 0); }
  /** Lighter devices (about half the CPU, a little more aliasing) for machines that cannot keep up. */
  light(on) { this.x.daw_light(this.s, on ? 1 : 0); }

  /** The audio the project plays that this engine lacks: [{path, stretch}]. */
  missingAudio() {
    this.x.daw_missing_audio(this.s);
    return JSON.parse(this.#text());
  }

  /** Everything this engine prepared for its project: [{key, sampleRate, frames}] (frames:
   *  interleaved stereo Float64Array copies, to hand to a player with importAudio). */
  exportAudio() {
    const n = this.x.daw_export_audio(this.s), out = [];
    for (let i = 0; i < n; i++) {
      this.x.daw_audio_key(this.s, i);
      const key = this.#text(), len = this.x.daw_audio_len(this.s, i);
      const frames = new Float64Array(this.x.memory.buffer, this.x.daw_audio_frames(this.s, i), len * 2).slice();
      out.push({ key, sampleRate: this.x.daw_audio_rate(this.s, i), frames });
    }
    return out;
  }

  /** Take prepared audio (as exportAudio gives it). */
  importAudio(key, frames, sampleRate) {
    const bytes = frames.length * 8, ptr = this.x.daw_alloc(bytes);
    new Float64Array(this.x.memory.buffer, ptr, frames.length).set(frames);
    try {
      this.#with(enc.encode(key), (kp, kl) => this.x.daw_import_audio(this.s, kp, kl, ptr, frames.length / 2, sampleRate));
    } finally { this.x.daw_free(ptr, bytes); }
  }

  /** Silence every voice and tail at once. */
  panic() { this.x.daw_panic(this.s); }

  /** Render ticks [from, to) plus `tail` seconds offline (a copy, interleaved stereo). */
  render(from, to, tail = 2, oversample = 1) {
    const n = Number(this.x.daw_render(this.s, from, to, tail, oversample));
    if (n < 0) throw new Error(this.#text());
    return new Float32Array(this.x.memory.buffer, this.x.daw_out(this.s), n * 2).slice();
  }

  /** Start a private audition of the loaded project (the Full mix): request
   *  {revision, mode: 'pcm'|'peaks'|'sources', from?, to?, solo?, variation?} in beats. Returns
   *  {frames} (then read blocks with monitorNext), or {sources: {track: [0..255]}}. Throws with
   *  the reason when the request does not fit the project. */
  monitorStart(request) {
    const n = Number(this.#with(enc.encode(JSON.stringify(request)), (p, l) => this.x.daw_monitor_start(this.s, p, l)));
    if (n === -1) throw new Error(this.#text());
    if (n === -2) return { sources: JSON.parse(this.#text()) };
    return { frames: n };
  }

  /** The audition's next block (interleaved stereo, a view valid until the next call; it can be
   *  empty while warming up), or null when it is complete. */
  monitorNext() {
    const n = Number(this.x.daw_monitor_next(this.s));
    if (n < 0) return null;
    return new Float32Array(this.x.memory.buffer, this.x.daw_out(this.s), n * 2);
  }

  free() { if (this.s) { this.x.daw_drop(this.s); this.s = 0; } }
}
