// Shared by the engine tests: the built module, WAV files, the native renderer, comparisons.
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DawEngine } from '../js/engine.js';

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
export const WASM = process.env.DAW_WASM ?? join(ROOT, 'target/wasm32-unknown-unknown/release/daw_wasm.wasm');
export const DAW = process.env.DAW_BIN ?? join(ROOT, 'target/release/daw');
export const SR = 48000;
/** The demo song (built-in devices, no audio files), kept with the tests: projects/ is not in git. */
export const DEMO = join(ROOT, 'wasm/test/fixtures/neon-drive');

let compiled;
export async function module() {
  compiled ??= await WebAssembly.compile(readFileSync(WASM));
  return compiled;
}
export async function engine(sr = SR) {
  return DawEngine.create(await module(), sr);
}

export function tmp(name) {
  return mkdtempSync(join(tmpdir(), `daw-wasm-${name}-`));
}

/** A 32-bit float WAV of interleaved stereo (or mono) samples. */
export function wav(samples, sr = SR, channels = 2) {
  const data = Buffer.alloc(samples.length * 4);
  samples.forEach((v, i) => data.writeFloatLE(v, i * 4));
  const h = Buffer.alloc(44);
  h.write('RIFF', 0); h.writeUInt32LE(36 + data.length, 4); h.write('WAVE', 8);
  h.write('fmt ', 12); h.writeUInt32LE(16, 16); h.writeUInt16LE(3, 20); h.writeUInt16LE(channels, 22);
  h.writeUInt32LE(sr, 24); h.writeUInt32LE(sr * channels * 4, 28); h.writeUInt16LE(channels * 4, 32); h.writeUInt16LE(32, 34);
  h.write('data', 36); h.writeUInt32LE(data.length, 40);
  return new Uint8Array(Buffer.concat([h, data]));
}

/** The interleaved stereo samples of a 32-bit float WAV (as `daw render --bits 32` writes). */
export function readWav(bytes) {
  const b = Buffer.from(bytes);
  let at = 12, fmt, data;
  while (at + 8 <= b.length) {
    const id = b.toString('latin1', at, at + 4), size = b.readUInt32LE(at + 4);
    if (id === 'fmt ') fmt = { tag: b.readUInt16LE(at + 8), channels: b.readUInt16LE(at + 10), sr: b.readUInt32LE(at + 12), bits: b.readUInt16LE(at + 22) };
    if (id === 'data') data = b.subarray(at + 8, at + 8 + size);
    at += 8 + size + (size & 1);
  }
  if (!fmt || fmt.tag !== 3 || fmt.bits !== 32 || fmt.channels !== 2) throw new Error(`expected stereo float WAV, got ${JSON.stringify(fmt)}`);
  const out = new Float32Array(data.length / 4);
  for (let i = 0; i < out.length; i++) out[i] = data.readFloatLE(i * 4);
  return { samples: out, sr: fmt.sr };
}

/** Render a project folder with the native `daw render`. */
export function renderNative(dir, { oversample = 1, threads } = {}) {
  const out = join(tmp('native'), 'out.wav');
  const env = { ...process.env, ...(threads ? { RAYON_NUM_THREADS: String(threads) } : {}) };
  const t0 = process.hrtime.bigint();
  execFileSync(DAW, ['render', '--project', dir, '--out', out, '--oversample', String(oversample), '--bits', '32'], { env, stdio: 'pipe' });
  const secs = Number(process.hrtime.bigint() - t0) / 1e9;
  return { ...readWav(readFileSync(out)), secs };
}

/** Write a project folder: project.json and its files. */
export function writeProject(dir, project, files = {}) {
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'project.json'), JSON.stringify(project, null, 1));
  for (const [path, bytes] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), bytes);
  }
}

/** The range `daw render` covers by default: the song's length or its last clip's end. */
export function songEnd(project) {
  const clips = project.tracks.flatMap((t) => t.clips);
  return Math.max(project.length, ...clips.map((c) => c.start + c.length));
}

export function peak(x) {
  let m = 0;
  for (const v of x) m = Math.max(m, Math.abs(v));
  return m;
}

export function rms(x) {
  let s = 0;
  for (const v of x) s += v * v;
  return Math.sqrt(s / Math.max(1, x.length));
}

export const db = (v) => (v > 0 ? 20 * Math.log10(v) : -Infinity);

/** How far apart two renders are: the largest sample difference, in dB below full scale. */
export function compare(a, b) {
  let maxDiff = 0, at = -1, identical = 0;
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const d = Math.abs(a[i] - b[i]);
    if (d === 0) identical++;
    if (d > maxDiff) { maxDiff = d; at = i; }
  }
  return { lengths: [a.length, b.length], maxDiff, maxDiffDb: db(maxDiff), at, identical: identical / Math.max(1, n), peak: peak(a) };
}

// --------------------------------------------------------------------- test material

/** A plucked, decaying tone: something with pitch and an envelope, for clips and samplers. */
export function pluck(freq, secs, sr = SR, channels = 2) {
  const n = Math.round(secs * sr), out = new Float32Array(n * channels);
  for (let i = 0; i < n; i++) {
    const t = i / sr, env = Math.exp(-4 * t) * Math.min(1, t * 400);
    const v = 0.5 * env * (Math.sin(2 * Math.PI * freq * t) + 0.3 * Math.sin(4 * Math.PI * freq * t + 0.5));
    for (let c = 0; c < channels; c++) out[i * channels + c] = c === 1 ? v * 0.9 : v;
  }
  return out;
}

/** A short noisy hit (deterministic). */
export function hit(secs, sr = SR) {
  const n = Math.round(secs * sr), out = new Float32Array(n * 2);
  let x = 12345;
  for (let i = 0; i < n; i++) {
    x = (x * 1103515245 + 12345) >>> 0;
    const v = ((x / 2 ** 32) * 2 - 1) * Math.exp(-30 * i / sr) * 0.8;
    out[2 * i] = v; out[2 * i + 1] = -v;
  }
  return out;
}

/** Files and commands for a project that uses every built-in device and every kind of
 *  source: synth and drums with notes and patterns, a sampler with one sample and one with
 *  zones, audio clips (offset, fades, transpose, stretch, gain), buses, sends, a sidechained
 *  compressor, automation of volume, pan and a device param, and a master chain. */
export function everything() {
  const files = {
    'audio/loop.wav': wav(pluck(220, 2.5)),
    'audio/hit.wav': wav(hit(0.4)),
    'audio/mono.wav': wav(pluck(330, 1.5, 44100, 1), 44100, 1),
    'samples/keys/C3.wav': wav(pluck(130.81, 1.2)),
    'samples/keys/C4.wav': wav(pluck(261.63, 1.2)),
    'samples/one.wav': wav(pluck(440, 1)),
  };
  const commands = [
    { cmd: 'set_project', name: 'Everything', tempo: 124 },
    { cmd: 'add_track', name: 'Drums', instrument: 'drums' },
    { cmd: 'add_clip', track: 'drums', start: '1.1.0', length: '4b', loop: '1b', pattern: { kick: 'x...x...x...x...', snare: '....x.......x...', hat: '..x...x...x.x.xX' } },
    { cmd: 'add_track', name: 'Bass', instrument: 'synth', params: { cutoff: 900 } },
    { cmd: 'add_clip', track: 'bass', start: '1.1.0', length: '4b', notes: 'C2 1.1.0 1/8 v110; C2 1.1.240 1/8; G1 1.2.0 1/4; A#1 1.3.0 1/8 v90; C2 1.4.0 1/4' },
    { cmd: 'add_device', track: 'bass', kind: 'compressor', sidechain: 'drums', params: { threshold: -30, ratio: 8 } },
    { cmd: 'add_device', track: 'bass', kind: 'saturator' },
    { cmd: 'add_device', track: 'bass', kind: 'filter' },
    { cmd: 'add_track', name: 'Pad', instrument: 'synth' },
    { cmd: 'add_clip', track: 'pad', start: '1.1.0', length: '4b', notes: 'C3+E3+G3 1.1.0 2/4 v80; A2+C3+E3 1.3.0 2/4 v80' },
    { cmd: 'add_device', track: 'pad', kind: 'chorus' },
    { cmd: 'add_device', track: 'pad', kind: 'width' },
    { cmd: 'add_device', track: 'pad', kind: 'eq' },
    { cmd: 'set_automation', track: 'pad', target: 'volume', points: [[0, -20], [4, -6], [8, -12]] },
    { cmd: 'set_automation', track: 'pad', target: 'pan', points: [[0, -0.8], [8, 0.8]] },
    { cmd: 'set_automation', track: 'pad', target: 'pad/eq:high_gain', points: [[0, -6], [8, 6]] },
    { cmd: 'add_track', name: 'Keys', instrument: 'sampler', zones: ['samples/keys/C3.wav', 'samples/keys/C4.wav'] },
    { cmd: 'add_clip', track: 'keys', start: '1.1.0', length: '4b', notes: 'C3 1.1.0 1/4; E3 1.2.0 1/4; G3 1.3.0 1/4; C4 1.4.0 1/4 v70' },
    { cmd: 'add_track', name: 'One', instrument: 'sampler', sample: 'samples/one.wav' },
    { cmd: 'add_clip', track: 'one', start: '2.1.0', length: '4b', notes: 'A4 1.1.0 1/8; E5 1.2.0 1/8' },
    { cmd: 'add_track', name: 'Loop', kind: 'audio' },
    { cmd: 'add_audio_clip', track: 'loop', path: 'audio/loop.wav', start: '1.1.0', fade_in: 0.05, fade_out: 0.3, gain_db: -3 },
    { cmd: 'add_audio_clip', track: 'loop', path: 'audio/loop.wav', start: '3.1.0', stretch: 1.5, offset: 0.2 },
    { cmd: 'add_track', name: 'Hits', kind: 'audio' },
    { cmd: 'add_audio_clip', track: 'hits', path: 'audio/hit.wav', start: '1.3.0', transpose: 5 },
    { cmd: 'add_audio_clip', track: 'hits', path: 'audio/mono.wav', start: '2.2.0' },
    { cmd: 'add_device', track: 'hits', kind: 'gain', params: { gain: -2 } },
    { cmd: 'add_track', name: 'Space', kind: 'bus' },
    { cmd: 'add_device', track: 'space', kind: 'reverb' },
    { cmd: 'add_track', name: 'Echo', kind: 'bus' },
    { cmd: 'add_device', track: 'echo', kind: 'delay' },
    { cmd: 'set_send', track: 'pad', target: 'space', gain_db: -6 },
    { cmd: 'set_send', track: 'keys', target: 'echo', gain_db: -9 },
    { cmd: 'set_send', track: 'drums', target: 'space', gain_db: -18 },
    { cmd: 'add_device', track: 'master', kind: 'eq' },
    { cmd: 'add_device', track: 'master', kind: 'compressor' },
    { cmd: 'add_device', track: 'master', kind: 'limiter' },
  ];
  return { files, commands };
}
