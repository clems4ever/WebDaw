// Native-rate monitor for the Full mix. The overview, short A/B loops and live auditions are
// separate: a waveform is never a playable copy of the song. Everything is rendered here, by the
// browser's engine in a worker (/engine/monitor-worker.js): the server makes no sound.
import { HttpError } from '../api/client';
import type { Project } from '../lib/types';
import { engineModule, projectFile, projectFiles } from './engine';

/** A private audition, in beats: omit both ends for the whole song or variation. Solo ids are
 *  local to this audition. `live` is played as it arrives (the same audio as `pcm`). */
export interface Preview {
  revision: number;
  mode: 'pcm' | 'live' | 'peaks' | 'sources';
  from?: number;
  to?: number;
  solo?: string[];
  variation?: Record<string, unknown>;
}
export interface Wave { peaks: Float32Array; max: number; updated?: Uint8Array }
export interface Audio extends Wave { buffer: AudioBuffer }
export type Sources = Record<string, number[]>;
const stride = 128;
export const waveform = (frames: number): Wave => ({ peaks: new Float32Array(Math.ceil(frames / stride)), max: 0 });

export function writePeaks(wave: Wave, peaks: Float32Array, frame: number, background = false) {
  const first = Math.round(frame / stride);
  // An overview from before the latest edit must not cover up a newer live audition.
  for (let i = 0; i < peaks.length && first + i < wave.peaks.length; i++) {
    if (background && wave.updated?.[first + i]) continue;
    if (wave.updated && !background) wave.updated[first + i] = 1;
    wave.peaks[first + i] = peaks[i];
    wave.max = Math.max(wave.max, peaks[i]);
  }
}

export function audio(samples: Float32Array, rate: number): Audio {
  const length = samples.length / 2;
  const buffer = new AudioBuffer({ numberOfChannels: 2, length, sampleRate: rate });
  const l = buffer.getChannelData(0), r = buffer.getChannelData(1);
  const wave = waveform(length);
  for (let i = 0; i < length; i++) {
    l[i] = samples[2 * i]; r[i] = samples[2 * i + 1];
    const v = Math.max(Math.abs(l[i]), Math.abs(r[i]));
    wave.peaks[i >> 7] = Math.max(wave.peaks[i >> 7], v);
    wave.max = Math.max(wave.max, v);
  }
  return { buffer, ...wave };
}

/** The files an audition needs: the song's, and any a variation brings (a webhook's takes). */
export function filesFor(project: Project, body: Preview): string[] {
  const out = new Set(projectFiles(project));
  const walk = (v: unknown) => {
    if (typeof v === 'string') { if (/\.wav$/i.test(v)) out.add(v); }
    else if (Array.isArray(v)) v.forEach(walk);
    else if (v && typeof v === 'object') Object.values(v).forEach(walk);
  };
  walk(body.variation);
  return [...out];
}

type Message =
  | { type: 'start'; frames: number; sampleRate: number }
  | { type: 'pcm'; pos: number; samples: Float32Array }
  | { type: 'peaks'; pos: number; peaks: Float32Array }
  | { type: 'sources'; sources: Sources }
  | { type: 'done'; frames: number }
  | { type: 'error'; message: string };

/** Run one audition in a worker, handing each message to `on`; settles when it is complete.
 *  Aborting `signal` terminates the worker (and with it the rendering). */
async function job(project: Project, body: Preview, signal: AbortSignal, on: (m: Message) => void) {
  signal.throwIfAborted();
  const module = await engineModule();
  if (!module) throw new Error('This server does not provide the audio engine, so nothing can be previewed.');
  const files: Record<string, Uint8Array> = {};
  for (const path of filesFor(project, body)) { const b = await projectFile(path); if (b) files[path] = b.slice(); }
  signal.throwIfAborted();
  const worker = new Worker('/engine/monitor-worker.js', { type: 'module' });
  try {
    await new Promise<void>((resolve, reject) => {
      const abort = () => reject(signal.reason ?? new DOMException('Aborted', 'AbortError'));
      signal.addEventListener('abort', abort, { once: true });
      worker.onerror = (e) => reject(new Error(e.message || 'The preview could not be rendered.'));
      worker.onmessage = (e: MessageEvent<Message>) => {
        const m = e.data;
        if (m.type === 'error') {
          // the song moved on: the mix reloads, as for any edit that raced it
          reject(m.message.startsWith('The song changed') ? new HttpError(m.message, 409) : new Error(m.message));
        } else if (m.type === 'done' || m.type === 'sources') { on(m); resolve(); } else on(m);
      };
      worker.postMessage({ module, project: JSON.stringify(project), files, request: body });
    });
  } finally { worker.terminate(); }
}

export async function sources(project: Project, body: Preview, signal: AbortSignal): Promise<Sources> {
  let out: Sources = {};
  await job(project, body, signal, (m) => { if (m.type === 'sources') out = m.sources; });
  return out;
}

/** Stream an audition: `receive` gets the samples (interleaved stereo) or, in peaks mode, one peak
 *  per 128 frames, with the frame they start at, as they are rendered. */
export async function read(project: Project, body: Preview, signal: AbortSignal,
  receive: (samples: Float32Array, pos: number, frames: number, rate: number) => void) {
  let frames = 0, rate = project.sample_rate;
  await job(project, body, signal, (m) => {
    signal.throwIfAborted();
    if (m.type === 'start') { frames = m.frames; rate = m.sampleRate; }
    else if (m.type === 'pcm') receive(m.samples, m.pos, frames, rate);
    else if (m.type === 'peaks') receive(m.peaks, m.pos, frames, rate);
  });
}

// Play a cold phrase from its first packet. A listener can join a background
// fetch in progress. Once complete one contiguous buffer handles all loops.
export function phrase(project: Project, body: Preview, signal: AbortSignal) {
  let blocks: [AudioBuffer, number, boolean][] | null = [], listener: Player | undefined, clip: Audio;
  const send = (packet: AudioBuffer, pos: number, final: boolean) => {
    if (!listener || listener.signal.aborted) return;
    const offset = listener.offset - pos / packet.sampleRate;
    if (offset >= packet.duration) return;
    listener.add(packet, Math.max(0, offset), false, final);
  };
  const promise = read(project, body, signal, (samples, pos, frames, rate) => {
    const block = audio(samples, rate), packet = block.buffer;
    if (!clip) clip = { ...waveform(frames), buffer: new AudioBuffer({ numberOfChannels: 2, length: frames, sampleRate: rate }) };
    for (let ch = 0; ch < 2; ch++) clip.buffer.copyToChannel(packet.getChannelData(ch), ch, pos);
    writePeaks(clip, block.peaks, pos);
    const final = pos + packet.length === frames;
    blocks!.push([packet, pos, final]);
    send(packet, pos, final);
  }).then(() => {
    signal.throwIfAborted();
    blocks = null;
    if (listener && !listener.signal.aborted && listener.loop) listener.add(clip.buffer, 0, true);
    listener = undefined;
    return clip;
  });
  return { promise, listen(p: Player) {
    if (!blocks) p.add(clip.buffer, p.offset, true);
    else { listener = p; for (const args of blocks) send(...args); }
  } };
}

export function different(a: Audio, b: Audio) {
  for (let ch = 0; ch < 2; ch++) {
    const before = a.buffer.getChannelData(ch), after = b.buffer.getChannelData(ch);
    for (let i = 0; i < after.length; i++) if (Math.abs(after[i] - before[i]) > 1e-6) return true;
  }
  return false;
}

// Schedule consecutive buffers against the audio clock, not the arrival
// times of network packets. A single gain node fades the whole queue on seek.
export class Player {
  private controller = new AbortController();
  readonly signal = this.controller.signal;
  private last?: AudioBufferSourceNode;
  private out: GainNode;
  private start: number | null = null;
  private until = 0;
  constructor(private ctx: AudioContext, dest: GainNode, readonly loop: boolean, readonly offset: number, private ended: () => void) {
    this.out = ctx.createGain();
    this.out.connect(dest);
  }
  elapsed() {
    return this.start === null ? 0 : Math.max(0, Math.min(this.until, this.ctx.currentTime) - this.start);
  }
  add(buffer: AudioBuffer, offset = 0, cached = false, final = false) {
    const source = this.ctx.createBufferSource();
    source.buffer = buffer; source.connect(this.out); source.loop = cached && this.loop;
    const now = this.ctx.currentTime;
    if (this.start === null) {
      this.start = this.until = now + (cached ? 0 : 0.045);
      this.out.gain.setValueAtTime(0, this.start);
      this.out.gain.linearRampToValueAtTime(1, this.start + 0.005);
    } else if (this.until < now) {
      this.start += now - this.until; this.until = now;
    }
    source.start(this.until, offset);
    this.until = source.loop ? Infinity : this.until + buffer.duration - offset;
    if (!this.loop && (cached || final)) source.onended = () => { if (!this.signal.aborted) this.ended(); };
    this.last = source;
  }
  stop() {
    this.controller.abort();
    const now = this.ctx.currentTime;
    this.out.gain.cancelScheduledValues(now);
    this.out.gain.setTargetAtTime(0, now, 0.002);
    this.last?.stop(now + 0.014);
    setTimeout(() => this.out.disconnect(), 30);
  }
}
