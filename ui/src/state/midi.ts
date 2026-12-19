// MIDI keyboards and controllers, through the browser's Web MIDI (Chrome, Edge, Firefox; not
// Safari). The device is plugged into the computer running the browser, which may be far from
// the server, so everything happens here: devices are found and watched for plugging in and
// out, their keys and pads play the selected instrument track (through the same live notes as
// the on-screen keyboard), and recording turns what is played into a clip.
//
// Recording a loop: with a loop set, every pass is saved when the playhead wraps, so the next
// pass plays it back while new notes are layered on top (overdub); each pass is one undo step.
// Without a loop the take runs from where playback started until stop. Times are the positions
// being heard when a key went down (the playhead the listener hears, latency included), from
// the MIDI event's own timestamp, optionally snapped to a grid.
import { createElement as h, Fragment } from 'react';
import type { Track } from '../lib/types';
import { PPQ, meter } from '../lib/util';
import { errMsg, toast } from '../lib/ui';
import { get, onFrame, set } from './store';
import { audioOn, cmd, nowTick, play, seek, selectClip, setTab, stop, track, wsSend } from './actions';
import { localNote, playsLocally, startLocal } from './local';

export interface MidiDevice { id: string; name: string; manufacturer: string; connected: boolean }
export type MidiStatus = 'unsupported' | 'off' | 'on' | 'denied';
/** Grid recorded notes snap to, in ticks (null: as played). */
export const QUANTIZE: { label: string; ticks: number | null }[] = [
  { label: 'Off', ticks: null }, { label: '1/4', ticks: PPQ }, { label: '1/8', ticks: PPQ / 2 }, { label: '1/16', ticks: PPQ / 4 }, { label: '1/32', ticks: PPQ / 8 },
];

type Access = MIDIAccess;
type Nav = Navigator & { requestMIDIAccess?: (o?: MIDIOptions) => Promise<Access> };
const nav = () => navigator as Nav;

const state = {
  access: null as Access | null,
  /** Notes sounding, by channel and key: the track each went to and whether this browser plays
   *  it (so its release goes the same way). */
  held: new Map<number, { track: string; pitch: number; local: boolean }>(),
  pedal: false,
  /** Released while the sustain pedal was down: let go when it comes up. */
  sustained: new Set<number>(),
  /** When the "select an instrument track" hint was last shown (not more than every 5 s). */
  warned: -Infinity,
};

// ------------------------------------------------------------------ devices

const DISABLED_KEY = 'daw-midi-off';
const disabled = () => new Set<string>(JSON.parse(localStorage.getItem(DISABLED_KEY) || '[]'));

/** Whether a device's notes are used (all are, until switched off; remembered per browser). */
export function setDeviceEnabled(id: string, on: boolean) {
  const off = disabled();
  if (on) off.delete(id); else off.add(id);
  localStorage.setItem(DISABLED_KEY, JSON.stringify([...off]));
  set({ midiOff: [...off] });
}

function list(access: Access): MidiDevice[] {
  return [...access.inputs.values()].map((i) => ({ id: i.id, name: i.name || 'MIDI input', manufacturer: i.manufacturer || '', connected: i.state !== 'disconnected' }));
}

function hook(access: Access) {
  for (const input of access.inputs.values()) input.onmidimessage = (e) => onMessage(input.id, e);
  set({ midiDevices: list(access) });
}

/** Ask for MIDI (a click, the first time: browsers ask the user) and start listening. */
export async function connectMidi(quiet = false) {
  const n = nav();
  if (!n.requestMIDIAccess) { set({ midiStatus: 'unsupported' }); if (!quiet) toast('This browser has no Web MIDI: use Chrome, Edge or Firefox.', 'err', 8000); return false; }
  try {
    const access = await n.requestMIDIAccess({ sysex: false });
    state.access = access;
    access.onstatechange = (e) => {
      const before = new Map(get().midiDevices.map((d) => [d.id, d.connected]));
      hook(access);
      const port = (e as MIDIConnectionEvent).port;
      if (port?.type !== 'input') return;
      const was = before.get(port.id), now = port.state === 'connected';
      if (now && !was) toast(h(Fragment, null, h('b', null, port.name || 'A MIDI device'), ' is connected.'));
      if (!now && was) { toast(h(Fragment, null, h('b', null, port.name || 'A MIDI device'), ' was unplugged.')); releaseAll(); }
    };
    hook(access);
    set({ midiStatus: 'on' });
    if (get().audioOn) void startLocal();
    return true;
  } catch (e) {
    set({ midiStatus: 'denied' });
    if (!quiet) toast('MIDI access was refused: ' + errMsg(e) + '. Allow it in the site settings (the icon left of the address).', 'err', 9000);
    return false;
  }
}

/** At start: connect without asking if this site was already allowed MIDI. */
export async function initMidi() {
  if (!nav().requestMIDIAccess) { set({ midiStatus: 'unsupported' }); return; }
  try {
    const p = await navigator.permissions?.query({ name: 'midi' as PermissionName });
    if (p?.state === 'granted') await connectMidi(true);
    else if (p?.state === 'denied') set({ midiStatus: 'denied' });
  } catch { /* the browser cannot tell: wait for a click */ }
}

// -------------------------------------------------------------------- notes

/** The heard position, in ticks, when an event that happened at `ts` (performance.now time). */
function tickAt(ts: number | undefined) {
  const p = get().project; const now = nowTick();
  if (!p || !get().playing || ts === undefined || !(ts > 0)) return now;
  const back = Math.max(0, performance.now() - ts) / 1000 * p.tempo / 60 * PPQ;
  let t = now - back;
  const loop = get().loop;
  if (loop && t < loop[0] && now >= loop[0]) t += loop[1] - loop[0];
  return Math.max(0, t);
}

function onMessage(device: string, e: MIDIMessageEvent) {
  const d = e.data; if (!d || d.length < 1) return;
  const status = d[0], type = status & 0xf0, ch = status & 0x0f;
  if (type === 0x90 || type === 0x80 || type === 0xb0) set((s) => ({ midiSeen: { ...s.midiSeen, [device]: performance.now() } }));
  if (get().midiOff.includes(device)) return;
  const key = ch * 128 + (d[1] ?? 0);
  if (type === 0x90 && d[2] > 0) noteOn(key, d[1], d[2], e.timeStamp);
  else if (type === 0x80 || type === 0x90) noteOff(key, e.timeStamp);
  else if (type === 0xb0 && d[1] === 64) pedal(d[2] >= 64, e.timeStamp);
  else if (type === 0xb0 && (d[1] === 120 || d[1] === 123)) releaseAll();
}

/** The track MIDI plays: the selected one, if it is an instrument track. */
export function midiTarget(): Track | undefined {
  const t = track(get().sel.track);
  return t && t.kind === 'instrument' ? t : undefined;
}

function noteOn(key: number, pitch: number, velocity: number, ts?: number) {
  const t = midiTarget();
  if (!t) {
    if (performance.now() - state.warned > 5000) { state.warned = performance.now(); toast('Select an instrument track to play it from your MIDI keyboard.'); }
    return;
  }
  if (state.held.has(key)) noteOff(key, ts, true); // a repeated key without its release
  state.sustained.delete(key);
  // heard from the engine in this browser when it can (no round trip), else from the server
  const local = playsLocally(t.id);
  state.held.set(key, { track: t.id, pitch, local });
  if (!get().audioOn) audioOn().then(() => startLocal());
  else if (!local) void startLocal(); // ready for the next note
  if (local) localNote(t.id, pitch, velocity, true);
  else wsSend({ type: 'note', track: t.id, pitch, velocity, on: true });
  recNoteOn(t.id, key, pitch, velocity, tickAt(ts));
}

function noteOff(key: number, ts?: number, force = false) {
  const n = state.held.get(key); if (!n) return;
  if (state.pedal && !force) { state.sustained.add(key); return; }
  state.held.delete(key); state.sustained.delete(key);
  if (n.local) localNote(n.track, n.pitch, 0, false);
  else wsSend({ type: 'note', track: n.track, pitch: n.pitch, on: false });
  recNoteOff(key, tickAt(ts));
}

function pedal(down: boolean, ts?: number) {
  state.pedal = down;
  if (!down) for (const k of [...state.sustained]) noteOff(k, ts);
}

/** Silence everything MIDI started (a device unplugged, "all notes off"). */
export function releaseAll() {
  state.pedal = false;
  for (const k of [...state.held.keys()]) noteOff(k, undefined, true);
}

// ---------------------------------------------------------------- recording

interface Pending { pitch: number; velocity: number; start: number; end: number | null }
const rec = {
  on: false, track: '', clip: null as string | null,
  /** The loop being recorded over, or null for a take that runs until stop. */
  loop: null as [number, number] | null,
  /** A take without a loop: where it started. */
  from: 0,
  notes: [] as Pending[],
  open: new Map<number, Pending>(),
  last: 0, passes: 0, saved: 0,
  unframe: null as null | (() => void),
  flushing: Promise.resolve() as Promise<unknown>,
};

export const midiRecording = () => rec.on;

function recNoteOn(trackId: string, key: number, pitch: number, velocity: number, tick: number) {
  if (!rec.on || trackId !== rec.track) return;
  const n: Pending = { pitch, velocity, start: tick, end: null };
  rec.open.set(key, n); rec.notes.push(n);
}

function recNoteOff(key: number, tick: number) {
  const n = rec.open.get(key); if (!n) return;
  rec.open.delete(key);
  n.end = tick;
}

/** Record what MIDI plays onto the selected instrument track. */
export async function startMidiRecord() {
  const t = midiTarget(); if (!t) { toast('Select an instrument track to record onto.'); return; }
  if (get().midiStatus !== 'on' && !(await connectMidi())) return;
  if (!get().midiDevices.some((d) => d.connected)) { toast('Plug in a MIDI keyboard first: none is connected.', 'err', 7000); return; }
  const loop = get().loop;
  Object.assign(rec, { on: true, track: t.id, clip: null, loop, notes: [], open: new Map(), passes: 0, saved: 0, flushing: Promise.resolve() });
  set({ recording: true });
  if (loop) { await seek(loop[0]); rec.last = loop[0]; }
  rec.from = loop ? loop[0] : barStart(nowTick());
  rec.last = nowTick();
  // the playhead wrapping round the loop ends a pass: save it, so the next pass plays it back
  rec.unframe = onFrame(() => {
    if (!rec.on || !rec.loop || !get().playing) return;
    const now = nowTick();
    if (now + PPQ / 8 < rec.last) passEnded();
    rec.last = now;
  });
  if (!get().playing) await play();
  toast(loop ? 'Recording the loop: play, and every pass is added on top. Press stop (or R) to finish.' : 'Recording: play, then press stop (or R) to finish. Set a loop to layer passes.');
}

export async function stopMidiRecord() {
  if (!rec.on) return;
  if (rec.loop) passEnded(); else { const end = nowTick(); closeOpen(end); save(rec.from, Math.max(barEnd(end), rec.from + meter(get().project!).bar)); }
  rec.on = false; rec.unframe?.(); rec.unframe = null; set({ recording: false });
  if (get().playing) await stop();
  await rec.flushing;
  if (!rec.saved) toast('Nothing was played, so nothing was recorded.');
  else if (rec.clip) { selectClip(rec.clip); setTab('roll'); toast(`Recorded ${rec.saved} note${rec.saved > 1 ? 's' : ''}${rec.passes > 1 ? ` over ${rec.passes} passes (each one undoes on its own)` : ''}.`); }
}

const barStart = (tick: number) => { const bar = meter(get().project!).bar; return Math.floor(tick / bar) * bar; };
const barEnd = (tick: number) => { const bar = meter(get().project!).bar; return Math.ceil(tick / bar) * bar; };

/** Notes still held when a pass or take ends stop at `end`. */
function closeOpen(end: number) { for (const n of rec.open.values()) n.end = end; rec.open.clear(); }

function passEnded() {
  const [a, b] = rec.loop!;
  // a key held across the wrap ends with the pass; it keeps sounding, and is not recorded again
  closeOpen(b);
  // a pass counts once it adds notes (each is one undo step)
  if (save(a, b)) rec.passes++;
}

/** Save the notes played so far as the take's clip (the first time) or into it (overdub). */
function save(from: number, to: number) {
  const q = QUANTIZE.find((x) => x.label === get().midiQuantize)?.ticks ?? null;
  const len = to - from;
  const notes = rec.notes.splice(0).filter((n) => n.end !== null).map((n) => {
    let s = n.start - from;
    if (q) s = Math.round(s / q) * q;
    s = Math.max(0, Math.min(len - 1, s));
    const l = Math.max(PPQ / 32, Math.min(len - s, (n.end! - n.start)));
    return { pitch: n.pitch, start: +(s / PPQ).toFixed(4), length: +(l / PPQ).toFixed(4), velocity: n.velocity };
  });
  if (!notes.length) return 0;
  rec.saved += notes.length;
  const trackId = rec.track;
  rec.flushing = rec.flushing.then(async () => {
    if (rec.clip) { await cmd({ cmd: 'add_notes', clip: rec.clip, notes }); return; }
    const r = await cmd({ cmd: 'add_clip', track: trackId, start: from / PPQ, length: len / PPQ, name: 'take', notes });
    rec.clip = r?.[0]?.clip ?? null;
  }).catch((e) => toast('Saving the recording failed: ' + errMsg(e), 'err', 8000));
  return notes.length;
}

export function setQuantize(label: string) {
  localStorage.setItem('daw-midi-quantize', label);
  set({ midiQuantize: label });
}

/** Test hook: the recorder's own state. */
export const _midi = { state, rec, onMessage };
