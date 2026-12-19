// Application state. Two kinds:
//  - `useDaw`: reactive state in a zustand store. React components select slices of it; canvases
//    subscribe to it directly (useDaw.subscribe) and redraw without re-rendering.
//  - `live`: values that change many times a second (playhead timing, meters, the socket, the
//    audio graph) or belong to an in-progress gesture. Not reactive; read on every frame.
import { create } from 'zustand';
import type { Comment, CommentContext, CommentTarget, Note, Project, Registry, Tab } from '../lib/types';
import type { AuthConfig, Member, ProjectInfo, User } from '../api/client';

export interface Selection { track: string | null; clip: string | null }
export interface View { ppb: number; scrollX: number; free: boolean }
export interface ClipboardData { clip: Project['tracks'][number]['clips'][number]; track: string }

export interface DawState {
  /** How this server lets people sign in (loaded first). */
  authConfig: AuthConfig | null;
  /** The signed-in user; null when signed out, undefined while not known yet. */
  me: User | null | undefined;
  /** The project open in the editor. */
  pid: string | null;
  /** Its name, owner, your role… */
  info: ProjectInfo | null;
  /** Its contributors and invitations (loaded with the project, refreshed by the contributors dialog). */
  members: Member[];
  /** The contributors dialog is open, for this project. */
  sharing: string | null;
  /** The sample library drawer is open in the editor. */
  libraryOpen: boolean;
  project: Project | null;
  canUndo: boolean; canRedo: boolean;
  registry: Registry | null;
  sel: Selection;
  playing: boolean;
  loop: [number, number] | null;
  tab: Tab;
  /** On a phone one view fills the screen: the arrangement, or the panel of the current tab. */
  mobileView: 'arrange' | 'panel';
  autoView: 'all' | 'edit';
  autoTarget: string;
  view: View;
  connected: boolean;
  audioOn: boolean;
  /** How loud the live audio plays in this browser, 0–100 (local to this listener, not part of the song). */
  monitorVolume: number;
  monitorMuted: boolean;
  recording: boolean;
  /** MIDI: whether the browser has it and this site may use it, the inputs it sees, the ones
   *  switched off here, when each last sent something (for its light), and the record grid. */
  midiStatus: 'unsupported' | 'off' | 'on' | 'denied';
  midiDevices: { id: string; name: string; manufacturer: string; connected: boolean }[];
  midiOff: string[];
  midiSeen: Record<string, number>;
  midiQuantize: string;
  /** Live notes played by an engine in this browser (low latency), whether it is running, and
   *  why it cannot be when it is not available. */
  localMonitor: boolean;
  localReady: boolean;
  localProblem: string;
  clipboard: ClipboardData | null;
  comments: Comment[];
  commentsOpen: boolean;
  /** An open comment dialog: what it is about and the context when it was started. */
  composing: { target: CommentTarget; context: CommentContext } | null;
  /** A narrow (phone) screen: one view at a time, touch-sized controls. */
  mobile: boolean;
  /** Width of the track header column; the automation overview's gutter matches it. */
  headerW: number;
  /** Bumped by anything that should make the canvases redraw without a state change of their own. */
  redraw: number;
}

const storedComments = localStorage.getItem('daw-comments') === 'open';
const storedVolume = Number(localStorage.getItem('daw-monitor-volume') ?? 80);

export const useDaw = create<DawState>(() => ({
  authConfig: null, me: undefined, pid: null, info: null, members: [], sharing: null, libraryOpen: false,
  project: null, canUndo: false, canRedo: false, registry: null,
  sel: { track: null, clip: null },
  playing: false, loop: null,
  tab: 'mixer', mobileView: 'arrange', autoView: 'all', autoTarget: 'volume',
  view: { ppb: 22, scrollX: 0, free: false },
  connected: false, audioOn: false, recording: false,
  midiStatus: 'off', midiDevices: [], midiOff: JSON.parse(localStorage.getItem('daw-midi-off') || '[]'), midiSeen: {},
  midiQuantize: localStorage.getItem('daw-midi-quantize') || 'Off',
  localMonitor: localStorage.getItem('daw-local-monitor') !== '0', localReady: false, localProblem: '',
  monitorVolume: Number.isFinite(storedVolume) ? Math.max(0, Math.min(100, storedVolume)) : 80,
  monitorMuted: localStorage.getItem('daw-monitor-muted') === '1',
  clipboard: null, comments: [], commentsOpen: storedComments, composing: null,
  mobile: false, headerW: 250, redraw: 0,
}));

export const get = () => useDaw.getState();
export const set = (p: Partial<DawState> | ((s: DawState) => Partial<DawState>)) => useDaw.setState(p);
export const bumpRedraw = () => set((s) => ({ redraw: s.redraw + 1 }));

/** Piano-roll editing state. The selection is kept as keys (`nkey`), not objects: the local note
 *  copies are rebuilt from the server's after every edit, and a key still finds the same note. */
export interface RollLive {
  ppb: number; rowH: number; grid: number; lastLen: number;
  notes: Note[] | null; drag: unknown; sel: Set<string>; selClip: string | null;
  hover: Note | null; centered: string | null;
}

export const live = {
  /** Where the transport was at `at` (performance.now()); nowTick() extrapolates from it. */
  transport: { tick: 0, at: 0 },
  ws: null as WebSocket | null,
  audio: null as { ctx: AudioContext; node: AudioWorkletNode; gain?: GainNode } | null,
  peaks: {} as Record<string, { seconds: number; peaks: number[] } | 'loading'>,
  /** A control is being dragged: rebuilding the DOM under it would end the gesture. */
  sliderBusy: 0,
  roll: { ppb: 90, rowH: 15, grid: 240, lastLen: 240, notes: null, drag: null, sel: new Set<string>(), selClip: null, hover: null, centered: null } as RollLive,
  /** Shift as seen by the keyboard; some embedded views drop the modifier flags on mouse events. */
  shift: false,
  /** Cmd or Ctrl is down: clip gestures leave the grid for fine steps. */
  fine: false,
  /** Every selected clip. `sel.clip` is the one the editors show; read this through selClips(). */
  clips: new Set<string>(),
};

export const nkey = (n: Note) => `${n.pitch}:${n.start}:${n.length}`;

// --------------------------------------------------------------- frame loop
type FrameFn = (now: number) => void;
const frameFns = new Set<FrameFn>();
/** Run `fn` on every animation frame until the returned function is called. */
export function onFrame(fn: FrameFn) { frameFns.add(fn); return () => { frameFns.delete(fn); }; }
export function runFrame(now: number) { for (const f of frameFns) f(now); }

// ------------------------------------------------------------ probe channel
type ProbeFn = (ev: { devices: import('../lib/types').ProbeReading[] }) => void;
const probeFns = new Set<ProbeFn>();
export function onProbe(fn: ProbeFn) { probeFns.add(fn); return () => { probeFns.delete(fn); }; }
export function emitProbe(ev: { devices: import('../lib/types').ProbeReading[] }) { for (const f of probeFns) f(ev); }
const reconnectFns = new Set<() => void>();
/** Called each time the socket (re)connects, so subscriptions like probes can be sent again. */
export function onReconnect(fn: () => void) { reconnectFns.add(fn); return () => { reconnectFns.delete(fn); }; }
export function emitReconnect() { for (const f of reconnectFns) f(); }

