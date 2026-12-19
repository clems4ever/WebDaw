import { C } from '../../lib/palette';
// The state of one device card: its parameter values as shown (which run ahead of the saved
// ones while a control moves), the live measurements the server streams for it, and the
// displays to redraw. While a control moves the value goes to the server as a live preview
// (heard, not saved); on release it is committed as one `set_device` command, so one gesture
// is one undo step.
import { useSyncExternalStore } from 'react';
import type { Device, DeviceSpec, ParamSpec, Track } from '../../lib/types';
import { isLog } from '../../lib/params';
import { clamp, pitchName, trim } from '../../lib/util';
import { cmd, wsSend } from '../../state/actions';
import { localParams } from '../../state/local';

export const TITLES: Record<string, string> = { eq: 'EQ', compressor: 'Compressor', reverb: 'Reverb', delay: 'Delay', chorus: 'Chorus', saturator: 'Saturator', limiter: 'Limiter', filter: 'Filter', width: 'Stereo width', gain: 'Gain', synth: 'Synth', drums: 'Drum machine', sampler: 'Sampler' };
export const FFT_KINDS = ['eq', 'filter', 'synth'];
export const MONO10 = '10px ui-monospace, Menlo, monospace';
/** The device displays' colours: the shared palette under the names the panels use. */
export const DC = {
  get bg() { return C.deep; }, get grid() { return C.grid; }, get grid2() { return C.grid2; }, get dim() { return C.dim; },
  get faint() { return C.faint; }, get text() { return C.text; }, get cyan() { return C.cyan; }, get pink() { return C.pink; },
  get ok() { return C.ok; }, get warn() { return C.warn; }, get err() { return C.err; },
};

// ------------------------------------------------------------ value mapping
export const isInt = (p: ParamSpec) => ['oct', 'voices', 'note'].includes(p.unit || '') || (p.unit === 'st' && p.max - p.min > 20);
const curveOf = (p: ParamSpec) => (isLog(p) ? 'log' : p.unit === 's' && p.min === 0 ? 'pow' : 'lin');
export function toNorm(p: ParamSpec, v: number) {
  v = clamp(v, p.min, p.max);
  const c = curveOf(p);
  return c === 'log' ? Math.log(v / p.min) / Math.log(p.max / p.min) : c === 'pow' ? Math.cbrt(v / p.max) : (v - p.min) / (p.max - p.min);
}
export function fromNorm(p: ParamSpec, n: number) {
  n = clamp(n, 0, 1);
  const c = curveOf(p);
  const v = c === 'log' ? p.min * Math.pow(p.max / p.min, n) : c === 'pow' ? p.max * n * n * n : p.min + n * (p.max - p.min);
  return tidy(p, v);
}
export function tidy(p: ParamSpec, v: number) { return clamp(isInt(p) ? Math.round(v) : +v.toPrecision(4), p.min, p.max); }
export const fmtHz = (v: number) => (v >= 1000 ? trim(v / 1000, v >= 10000 ? 1 : 2) + ' kHz' : trim(v, v < 100 ? 1 : 0) + ' Hz');
export function fmtVal(p: Pick<ParamSpec, 'unit' | 'options' | 'min' | 'max'> | { unit: string; options?: undefined; min?: number; max?: number }, v: number) {
  if (p.options) return p.options[Math.round(v)] ?? '?';
  const u = p.unit;
  if (u === 'Hz') return fmtHz(v);
  if (u === 's') return v < 1 ? trim(v * 1000, v < 0.01 ? 1 : 0) + ' ms' : trim(v, 2) + ' s';
  if (u === 'ms') return v >= 1000 ? trim(v / 1000, 2) + ' s' : trim(v, v < 10 ? 1 : 0) + ' ms';
  if (u === 'dB') return (v > 0 ? '+' : '') + trim(v, 1) + ' dB';
  if (u === 'note') return pitchName(Math.round(v));
  if (u === '' && p.min === 0 && p.max === 1) return Math.round(v * 100) + '%';
  if (u === ':1') return trim(v, 1) + ':1';
  if (u === 'cents') return trim(v, 1) + ' ct';
  if (u === 'oct') return (v > 0 ? '+' : '') + v + ' oct';
  if (u === 'x') return '×' + trim(v, 2);
  if (u === 'voices') return String(v);
  return trim(v, 2) + (u ? ' ' + u : '');
}

export interface Hero { draw: () => void; live: boolean; anim: boolean }
export interface Reading { in: number; out: number; gr: number; corr?: number; side?: number }

export class CardModel {
  t: Track; d: Device; spec: DeviceSpec; id: string;
  p: Record<string, number> = {};
  hold = new Set<string>();
  meter: Reading | null = null;
  hist: { in: number; out: number; gr: number }[] = [];
  tg: { post: number[]; pre: number[] | null } | null = null;
  sm: Record<string, Float32Array> = {};
  lastProbe = 0; faded = false; dirty = true;
  focusBand: string | null = null; wheelAcc = 0;
  wsm?: number; csm?: number; msm?: number[]; lsm?: number; lpct?: number;
  lvl: HTMLElement | null = null;
  heroes = new Set<Hero>();
  private listeners = new Set<() => void>();
  private version = 0;

  constructor(t: Track, d: Device, spec: DeviceSpec) {
    this.t = t; this.d = d; this.spec = spec; this.id = d.id;
    for (const p of spec.params) this.p[p.name] = d.params[p.name] ?? p.default;
  }
  param(name: string) { return this.spec.params.find((p) => p.name === name); }
  saved(n: string) { return this.d.params[n] ?? this.param(n)?.default ?? 0; }

  subscribe = (fn: () => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn); }; };
  getVersion = () => this.version;
  emit() { this.version++; this.dirty = true; for (const f of this.listeners) f(); }

  begin(names: string[]) { names.forEach((n) => this.hold.add(n)); }
  set(vals: Record<string, number>) {
    Object.assign(this.p, vals);
    wsSend({ type: 'param', device: this.id, params: vals });
    localParams(this.id, vals);
    this.emit();
  }
  async end(names: string[]) {
    const params: Record<string, number> = {};
    for (const n of names) if (this.p[n] !== this.saved(n)) params[n] = this.p[n];
    if (Object.keys(params).length) {
      const res = await cmd({ cmd: 'set_device', device: this.id, params });
      // refused: put the running engine back to the saved values
      if (!res) { const back = Object.fromEntries(names.map((n) => [n, this.saved(n)])); wsSend({ type: 'param', device: this.id, params: back }); localParams(this.id, back); }
    }
    names.forEach((n) => this.hold.delete(n));
    this.update(this.d);
  }
  commit(vals: Record<string, number>) { const names = Object.keys(vals); this.begin(names); this.set(vals); return this.end(names); }
  /** The project changed: take the saved values of everything not being moved right now. */
  update(nd: Device) {
    const changedDevice = nd !== this.d;
    this.d = nd; let changed = changedDevice;
    for (const p of this.spec.params) {
      const v = nd.params[p.name] ?? p.default;
      if (!this.hold.has(p.name) && this.p[p.name] !== v) { this.p[p.name] = v; changed = true; }
    }
    if (changed) this.emit();
  }
}

/** Re-render when the card's values change. */
export function useCard(card: CardModel) { return useSyncExternalStore(card.subscribe, card.getVersion); }
