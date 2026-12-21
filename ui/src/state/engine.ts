// The audio engine, in this browser. The server makes no sound: it keeps the project and the
// transport everyone shares; each listener's browser plays the song with this engine (the
// server's own Rust engine, compiled to WebAssembly: wasm/), in an AudioWorklet. Notes played
// live, controls being dragged, meters and device displays all happen here too, and so do
// renders: exports, and the renders agents ask for (the server hands them to an open editor).
//
// Untrusted sound-making code (instruments agents write, one day) can therefore only ever run in
// the browser of someone who chose to open it, never on the server.
import { isTouchDevice, PPQ } from '../lib/util';
import { errMsg, toast } from '../lib/ui';
import { pushMeters } from '../lib/meters';
import type { Project } from '../lib/types';
import { emitProbe, get, live, useDaw } from './store';

const BASE = '/engine/';

interface Pos { tick: number; playing: boolean; time: number }
const eng = {
  node: null as AudioWorkletNode | null,
  ctx: null as AudioContext | null,
  /** The engine's last report: the block starting at `tick` plays at context time `time`. */
  pos: null as Pos | null,
  sent: null as Project | null,
  unsub: null as null | (() => void),
  module: null as Promise<WebAssembly.Module | null> | null,
  /** The project's files, fetched once (the worklet and render workers get copies). */
  files: new Map<string, Uint8Array>(),
  fetching: new Map<string, Promise<Uint8Array | null>>(),
  /** Audio being prepared in a worker for the player (path and stretch), not asked for twice. */
  preparing: new Set<string>(),
  /** This browser's socket session (its own relayed notes and transport moves come back marked with it). */
  session: 0,
  /** How long news from the server takes to arrive (half the last request round trip), in seconds. */
  oneWay: 0.05,
  /** The engine runs its lighter devices (see lightEngine). */
  light: false,
  /** Overload watch: where the current measuring window started (context and page clocks). */
  watch: null as null | { audio: number; wall: number },
};

const LIGHT_KEY = 'daw-light-engine';
/** Whether to start with the lighter devices: on touch devices, and wherever playback could not
 *  keep up before (remembered). */
export const lightEngine = () => isTouchDevice() || localStorage.getItem(LIGHT_KEY) === '1';
/** Audio buffer size to ask for: the smallest on a computer (live playing feels immediate),
 *  bigger on phones, where scheduling hiccups would otherwise cut the sound out. */
export const latencyHint = (): AudioContextLatencyCategory => (isTouchDevice() ? 'balanced' : 'interactive');

/** The compiled engine, or null if this server does not serve it. */
export function engineModule(): Promise<WebAssembly.Module | null> {
  eng.module ??= (async () => {
    try {
      const res = await fetch(BASE + 'daw.wasm');
      if (!res.ok) return null;
      return await WebAssembly.compile(await res.arrayBuffer());
    } catch { return null; }
  })();
  return eng.module;
}

// ------------------------------------------------------------------- files

const fileUrl = (path: string) => `/api/projects/${encodeURIComponent(get().pid || '')}/file?path=${encodeURIComponent(path)}`;

/** A file of the project (an audio clip, a sample), fetched once. */
export function projectFile(path: string): Promise<Uint8Array | null> {
  const have = eng.files.get(path);
  if (have) return Promise.resolve(have);
  let p = eng.fetching.get(path);
  if (!p) {
    p = (async () => {
      try {
        const res = await fetch(fileUrl(path), { credentials: 'same-origin' });
        if (!res.ok) return null;
        const bytes = new Uint8Array(await res.arrayBuffer());
        eng.files.set(path, bytes);
        return bytes;
      } catch { return null; } finally { eng.fetching.delete(path); }
    })();
    eng.fetching.set(path, p);
  }
  return p;
}

/** A file changed on the server (re-recorded, replaced): forget it, and reload where it plays. */
export function forgetFile(path: string) { eng.files.delete(path); }

async function giveFiles(paths: string[]) {
  for (const path of paths) {
    const bytes = await projectFile(path);
    if (bytes && eng.node) eng.node.port.postMessage({ type: 'file', path, bytes: bytes.slice() });
  }
}

/** Prepare audio the player lacks (decoded, resampled to its rate, time-stretched) in a worker,
 *  from the project's files, and hand it over. Until then those clips are silent; playback never
 *  stops for it. */
async function prepareAudio(items: { path: string; stretch: number }[]) {
  const id = (i: { path: string; stretch: number }) => `${i.path}\u0000${i.stretch}`;
  const todo = items.filter((i) => !eng.preparing.has(id(i)));
  const ctx = eng.ctx, project = get().project;
  if (!todo.length || !ctx || !project) return;
  todo.forEach((i) => eng.preparing.add(id(i)));
  try {
    const module = await engineModule(); if (!module) return;
    const files: Record<string, Uint8Array> = {};
    for (const path of new Set(todo.map((i) => i.path))) { const b = await projectFile(path); if (b) files[path] = b.slice(); }
    if (!Object.keys(files).length) return; // not on the server (any more): nothing to prepare
    const worker = new Worker(BASE + 'audio-worker.js', { type: 'module' });
    try {
      const r = await new Promise<{ entries?: { key: string; sampleRate: number; frames: Float64Array }[]; error?: string }>((resolve, reject) => {
        worker.onmessage = (e) => resolve(e.data);
        worker.onerror = (e) => reject(new Error(e.message || 'the audio worker failed'));
        worker.postMessage({ module, sampleRate: ctx.sampleRate, project: JSON.stringify(project), files });
      });
      if (r.error) console.warn('preparing audio:', r.error);
      if (r.entries?.length && eng.node && eng.ctx === ctx) eng.node.port.postMessage({ type: 'audio', entries: r.entries }, r.entries.map((x) => x.frames.buffer));
    } finally { worker.terminate(); }
  } catch (e) { console.warn('preparing audio:', e); } finally { todo.forEach((i) => eng.preparing.delete(id(i))); }
}

// ----------------------------------------------------------------- player

/** Start the engine in this audio context, playing into `out`; false if it is not served. */
export async function startEngine(ctx: AudioContext, out: AudioNode): Promise<AudioWorkletNode | null> {
  const module = await engineModule();
  if (!module) return null;
  await ctx.audioWorklet.addModule(BASE + 'worklet.js');
  const p = get().project;
  // preparedAudio: the player never decodes audio itself (seconds of work in the audio thread
  // would stop playback); it asks for what it lacks and a worker prepares it (prepareAudio)
  const light = lightEngine();
  const node = new AudioWorkletNode(ctx, 'daw-engine', { numberOfInputs: 0, outputChannelCount: [2], processorOptions: { module, project: p ? JSON.stringify(p) : null, preparedAudio: true, light } });
  node.port.onmessage = (e) => onEngine(e.data);
  node.connect(out);
  Object.assign(eng, { node, ctx, sent: p, pos: null, light, watch: null });
  // the project changes (edits, a collaborator's, an agent's): the engine follows
  eng.unsub = useDaw.subscribe((s) => { if (s.project && s.project !== eng.sent) { eng.sent = s.project; eng.node?.port.postMessage({ type: 'load', project: JSON.stringify(s.project) }); } });
  // join the shared transport where it is now
  const t = serverTick();
  node.port.postMessage({ type: 'loop', range: get().loop });
  node.port.postMessage({ type: 'seek', tick: t });
  if (get().playing) node.port.postMessage({ type: 'play', on: true });
  return node;
}

export function stopEngine() {
  eng.unsub?.(); eng.unsub = null;
  try { eng.node?.disconnect(); } catch { /* already gone */ }
  Object.assign(eng, { node: null, ctx: null, sent: null, pos: null });
}

export const engineRunning = () => !!eng.node;

function onEngine(m: { type: string; [k: string]: unknown }) {
  switch (m.type) {
    case 'pos': eng.pos = { tick: m.tick as number, playing: m.playing as boolean, time: m.time as number }; watchLoad(eng.pos); break;
    case 'meters': pushMeters(m.meters as Record<string, [number, number]>); break;
    case 'probe': emitProbe(m as never); break;
    case 'missing': void giveFiles(m.files as string[]); break;
    case 'need-audio': void prepareAudio(m.items as { path: string; stretch: number }[]); break;
    case 'error': console.warn('engine:', m.message); break;
  }
}

const post = (m: unknown) => { eng.node?.port.postMessage(m); return !!eng.node; };

// how long one measuring window lasts, and how far behind the audio clock may fall in it before
// the engine is called overloaded (the page's own delays in hearing about it stay well inside)
const WATCH_MS = 3000;
const SLOW = 0.9;

/** Overload watch: while playing, the context's clock should keep up with the page's. When the
 *  engine cannot render in real time it falls behind (and the sound stutters or stops for
 *  seconds, the playhead with it): switch to the lighter devices, and remember that here. */
function watchLoad(pos: Pos) {
  const ctx = eng.ctx;
  if (!ctx || !pos.playing || ctx.state !== 'running' || eng.light) { eng.watch = null; return; }
  const now = performance.now();
  const w = eng.watch;
  if (!w) { eng.watch = { audio: pos.time, wall: now }; return; }
  const wall = now - w.wall;
  if (wall < WATCH_MS) return;
  const ratio = (pos.time - w.audio) * 1000 / wall;
  eng.watch = { audio: pos.time, wall: now };
  if (ratio < SLOW) {
    setLightEngine(true);
    toast('This device could not play the song in real time, so the engine switched to its lighter sound (nearly identical, about half the work).', '', 8000);
  }
}

/** Use the lighter devices (about half the CPU, a little more aliasing in the top octave), or not.
 *  The choice is remembered in this browser. */
export function setLightEngine(on: boolean) {
  eng.light = on;
  eng.watch = null;
  localStorage.setItem(LIGHT_KEY, on ? '1' : '0');
  post({ type: 'light', on });
}
export const engineLight = () => eng.light;

/** Where the shared transport is by the server's account (the clock since its last event). */
function serverTick() {
  const t = live.transport, s = get(), p = s.project;
  if (!s.playing || !p) return t.tick;
  let tick = t.tick + (performance.now() - t.at) / 1000 * p.tempo / 60 * PPQ;
  const loop = s.loop;
  if (loop && tick >= loop[1]) tick = loop[0] + ((tick - loop[0]) % (loop[1] - loop[0]));
  return tick;
}

/** The position being heard now, from the engine's own clock (null when it is not running). */
export function heardTick(): number | null {
  const ctx = eng.ctx, pos = eng.pos, p = get().project;
  if (!ctx || !pos || !p) return null;
  if (!pos.playing) return pos.tick;
  // the block that started at pos.time reaches the ears after the output's latency
  const late = (ctx.outputLatency || 0) + (ctx.baseLatency || 0);
  let tick = pos.tick + (ctx.currentTime - pos.time - late) * p.tempo / 60 * PPQ;
  const loop = get().loop;
  if (loop && tick < loop[0] && pos.tick >= loop[0]) tick += loop[1] - loop[0];
  if (loop && tick >= loop[1]) tick = loop[0] + ((tick - loop[0]) % (loop[1] - loop[0]));
  return Math.max(0, tick);
}

/** Where the engine itself is (its next block), without the output latency. */
function engineTick(): number | null {
  const ctx = eng.ctx, pos = eng.pos, p = get().project;
  if (!ctx || !pos || !p) return null;
  return pos.playing ? pos.tick + (ctx.currentTime - pos.time) * p.tempo / 60 * PPQ : pos.tick;
}

// how far the engine may be from the shared transport before it is moved (a collaborator's clock
// is a little off, and moving for that would be heard: a seek restarts the notes)
const SLACK_SECONDS = 0.12;

/** Remember a request's round trip: news from the server arrives about half of it late. */
export function noteRoundTrip(ms: number) {
  if (ms > 0 && ms < 5000) eng.oneWay = eng.oneWay * 0.7 + (ms / 2000) * 0.3;
}

export const mySession = () => eng.session;

/** The shared transport moved (a server event): play along. `by` is the editor that moved it. */
export function followTransport(playing: boolean, tick: number, loop: [number, number] | null, by?: number | null) {
  if (!eng.node) return;
  post({ type: 'loop', range: loop });
  if (by && by === eng.session) {
    // our own move, which the engine here has made already: the position it names is from when
    // the server got it, a round trip ago, so moving to it would jump back (and cut the notes)
    if (eng.pos && eng.pos.playing !== playing) post({ type: 'play', on: playing });
    return;
  }
  const p = get().project; const at = engineTick();
  const rate = p ? p.tempo / 60 * PPQ : 1920;
  // the event left the server a moment ago: where the song is now
  const now = playing ? tick + eng.oneWay * rate : tick;
  if (at === null || Math.abs(at - now) > SLACK_SECONDS * rate || !playing) post({ type: 'seek', tick: now });
  if (!eng.pos || eng.pos.playing !== playing) post({ type: 'play', on: playing });
}

/** Move the engine at once for this listener's own transport action (the server confirms it). */
export function engineTransport(m: { play?: boolean; seek?: number; loop?: [number, number] | null }) {
  if (m.loop !== undefined) post({ type: 'loop', range: m.loop });
  if (m.seek !== undefined) post({ type: 'seek', tick: m.seek });
  if (m.play !== undefined) post({ type: 'play', on: m.play });
}

export const engineNote = (track: string, pitch: number, velocity: number, on: boolean) => post({ type: 'note', track, pitch, velocity, on });
export const engineParams = (device: string, params: Record<string, number>) => { for (const [name, value] of Object.entries(params)) post({ type: 'param', device, name, value }); };
export const engineTrack = (track: string, revision: number, volumeDb: number, pan: number) => post({ type: 'track', track, revision, volume_db: volumeDb, pan });
/** Choose the devices to measure (levels, gain reduction, spectra); false if nothing plays. */
export const engineProbes = (devices: { id: string; fft: boolean }[]) => post({ type: 'probes', devices });
export const enginePanic = () => post({ type: 'panic' });

/** A note played in another listener's browser (or by an agent), relayed by the server. */
export function relayedNote(ev: { track: string; pitch: number; velocity?: number; on?: boolean; from?: number }) {
  if (ev.from && ev.from === eng.session) return; // our own, already heard
  engineNote(ev.track, ev.pitch, ev.velocity ?? 100, ev.on ?? true);
}

export function setSession(id: number) { eng.session = id; }

// ---------------------------------------------------------------- renders

export interface RenderOpts { from?: number; to?: number; tail?: number; oversample?: number; tracks?: string[]; dry_master?: boolean }

/** Render the project here, in a worker: a WAV file (16/24-bit dithered, or 32-bit float). */
export async function renderHere(opts: RenderOpts, bits: 16 | 24 | 32, sampleRate?: number): Promise<{ wav: ArrayBuffer; frames: number; peak: number; sampleRate: number }> {
  const module = await engineModule();
  if (!module) throw new Error('this server does not serve the audio engine (/engine/daw.wasm)');
  const project = get().project; if (!project) throw new Error('no project is open');
  const files: Record<string, Uint8Array> = {};
  for (const path of projectFiles(project)) { const b = await projectFile(path); if (b) files[path] = b.slice(); }
  const sr = sampleRate || project.sample_rate;
  const worker = new Worker(BASE + 'render-worker.js', { type: 'module' });
  try {
    const r = await new Promise<{ wav?: ArrayBuffer; frames?: number; peak?: number; error?: string }>((resolve, reject) => {
      worker.onmessage = (e) => resolve(e.data);
      worker.onerror = (e) => reject(new Error(e.message || 'the render worker failed'));
      worker.postMessage({ module, project: JSON.stringify(project), files, sampleRate: sr, opts, bits });
    });
    if (r.error || !r.wav) throw new Error(r.error || 'nothing was rendered');
    return { wav: r.wav, frames: r.frames!, peak: r.peak!, sampleRate: sr };
  } finally { worker.terminate(); }
}

/** Every file a project refers to (clips' audio, samplers' samples and zones). */
export function projectFiles(p: Project): string[] {
  const out = new Set<string>();
  for (const t of p.tracks) {
    for (const c of t.clips) if (c.audio?.path) out.add(c.audio.path);
    for (const d of [t.instrument, ...t.effects]) {
      if (!d) continue;
      if (typeof d.sample === 'string') out.add(d.sample);
      if (Array.isArray(d.zones)) for (const z of d.zones as { path?: string }[]) if (z.path) out.add(z.path);
    }
  }
  return [...out];
}

/** Offer to render for agents (the server hands their renders to an open editor). */
export async function offerToRender(send: (m: unknown) => boolean) {
  if (await engineModule()) send({ type: 'renderer' });
}

const REVISION_WAIT_MS = 10000;

/** A render an agent asked for, handed to this browser: render it and send the WAV back. */
export async function renderJob(ev: { id: string; session: number; revision?: number; from: number; to: number; tail: number; oversample: number; sample_rate: number | null; tracks: string[]; dry_master: boolean }) {
  if (ev.session !== eng.session) return;
  const url = `/api/projects/${encodeURIComponent(get().pid || '')}/render-jobs/${encodeURIComponent(ev.id)}`;
  try {
    // the agent asked for the song as it is now: an edit it has just made may still be on its way
    // here, so wait for that revision (rendering the one before would answer the wrong question)
    const want = ev.revision ?? 0;
    for (let waited = 0; (get().project?.revision ?? 0) < want; waited += 50) {
      if (waited >= REVISION_WAIT_MS) throw new Error(`this editor still has revision ${get().project?.revision ?? 0} of the song after ${REVISION_WAIT_MS / 1000} s, not ${want}`);
      await new Promise((r) => setTimeout(r, 50));
    }
    const r = await renderHere({ from: ev.from, to: ev.to, tail: ev.tail, oversample: ev.oversample, tracks: ev.tracks, dry_master: ev.dry_master }, 32, ev.sample_rate || undefined);
    await fetch(url, { method: 'POST', credentials: 'same-origin', headers: { 'content-type': 'audio/wav' }, body: r.wav });
  } catch (e) {
    await fetch(url, { method: 'POST', credentials: 'same-origin', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ error: errMsg(e) }) }).catch(() => {});
  }
}

/** Export: render the song here and save it as a WAV file. */
export async function exportWav(opts: RenderOpts = {}, bits: 16 | 24 | 32 = 24) {
  const p = get().project; if (!p) return;
  const close = toast('Rendering…', '', 0);
  try {
    const r = await renderHere(opts, bits);
    const name = `${(p.name || 'song').replace(/[^\w\- ]+/g, '').trim() || 'song'}${opts.tracks?.length ? '-' + opts.tracks.join('+') : ''}.wav`;
    const url = URL.createObjectURL(new Blob([r.wav], { type: 'audio/wav' }));
    const a = document.createElement('a'); a.href = url; a.download = name; document.body.appendChild(a); a.click(); a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60000);
    toast(`Exported ${name} (${(r.frames / r.sampleRate).toFixed(1)} s, ${bits === 32 ? '32-bit float' : bits + '-bit'}).`);
  } catch (e) { toast('Export failed: ' + errMsg(e), 'err', 8000); } finally { close(); }
}

/** Test hook. */
export const _engine = eng;
