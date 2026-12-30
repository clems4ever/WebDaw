// Runs before every test file: a fake server, a fresh store, and stand-ins for Web Audio,
// the microphone and MIDI so those paths run without hardware.
import '@mantine/core/styles.css';
import '@mantine/notifications/styles.css';
import '@mantine/spotlight/styles.css';
import '../src/app.css';
import { afterEach, beforeEach } from 'vitest';
import { cleanup } from 'vitest-browser-react';
import { modals } from '@mantine/modals';
import { notifications } from '@mantine/notifications';
import { live, useDaw } from '../src/state/store';
import { installServer } from './server';
import { resetMeters } from '../src/lib/meters';
import { setSession } from '../src/state/engine';

const initial = useDaw.getState();

// Pointer events dispatched by tests have no active pointer behind them, so the browser refuses
// to capture them (NotFoundError). Real input always has one; let capture be a no-op here.
for (const m of ['setPointerCapture', 'releasePointerCapture'] as const) {
  const orig = Element.prototype[m];
  Element.prototype[m] = function (this: Element, id: number) { try { orig.call(this, id); } catch { /* synthetic pointer */ } };
}
/** The browser's own fetch, for tests that load real files from the test server. */
export const realFetch = globalThis.fetch;
const RealWS = globalThis.WebSocket;
// tests that route through the app change the address; each test starts from the original one
const startUrl = location.href;

class FakePort { onmessage: ((e: MessageEvent) => void) | null = null; posted: unknown[] = []; postMessage(m: unknown) { this.posted.push(m); } }
class FakeNode { port = new FakePort(); connected: unknown[] = []; connect<T>(n: T) { this.connected.push(n); return n; } disconnect() {} }
export class FakeGain extends FakeNode {
  gain = { value: 1, targets: [] as number[], setTargetAtTime(v: number) { this.targets.push(v); this.value = v; } };
}
export class FakeAudioContext {
  static last: FakeAudioContext | null = null;
  state = 'running'; sampleRate = 48000; outputLatency = 0.01; baseLatency = 0.005; destination = {};
  audioWorklet = { addModule: async () => {} };
  currentTime = 0;
  gains: FakeGain[] = [];
  createGain() { const g = new FakeGain(); this.gains.push(g); return g; }
  closed = false;
  constructor(public opts?: AudioContextOptions) { FakeAudioContext.last = this; }
  resume() { return Promise.resolve(); }
  close() { this.closed = true; return Promise.resolve(); }
  createMediaStreamSource() { return new FakeNode(); }
}
/** A render worker: answers with a small WAV, or the error set in `FakeWorker.fail`. */
export class FakeWorker {
  static all: FakeWorker[] = [];
  static fail = '';
  posted: any[] = []; terminated = false;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onerror: ((e: { message: string }) => void) | null = null;
  constructor(public url: string, public opts?: unknown) { FakeWorker.all.push(this); }
  postMessage(m: any) {
    this.posted.push(m);
    if (this.url.includes('monitor-worker')) return this.monitor(m.request);
    const frames = 4800, wav = new ArrayBuffer(44 + frames * 8);
    // the audio worker answers with prepared audio, the render worker with a WAV
    const done = this.url.includes('audio-worker')
      ? { entries: Object.keys(m.files || {}).map((key) => ({ key, sampleRate: m.sampleRate, frames: new Float64Array(8) })) }
      : { wav, frames, peak: 0.5, missing: [] };
    setTimeout(() => this.onmessage?.({ data: FakeWorker.fail ? { error: FakeWorker.fail } : done }), 0);
  }
  terminate() { this.terminated = true; }
  /** The Full mix's auditions: streamed as the real worker does, with recognisable values (a
   *  take's variant / 10, else 0.05) at 120 BPM and 48 kHz (24000 frames a beat). */
  private monitor(r: { mode: string; from?: number; to?: number; variation?: { variant: number } }) {
    const send = (data: unknown) => { if (!this.terminated) this.onmessage?.({ data }); };
    const steps: unknown[] = [];
    if (FakeWorker.fail) steps.push({ type: 'error', message: FakeWorker.fail });
    else if (r.mode === 'sources') steps.push({ type: 'sources', sources: { bass: [0, 20, 255], drums: [255, 0, 0] } });
    else {
      const frames = Math.round(((r.to ?? 0) - (r.from ?? 0)) * 24000), value = r.variation ? r.variation.variant / 10 : 0.05;
      steps.push({ type: 'start', frames, sampleRate: 48000 });
      if (r.mode === 'peaks') steps.push({ type: 'peaks', pos: 0, peaks: new Float32Array(Math.ceil(frames / 128)).fill(value) });
      else for (let pos = 0; pos < frames; pos += 4096) steps.push({ type: 'pcm', pos, samples: new Float32Array(Math.min(4096, frames - pos) * 2).fill(value) });
      steps.push({ type: 'done', frames });
    }
    let i = 0;
    const next = () => { if (i < steps.length && !this.terminated) { send(steps[i++]); setTimeout(next, 0); } };
    setTimeout(next, 0);
  }
  /** The auditions asked of monitor workers so far. */
  static monitorRequests() { return FakeWorker.all.filter((w) => w.url.includes('monitor-worker')).map((w) => w.posted[0]?.request); }
}
export class FakeWorkletNode extends FakeNode { static all: FakeWorkletNode[] = []; constructor(_c: unknown, public name: string, public opts?: any) { super(); FakeWorkletNode.all.push(this); } }

beforeEach(() => {
  installServer();
  localStorage.clear();
  useDaw.setState({ ...initial, sel: { track: null, clip: null }, view: { ppb: 22, scrollX: 0, free: false }, comments: [] }, true);
  resetMeters();
  Object.assign(live, { transport: { tick: 0, at: 0 }, ws: null, audio: null, peaks: {}, sliderBusy: 0, shift: false });
  Object.assign(live.roll, { ppb: 90, rowH: 15, grid: 240, lastLen: 240, notes: null, drag: null, sel: new Set(), selClip: null, hover: null, centered: null });
  (globalThis as any).AudioContext = FakeAudioContext;
  (globalThis as any).AudioWorkletNode = FakeWorkletNode;
  FakeWorkletNode.all = [];
  (globalThis as any).Worker = FakeWorker;
  FakeWorker.all = []; FakeWorker.fail = '';
  setSession(0); // no socket session until a test's hello
});

afterEach(async () => {
  await cleanup();
  modals.closeAll();
  notifications.clean();
  live.ws = null;
  globalThis.fetch = realFetch;
  globalThis.WebSocket = RealWS;
  document.body.querySelectorAll('[data-portal]').forEach((n) => n.remove());
  if (location.href !== startUrl) history.replaceState(null, '', startUrl);
});
