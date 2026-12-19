// Local monitoring: notes played live (a MIDI keyboard) are heard from an engine running in
// this browser, instead of making the round trip to the server and back through its audio
// stream (the network both ways, the server's lead and the stream's jitter buffer: easily
// 200 ms). The engine is the server's own, compiled to WebAssembly (wasm/), so the instrument
// sounds the same; it plays in an AudioWorklet beside the stream, through the same listening
// volume, and only ever plays live notes: it holds the project but never runs its transport,
// so the song itself still comes from the server, once.
//
// It covers tracks whose sound needs nothing but the project: built-in instruments and effects.
// A track that plays files (a sampler) or hosts a CLAP plugin (native code, on the server) keeps
// the server path. Notes heard here are not sent to the server, so other listeners do not hear
// them; recording is done in this browser either way.
import type { Project, Track } from '../lib/types';
import { get, live, set, useDaw } from './store';

const BASE = '/engine/';

const local = {
  node: null as AudioWorkletNode | null,
  starting: null as Promise<boolean> | null,
  /** The engine is not served here (or failed to start): stay on the server path. */
  unavailable: '' as string,
  /** The audio context it was started in (a new one after audio off and on). */
  ctx: null as AudioContext | null,
  sent: null as Project | null,
  unsub: null as null | (() => void),
};

/** Whether this listener wants live notes played here (remembered per browser). */
export const localWanted = () => get().localMonitor;
export function setLocalMonitor(on: boolean) {
  localStorage.setItem('daw-local-monitor', on ? '1' : '0');
  set({ localMonitor: on });
  if (on) void startLocal(); else stopLocal();
}

/** Load the engine into the current audio context; false if it cannot be (and why, in the store). */
export function startLocal(): Promise<boolean> {
  const a = live.audio;
  if (!a || !localWanted() || local.unavailable) return Promise.resolve(false);
  if (local.node && local.ctx === a.ctx) return Promise.resolve(true);
  local.starting ??= (async () => {
    try {
      const res = await fetch(BASE + 'daw.wasm');
      if (!res.ok) throw new Error(`the engine is not served here (${res.status})`);
      const module = await WebAssembly.compile(await res.arrayBuffer());
      await a.ctx.audioWorklet.addModule(BASE + 'worklet.js');
      if (live.audio !== a) return false; // audio was turned off meanwhile
      const p = get().project;
      const node = new AudioWorkletNode(a.ctx, 'daw-engine', { numberOfInputs: 0, outputChannelCount: [2], processorOptions: { module, project: p ? JSON.stringify(p) : null } });
      node.port.onmessage = (e) => { if (e.data?.type === 'error') console.warn('local engine:', e.data.message); };
      node.connect(a.gain ?? a.ctx.destination);
      Object.assign(local, { node, ctx: a.ctx, sent: p });
      // the project changes (edits, a collaborator's, an agent's): the engine follows
      local.unsub = useDaw.subscribe((s) => { if (s.project && s.project !== local.sent) { local.sent = s.project; local.node?.port.postMessage({ type: 'load', project: JSON.stringify(s.project) }); } });
      set({ localReady: true, localProblem: '' });
      return true;
    } catch (e) {
      local.unavailable = e instanceof Error ? e.message : String(e);
      set({ localReady: false, localProblem: local.unavailable });
      return false;
    } finally { local.starting = null; }
  })();
  return local.starting;
}

/** Audio went off (or local monitoring was turned off): drop the engine. */
export function stopLocal() {
  local.unsub?.(); local.unsub = null;
  try { local.node?.disconnect(); } catch { /* already gone */ }
  Object.assign(local, { node: null, ctx: null, sent: null });
  set({ localReady: false });
}

/** Why a track cannot be played here, or '' if it can. */
export function localGap(t: Track | undefined): string {
  if (!t) return 'no track';
  const devs = [t.instrument, ...t.effects].filter(Boolean) as NonNullable<Track['instrument']>[];
  if (devs.some((d) => d.kind.startsWith('clap:'))) return 'it hosts a plugin, which runs on the server';
  if (devs.some((d) => d.sample || (Array.isArray(d.zones) && d.zones.length))) return 'it plays samples, which are on the server';
  return '';
}

/** Whether live notes for this track are played here right now. */
export function playsLocally(trackId: string): boolean {
  const ready = !!local.node && local.ctx === live.audio?.ctx;
  return ready && localWanted() && !localGap(get().project?.tracks.find((t) => t.id === trackId));
}

export function localNote(track: string, pitch: number, velocity: number, on: boolean) {
  local.node?.port.postMessage({ type: 'note', track, pitch, velocity, on });
}

/** A control being dragged: the local engine hears it too (the server hears it through the socket). */
export function localParams(device: string, params: Record<string, number>) {
  if (!local.node) return;
  for (const [name, value] of Object.entries(params)) local.node.port.postMessage({ type: 'param', device, name, value });
}

/** Test hook. */
export const _local = local;
