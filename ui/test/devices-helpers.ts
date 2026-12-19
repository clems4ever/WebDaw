// Helpers for the device rack and mixer tests.
import { runFrame, set } from '../src/state/store';
import { drag, frames, mouse, pointer, rect, tick, until, wheel } from './render';
import { server } from './server';
import { FakeWorkletNode } from './setup';

export const setCommands = () => server.commands.filter((c) => c.cmd === 'set_device');
/** The engine's worklet node (the player in this browser), once audio is on. */
export const engineNode = () => FakeWorkletNode.all.filter((n) => n.name === 'daw-engine').at(-1);
/** What the app posted to the engine, by type ('param', 'note', 'track', 'probes'…). */
export const toEngine = (type: string) => ((engineNode()?.port.posted ?? []) as any[]).filter((m) => m?.type === type);
/** Knob previews: heard at once by the engine here (one message per parameter). */
export const paramMsgs = () => toEngine('param');
export const settle = async () => { await tick(30); await frames(2); };

/** Where a display can be grabbed: hover a fine grid with the mouse and keep the spots where
 *  the cursor says so, spread out (farthest-point sampling) to at most `max` of them. */
export function grabSpots(cv: HTMLCanvasElement, max = 24) {
  const r = rect(cv); const hits: { x: number; y: number }[] = [];
  for (let y = r.top + 1; y < r.bottom - 1; y += 3) for (let x = r.left + 1; x < r.right - 1; x += 3) {
    pointer('pointermove', { x, y }, { buttons: 0 }, cv);
    if (cv.style.cursor && cv.style.cursor !== 'default') hits.push({ x, y });
  }
  pointer('pointerleave', { x: r.left - 5, y: r.top - 5 }, { buttons: 0 }, cv);
  if (!hits.length) return [];
  const out = [hits[Math.floor(hits.length / 2)]];
  const d = (a: { x: number; y: number }, b: { x: number; y: number }) => Math.hypot(a.x - b.x, a.y - b.y);
  while (out.length < max) {
    let best = hits[0], bd = -1;
    for (const h of hits) { const m = Math.min(...out.map((o) => d(o, h))); if (m > bd) { bd = m; best = h; } }
    if (bd < 6) break;
    out.push(best);
  }
  return out;
}
/** Drag from every grabbable spot of a display; returns the commands that resulted. */
export async function sweep(cv: HTMLCanvasElement, opts: { dx?: number; dy?: number; max?: number } = {}) {
  const { dx = 18, dy = -14, max = 24 } = opts;
  const before = server.commands.length;
  for (const p of grabSpots(cv, max)) {
    await drag(cv, p, { x: p.x + dx, y: p.y + dy }, { steps: 3 });
    await settle();
  }
  pointer('pointerleave', { x: 0, y: 0 }, { buttons: 0 }, cv);
  await settle();
  return server.commands.slice(before);
}
/** Double-click and turn the wheel on every grabbable spot. */
export async function poke(cv: HTMLCanvasElement, wheelDelta = -120) {
  const before = server.commands.length;
  for (const p of grabSpots(cv)) {
    mouse('dblclick', p, {}, cv);
    wheel(cv, p, { deltaY: wheelDelta }); wheel(cv, p, { deltaY: -wheelDelta / 3 });
  }
  await tick(420); await settle();
  return server.commands.slice(before);
}
/** Run the app's frame loop (App does this in the real interface). */
export function runFrames() {
  let on = true;
  const f = (t: number) => { if (!on) return; runFrame(t); requestAnimationFrame(f); };
  requestAnimationFrame(f);
  return () => { on = false; };
}

/** Fill the field of the open Mantine dialog and submit it. */
export async function answerModal(value: string) {
  // the newest dialog (an earlier one may still be fading out)
  const input = await until(() => [...document.querySelectorAll<HTMLInputElement>('.mantine-Modal-content input')].filter((i) => i.isConnected).pop()) as HTMLInputElement;
  setInput(input, value);
  input.form!.requestSubmit();
  await settle(); await tick(250);
}
/** Type into a React-controlled input. */
export function setInput(input: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
}
export async function cancelModal() {
  const btn = await until(() => [...document.querySelectorAll<HTMLButtonElement>('.mantine-Modal-content button')].filter((b) => b.textContent === 'Cancel').pop()) as HTMLButtonElement;
  btn.click(); await settle(); await tick(250);
}

export const selectTrack = (id: string) => set((s) => ({ sel: { ...s.sel, track: id } }));

export const cardOf = (id: string) => document.querySelector<HTMLElement>(`[data-device="${CSS.escape(id)}"]`)!;
export async function clickEl(el: Element) { (el as HTMLElement).click(); await settle(); }
