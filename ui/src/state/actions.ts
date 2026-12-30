// Everything that talks to the server, and the gestures shared between views. The server owns
// the project; edits become the same commands agents use (POST /api/commands).
import { createElement as h, Fragment } from 'react';
import type { Comment, CommentTarget, HistoryEntry, Note, Project, Tab, Track } from '../lib/types';
import { PPQ, beats, meter, pitchName, posText, songEnd, trackKind } from '../lib/util';
import { askText, confirm, errMsg, toast } from '../lib/ui';
import { binary, client, ok } from '../api/client';
import { MixSession } from './mix';
import { bumpRedraw, emitReconnect, get, live, nkey, set } from './store';
import { midiRecording, startMidiRecord, stopMidiRecord } from './midi';
import { engineNote, enginePanic, engineTransport, exportWav, followTransport, heardTick, latencyHint, mySession, noteRoundTrip, offerToRender, relayedNote, renderJob, setSession, startEngine, stopEngine } from './engine';

// ---------------------------------------------------------------- lookups
export const project = () => get().project;
export const track = (id: string | null | undefined): Track | undefined => (id ? get().project?.tracks.find((t) => t.id === id) : undefined);
export function findClip(id: string | null | undefined) {
  const p = get().project;
  if (p && id) for (const t of p.tracks) { const c = t.clips.find((c) => c.id === id); if (c) return [t, c] as const; }
  return [null, null] as const;
}

// --------------------------------------------------------------------- api
// Every call is typed from the OpenAPI spec (see api/client.ts). The song endpoints are scoped to
// the project open in the editor: /api/projects/{pid}/...
export { NotAuthorised } from '../api/client';
/** Who an actor name (in history, comments, events) is: you, another contributor, or an agent.
 *  The server labels people's edits with their display name and agents with their own name. */
export function actorKind(actor: string | undefined | null): 'me' | 'person' | 'agent' {
  const s = get();
  if (actor && s.me && actor === s.me.name) return 'me';
  if (actor && s.members.some((m) => !m.pending && (m.name === actor || m.email === actor))) return 'person';
  return 'agent';
}
/** The project open in the editor (song calls fail without one). */
export function pid() { const p = get().pid; if (!p) throw new Error('No project is open.'); return p; }
const inProject = () => ({ params: { path: { pid: pid() } } });
type TransportBody = { action: 'play' | 'stop' | 'seek' | 'loop' | 'status' | 'panic'; position?: number; from?: number; to?: number };
/** Move the shared transport. It says which editor moved it (this one's socket session), so its
 *  echo does not move the engine here again; the round trip also tells how late the server's
 *  news of other people's moves arrives. */
export const transportCall = async (body: TransportBody) => {
  const t0 = performance.now(), session = mySession();
  const r = await ok(client.POST('/api/projects/{pid}/transport', { ...inProject(), body: session ? { ...body, session } : body }));
  noteRoundTrip(performance.now() - t0);
  return r;
};
export const songPeaks = async (path: string) => ok(client.GET('/api/projects/{pid}/peaks', { params: { path: { pid: pid() }, query: { path } } }));
export const getWebhook = async () => ok(client.GET('/api/projects/{pid}/webhook', inProject()));
export const putWebhook = async (url: string) => ok(client.POST('/api/projects/{pid}/webhook', { ...inProject(), body: { url } }));
export const revertToComment = async (cid: string) => ok(client.POST('/api/projects/{pid}/comments/{cid}/revert', { params: { path: { pid: pid(), cid } }, body: {} }));
export const postComment = async (body: { text: string; target?: Record<string, unknown>; context?: Record<string, unknown>; source?: string }) => ok(client.POST('/api/projects/{pid}/comments', { ...inProject(), body }));
export const getHistory = async () => ok(client.GET('/api/projects/{pid}/history', inProject()));
/** Where a rendered file of this project can be downloaded or played. */
export function renderUrl(url: string | undefined, file: string) {
  return url && url.startsWith('/api/') ? url : `/api/projects/${encodeURIComponent(pid())}/renders/${encodeURIComponent(file)}`;
}

/** Put a WAV file in the project folder; returns its path there. */
export async function upload(name: string, body: Blob | ArrayBuffer): Promise<{ path: string }> {
  return ok(client.POST('/api/projects/{pid}/upload', { params: { path: { pid: pid() }, query: { name } }, ...binary(body) }));
}

/** Apply commands as one undo step. Returns the results array, or null on error (shown as a notification). */
/** What a command reports back: the ids of what it created (a clip, a track, a device…). */
export type CommandResult = { clip?: string; track?: string; device?: string; [key: string]: unknown };

export async function cmd(...commands: Record<string, unknown>[]): Promise<CommandResult[] | null> {
  try {
    const r = await ok(client.POST('/api/projects/{pid}/commands', { ...inProject(), body: { commands } }));
    await fetchProject();
    return r.results;
  } catch (e) { toast(errMsg(e), 'err', 7000); return null; }
}

// ------------------------------------------------------------ project sync
let fetching: Promise<void> | null = null;
export function fetchProject() {
  if (fetching) return fetching;
  if (!get().pid) return Promise.resolve(); // closed meanwhile: nothing to refresh
  fetching = (async () => {
    try {
      const asked = pid();
      const d = await ok(client.GET('/api/projects/{pid}/state', inProject())) as unknown as { project: Project; can_undo: boolean; can_redo: boolean; transport?: { playing: boolean; tick: number; loop_range: [number, number] | null } };
      if (get().pid !== asked) return; // the editor moved on to another project meanwhile
      const s = get(); const patch: Partial<ReturnType<typeof get>> = { project: d.project, canUndo: d.can_undo, canRedo: d.can_redo };
      if (d.transport && !live.transport.at) {
        live.transport = { tick: d.transport.tick, at: performance.now() };
        patch.playing = d.transport.playing; patch.loop = d.transport.loop_range;
      }
      const has = (id: string | null) => !!id && d.project.tracks.some((t) => t.id === id);
      const hasClip = (id: string | null) => !!id && d.project.tracks.some((t) => t.clips.some((c) => c.id === id));
      let selTrack = has(s.sel.track) ? s.sel.track : null;
      const selClip = hasClip(s.sel.clip) ? s.sel.clip : null;
      if (!selTrack) selTrack = d.project.tracks[0]?.id || null;
      patch.sel = { track: selTrack, clip: selClip };
      if (!live.roll.drag) live.roll.notes = null;
      set(patch);
      get().mix?.sync(d.project);
      document.title = d.project.name + ' — Web DAW';
    } finally { fetching = null; }
  })();
  return fetching;
}

// --------------------------------------------------------------- websocket
let wsRetry: number | undefined;
export function connect() {
  clearTimeout(wsRetry);
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  const project = get().pid; if (!project) return; // the project was closed meanwhile (a pending reconnect)
  const ws = new WebSocket(`${proto}://${location.host}/api/projects/${encodeURIComponent(project)}/ws`);
  ws.binaryType = 'arraybuffer';
  live.ws = ws;
  ws.onopen = () => {
    set({ connected: true });
    emitReconnect();
    get().mix?.refresh();
    fetchProject().then(fetchComments);
  };
  ws.onclose = () => { if (live.ws !== ws) return; set({ connected: false }); wsRetry = window.setTimeout(connect, 1500); };
  ws.onmessage = (e) => {
    if (typeof e.data !== 'string') return;
    const ev = JSON.parse(e.data);
    if (ev.type === 'hello') {
      // this browser's session; it offers to render for agents when it has the engine
      setSession(ev.session);
      void offerToRender((m) => (live.ws === ws ? (ws.send(JSON.stringify(m)), true) : false));
    } else if (ev.type === 'transport') {
      // the shared transport moved (here, elsewhere, or an agent): the engine here plays along
      const was = get().playing;
      live.transport = { tick: ev.tick, at: performance.now() };
      const loop = ev.loop || null, cur = get().loop;
      if (was !== ev.playing || JSON.stringify(loop) !== JSON.stringify(cur)) set((s) => ({ playing: ev.playing, loop, view: was !== ev.playing ? { ...s.view, free: false } : s.view }));
      followTransport(ev.playing, ev.tick, loop, ev.by);
      if (was && !ev.playing && rec.on && rec.frames) stopRecord();
      if (was && !ev.playing && midiRecording()) stopMidiRecord();
    } else if (ev.type === 'note') {
      relayedNote(ev);
    } else if (ev.type === 'panic') {
      enginePanic();
    } else if (ev.type === 'render_job') {
      void renderJob(ev);
    } else if (ev.type === 'project' || ev.type === 'resync') {
      const hh = ev.history as HistoryEntry | undefined;
      // someone else's edit (another contributor, or an agent) is announced; your own is not
      const who = hh ? actorKind(hh.actor) : 'me';
      if (hh && who !== 'me') toast(h(Fragment, null, h('b', null, hh.actor), ' ', hh.label), who === 'agent' ? 'agent' : '');
      fetchProject();
      if (ev.type === 'resync') get().mix?.refresh();
    } else if (ev.type === 'branches') {
      get().mix?.refresh();
    } else if (ev.type === 'comment') {
      gotComment(ev.comment);
    } else if (ev.type === 'reaction') {
      const c = ev.comment as Comment, r = c.reaction!, said = c.text.length > 80 ? c.text.slice(0, 80) + '…' : c.text;
      gotComment(c);
      const answer = c.reply && c.reply.time === r.time && c.reply.by === r.by ? c.reply.text : '';
      const excerpt = answer ? `: ${answer.slice(0, 180)}${answer.length > 180 ? '…' : ''}` : '';
      toast(r.reaction === 'eyes'
        ? h(Fragment, null, '👀 ', h('b', null, r.by), answer ? ` replied to the comment “${said}”${excerpt}` : ` is looking at the comment “${said}”`)
        : h(Fragment, null, '✓ ', h('b', null, r.by), ` cleared the comment “${said}”${answer ? ' and replied' + excerpt : ''}`), 'agent', 7000);
    } else if (ev.type === 'render') {
      const url = `${renderUrl(ev.url, ev.file)}?t=${Date.now()}`;
      toast(h('div', null,
        'Rendered ', h('a', { href: url, download: ev.file, style: { color: 'var(--mantine-color-cyan-4)' } }, ev.file),
        actorKind(ev.actor) !== 'me' ? h(Fragment, null, ' by ', h('b', null, ev.actor)) : null,
        h('audio', { controls: true, src: url, style: { display: 'block', width: '100%', marginTop: 6 } })), '', 60000);
    }
  };
}
/** Close the project's socket for good (leaving the project): no reconnecting. */
export function disconnect() {
  clearTimeout(wsRetry);
  const ws = live.ws; live.ws = null;
  if (ws) { ws.onclose = null; ws.onmessage = null; try { ws.close(); } catch { /* already closed */ } }
  set({ connected: false });
}
export function wsSend(obj: unknown) {
  const ws = live.ws; if (!ws || ws.readyState !== 1) return false;
  ws.send(JSON.stringify(obj)); return true;
}

// ------------------------------------------------------------------- audio
let audioStarting: Promise<void> | null = null;
export function audioOn() {
  if (live.audio) return Promise.resolve();
  // cleared once settled (not inside startAudio: when it fails at once, its own `finally` would
  // run before the promise is stored here, leaving a stale one that blocks every later attempt)
  if (!audioStarting) audioStarting = startAudio().finally(() => { audioStarting = null; });
  return audioStarting;
}
async function startAudio() {
    let ctx: AudioContext | null = null;
    try {
      const p = get().project; if (!p) return;
      ctx = new AudioContext({ sampleRate: p.sample_rate, latencyHint: latencyHint() });
      // the listening volume sits between the engine and the speakers
      const gain = ctx.createGain();
      // the Full mix plays its own auditions: the song stays silent meanwhile
      gain.gain.value = get().mix ? 0 : monitorGain();
      gain.connect(ctx.destination);
      // the song is played here, by the engine in this browser (the server makes no sound)
      const node = await startEngine(ctx, gain);
      if (!node) { ctx.close(); toast('This server does not provide the audio engine (/engine/daw.wasm), so nothing can play here.', 'err', 9000); return; }
      if (ctx.state === 'suspended') await ctx.resume().catch(() => {});
      live.audio = { ctx, node, gain };
      set({ audioOn: true });
    } catch (e) { ctx?.close(); toast('Could not start audio: ' + errMsg(e), 'err'); }
}
/** Gain for the listening volume: a squared curve, so the slider feels even to the ear (100 = unity). */
export function monitorGain() {
  const s = get();
  return s.monitorMuted ? 0 : Math.pow(s.monitorVolume / 100, 2);
}
function applyMonitorGain() {
  const mix = get().mix;
  mix?.setGain(monitorGain());
  const a = live.audio; if (!a?.gain) return;
  // Don't mix shared playback into the private audition, or stop anyone else's playback.
  a.gain.gain.setTargetAtTime(mix ? 0 : monitorGain(), a.ctx.currentTime, 0.015);
}
export function openMix() {
  const { mix, recording, project } = get();
  if (mix) return mix;
  if (recording || !project) return null;
  const session = new MixSession(pid(), project, monitorGain(), fetchProject);
  set({ mix: session }); applyMonitorGain();
  return session;
}
export function closeMix() {
  const { mix } = get(); if (!mix) return;
  mix.dispose(); set({ mix: null }); applyMonitorGain();
}
export function toggleMix() { if (get().mix) closeMix(); else openMix(); }
/** Set how loud the live audio plays in this browser (0–100). Moving it up unmutes. */
export function setMonitorVolume(v: number) {
  const volume = Math.round(Math.max(0, Math.min(100, v)));
  set({ monitorVolume: volume, monitorMuted: false });
  localStorage.setItem('daw-monitor-volume', String(volume));
  localStorage.setItem('daw-monitor-muted', '0');
  applyMonitorGain();
}
export function toggleMonitorMute() {
  const muted = !get().monitorMuted;
  set({ monitorMuted: muted });
  localStorage.setItem('daw-monitor-muted', muted ? '1' : '0');
  applyMonitorGain();
}
export function audioOff() {
  if (!live.audio) return;
  stopEngine();
  live.audio.ctx.close(); live.audio = null;
  set({ audioOn: false });
}
/** Play a note now, here, and in the other listeners' browsers (the server relays it). */
export function liveNote(trackId: string, pitch: number, velocity: number, on: boolean) {
  engineNote(trackId, pitch, velocity, on);
  wsSend({ type: 'note', track: trackId, pitch, velocity, on });
}
export function audition(trackId: string, pitch: number, velocity = 100, ms = 280) {
  audioOn().then(() => {
    liveNote(trackId, pitch, velocity, true);
    setTimeout(() => liveNote(trackId, pitch, 0, false), ms);
  });
}

// --------------------------------------------------------------- transport
/** The position being heard: from the engine here when it plays, else the shared transport's. */
export function nowTick() {
  const heard = heardTick();
  if (heard !== null) return heard;
  const t = live.transport, s = get(), p = s.project;
  if (!s.playing || !p) return t.tick;
  let tick = t.tick + (performance.now() - t.at) / 1000 * p.tempo / 60 * PPQ;
  const loop = s.loop;
  if (loop && tick >= loop[1]) tick = loop[0] + ((tick - loop[0]) % (loop[1] - loop[0]));
  return Math.max(0, tick);
}
// Transport actions move the engine here at once, and the shared transport on the server, which
// tells every listener (this one included: its echo is within the engine's slack, so not heard).
export async function play() {
  const mix = get().mix; if (mix) return mix.play();
  await audioOn();
  // at the end of the song (and not looping) the server would stop again at once: start from the top
  const p = get().project;
  if (p && !get().loop && nowTick() >= songEnd(p)) await seek(0);
  engineTransport({ play: true });
  await transportCall({ action: 'play' }).catch((e) => toast(errMsg(e), 'err'));
}
export async function stop() {
  const mix = get().mix; if (mix) return mix.stop();
  // stopping when already stopped goes back to the start, as the server does
  engineTransport(get().playing ? { play: false } : { play: false, seek: 0 });
  await transportCall({ action: 'stop' }).catch((e) => toast(errMsg(e), 'err'));
}
export const togglePlay = () => (get().mix || !get().playing ? play() : stop());
export async function seek(tick: number) {
  live.transport = { tick, at: performance.now() };
  engineTransport({ seek: tick });
  set((s) => ({ redraw: s.redraw + 1 }));
  await transportCall({ action: 'seek', position: tick / PPQ }).catch(() => {});
}
export async function toggleLoop() {
  const mix = get().mix; if (mix) return mix.toggleLoop();
  try {
    if (get().loop) { engineTransport({ loop: null }); await transportCall({ action: 'loop' }); set({ loop: null }); return; }
    const [, c] = findClip(get().sel.clip);
    const p = get().project!;
    const from = c ? c.start : 0, to = c ? c.start + c.length : songEnd(p);
    engineTransport({ loop: [from, to] });
    await transportCall({ action: 'loop', from: from / PPQ, to: to / PPQ });
    set({ loop: [from, to] });
  } catch (e) { toast(errMsg(e), 'err'); }
}
/** Loop a span (ticks); the playhead jumps into it if it is outside. Shared by every ruler. */
export async function setLoop(a: number, b: number) {
  try {
    engineTransport({ loop: [a, b] });
    await transportCall({ action: 'loop', from: a / PPQ, to: b / PPQ });
    set({ loop: [a, b] });
    const now = nowTick(); if (now < a || now >= b) await seek(a);
  } catch (e) { toast(errMsg(e), 'err'); }
}
export async function clearLoop() {
  if (!get().loop) return;
  try { engineTransport({ loop: null }); await transportCall({ action: 'loop' }); set({ loop: null }); } catch (e) { toast(errMsg(e), 'err'); }
}
/** Snap a tick to the arrangement's grid: a beat when beats are wide enough on screen, else a bar. */
/** Snap to the bar or beat in view; `fine` snaps to 1/16, and 'free' to 5 ticks (about 1/200 of a beat). */
export function snapTick(tick: number, fine: boolean | 'free' = false) {
  const p = get().project!; const m = meter(p);
  const grid = fine === 'free' ? 5 : fine ? PPQ / 4 : (m.beat / PPQ * get().view.ppb >= 14 ? m.beat : m.bar);
  return Math.max(0, Math.round(tick / grid) * grid);
}
/** End of a drag on a ruler: a click places the playhead, a drag loops the span. */
export async function rulerRelease(d: { t0: number; t1: number; moved: boolean }, fine: boolean) {
  if (!d.moved) { await seek(snapTick(d.t0, live.fine ? 'free' : true)); return; } // Cmd or Ctrl+click: off the 1/16 grid, for a fine cut
  const p = get().project!; const m = meter(p);
  const grid = fine ? PPQ / 4 : (m.beat / PPQ * get().view.ppb >= 14 ? m.beat : m.bar);
  const a = snapTick(Math.min(d.t0, d.t1), fine); let b = snapTick(Math.max(d.t0, d.t1), fine);
  if (b - a < grid) b = a + grid;
  await setLoop(a, b);
}

// ------------------------------------------------------------ view (time axis)
export const tx = (tick: number) => tick / PPQ * get().view.ppb - get().view.scrollX;
export const xt = (x: number) => (x + get().view.scrollX) / get().view.ppb * PPQ;
/** Scroll the arrangement sideways by hand. While playing this stops the view following the
 *  playhead until the playhead is on screen again. */
export function scrollTimeline(px: number) { set((s) => ({ view: { ...s.view, scrollX: Math.max(0, px), free: s.playing ? true : s.view.free } })); }
/** Zoom the time axis around a point `x` pixels into it. */
export function zoomTimeline(factor: number, x: number) {
  const tick = xt(x);
  set((s) => { const ppb = Math.max(3, Math.min(240, s.view.ppb * factor)); return { view: { ...s.view, ppb, scrollX: Math.max(0, tick / PPQ * ppb - x) } }; });
}
export function zoomToFit(width: number) {
  const p = get().project; if (!p) return;
  set((s) => ({ view: { ...s.view, ppb: Math.max(3, (width - 30) / (songEnd(p) / PPQ)), scrollX: 0 } }));
}
/** Wheel over a time axis: Ctrl+wheel zooms around the pointer, which is `x` pixels into the axis;
 *  Shift+wheel, a sideways swipe, or the plain wheel when `plainScrolls` scrolls. Anything else is
 *  left to the browser. */
export function wheelTime(e: WheelEvent, x: number, plainScrolls: boolean) {
  if (e.ctrlKey || e.metaKey) { e.preventDefault(); zoomTimeline(e.deltaY < 0 ? 1.15 : 1 / 1.15, x); }
  else if (e.shiftKey || Math.abs(e.deltaX) > Math.abs(e.deltaY) || plainScrolls) {
    e.preventDefault();
    scrollTimeline(get().view.scrollX + (Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY));
  }
}

// --------------------------------------------------------- selection & tabs
export function selectTrack(id: string) { if (get().sel.track !== id) set((s) => ({ sel: { ...s.sel, track: id } })); }
/** Every selected clip id. `sel.clip` is set in many places: a clip that is not in the set yet
 *  becomes the whole selection, so only Shift+click (toggleClipSelected) builds one of several. */
export function selClips() {
  const s = live.clips, id = get().sel.clip;
  if (!id) s.clear(); else if (!s.has(id)) { s.clear(); s.add(id); }
  for (const c of [...s]) if (!findClip(c)[1]) s.delete(c);
  return s;
}
/** Shift+click: add a clip to the selection, or take it out again. */
export function toggleClipSelected(id: string) {
  const s = selClips();
  if (s.has(id)) { s.delete(id); if (get().sel.clip === id) selectClip([...s].pop() || null); else bumpRedraw(); }
  else { s.add(id); selectClip(id); }
}
/** Leave one clip selected, whatever was selected before. */
export function selectOnlyClip(id: string) { live.clips.clear(); live.clips.add(id); selectClip(id); bumpRedraw(); }
export function selectClip(id: string | null) {
  if (get().sel.clip === id) return;
  live.roll.notes = null;
  set((s) => ({ sel: { ...s.sel, clip: id } }));
}
export function setTab(tab: Tab) { closeMix(); set({ tab, mobileView: 'panel' }); }
/** Open the Automation tab's editor on one control ("volume", "pan" or "<device id>:<param>"). */
export function openAutomation(trackId: string, target: string) {
  if (!track(trackId)) return;
  selectTrack(trackId);
  set({ autoTarget: target, autoView: 'edit', tab: 'auto', mobileView: 'panel' });
}

// ------------------------------------------------------------- history
export async function undo(all = false): Promise<void> {
  try { await ok(client.POST('/api/projects/{pid}/undo', { ...inProject(), body: { all } })); await fetchProject(); }
  catch (e) {
    const msg = errMsg(e);
    if (!all && /Use all=true|is no longer the latest|nothing to undo; the latest/.test(msg)) {
      if (await confirm('Undo', msg.replace(/Undo with all=true.*|Use all=true.*/, '') + ' Undo the latest change anyway?', 'Undo it')) return undo(true);
    } else toast(msg, 'err');
  }
}
export async function redo() { try { await ok(client.POST('/api/projects/{pid}/redo', { ...inProject(), body: {} })); await fetchProject(); } catch (e) { toast(errMsg(e), 'err'); } }

// ---------------------------------------------------------------- tracks
export async function addTrack(kind: 'synth' | 'drums' | 'audio' | 'bus', preset?: string) {
  const names = { synth: preset ? preset.replace(/_/g, ' ') : 'Synth', drums: 'Drums', audio: 'Audio', bus: 'Bus' };
  const c: Record<string, unknown> = { cmd: 'add_track', name: names[kind].replace(/\b\w/g, (ch) => ch.toUpperCase()) };
  if (kind === 'audio' || kind === 'bus') c.kind = kind; else { c.instrument = kind; if (preset) c.preset = preset; }
  const res = await cmd(c); if (res?.[0]?.track) selectTrack(res[0].track);
}
export async function renameTrack(t: Track) {
  const n = await askText('Rename track', 'Track name', t.name);
  if (n && n !== t.name) cmd({ cmd: 'set_track', track: t.id, name: n });
}
export async function removeTrack(t: Track) {
  if (await confirm('Delete track', `Delete track “${t.name}” and its clips?`, 'Delete', true)) cmd({ cmd: 'remove_track', track: t.id });
}
export const setTrack = (t: Track, fields: Record<string, unknown>) => cmd({ cmd: 'set_track', track: t.id, ...fields });

// ------------------------------------------------------------------ clips
/** Cut the selected clip at the playhead: on the nearest 1/16, or with Cmd or Ctrl held, in 5-tick steps. */
export function splitClip(fine?: unknown) {
  const [, c] = findClip(get().sel.clip); if (!c) return;
  const grid = (typeof fine === 'boolean' ? fine : live.fine) ? 5 : PPQ / 4, at = Math.round(nowTick() / grid) * grid;
  if (at <= c.start || at >= c.start + c.length) { toast('Move the playhead inside the selected clip to split it there (tap or click the ruler).'); return; }
  cmd({ cmd: 'split_clip', clip: c.id, at: at / PPQ });
}
export function toggleClipMute() { const [, c] = findClip(get().sel.clip); if (c) cmd(...[...selClips()].map((id) => ({ cmd: 'set_clip', clip: id, muted: !c.muted }))); }
export function removeSelectedClip() { const ids = [...selClips()]; if (ids.length) cmd(...ids.map((id) => ({ cmd: 'remove_clip', clip: id }))); }
/** The clipboard holds a snapshot of the clip, so a cut clip can be pasted any number of times. */
export function copyClip(cut = false) {
  const [t, c] = findClip(get().sel.clip); if (!t || !c) return;
  set({ clipboard: { clip: JSON.parse(JSON.stringify(c)), track: t.id } });
  if (cut) cmd({ cmd: 'remove_clip', clip: c.id });
  else toast(h(Fragment, null, 'Copied ', h('b', null, c.name), '. Paste puts it at the playhead, on the selected track.'), '', 2500);
}
export const pasteKind = () => { const cb = get().clipboard; return cb ? (cb.clip.audio ? 'audio' : 'instrument') : null; };
/** Without arguments: at the playhead, on the selected track if it can hold the clip, else on the track it came from. */
export async function pasteClip(at: number | null = null, trackId: string | null = null) {
  const cb = get().clipboard;
  if (!cb) { toast('Nothing to paste: copy or cut a clip first.'); return; }
  const kind = pasteKind();
  const t = (trackId ? [trackId] : [get().sel.track, cb.track]).map((id) => track(id)).find((t) => t && t.kind === kind);
  if (!t) { toast(`This is ${kind === 'audio' ? 'an audio' : 'a note'} clip: select ${kind === 'audio' ? 'an audio' : 'an instrument'} track to paste it on.`); return; }
  const start = at ?? (get().playing ? snapTick(nowTick()) : Math.max(0, Math.round(nowTick())));
  const r = await cmd({ cmd: 'paste_clip', track: t.id, start: start / PPQ, data: cb.clip });
  if (!r) return;
  live.roll.notes = null;
  set({ sel: { track: t.id, clip: r[0]?.clip ?? null } });
  // the playhead moves to the end of the pasted clip, so pasting again continues from there
  if (at === null && !get().playing) await seek(start + cb.clip.length);
}
export async function duplicateClip() {
  const [, c] = findClip(get().sel.clip); if (!c) return;
  const r = await cmd({ cmd: 'duplicate_clip', clip: c.id, start: (c.start + c.length) / PPQ });
  if (r?.[0]?.clip) selectClip(r[0].clip);
}
export async function addClipAt(t: Track, tick: number) {
  if (t.kind !== 'instrument') { toast(t.kind === 'audio' ? 'Audio clips come from a WAV file: use “Import audio” in the command palette, or record.' : 'Clips go on instrument or audio tracks.'); return; }
  const m = meter(get().project!); const start = Math.floor(tick / m.bar) * m.bar;
  const res = await cmd({ cmd: 'add_clip', track: t.id, start: start / PPQ, length: (m.bar * 4) / PPQ });
  if (res?.[0]?.clip) { selectClip(res[0].clip); setTab('roll'); }
}

// ------------------------------------------------------------------ peaks
export function peaksFor(path: string) {
  const p = live.peaks[path];
  if (p) return p === 'loading' ? null : p;
  live.peaks[path] = 'loading';
  songPeaks(path)
    .then((d) => { live.peaks[path] = d; set((s) => ({ redraw: s.redraw + 1 })); })
    .catch(() => { live.peaks[path] = { seconds: 0, peaks: [] }; });
  return null;
}

// -------------------------------------------------------- render, import
/** Export the song as a WAV file, rendered here by the engine in this browser. */
export const doRender = () => exportWav();
export function importAudio() {
  const t = track(get().sel.track);
  if (!t || t.kind !== 'audio') { toast('Select an audio track first (add one with “+ Audio”).'); return; }
  const inp = document.createElement('input'); inp.type = 'file'; inp.accept = '.wav,audio/wav';
  inp.onchange = async () => {
    const f = inp.files?.[0]; if (!f) return;
    try {
      const d = await upload(f.name, f);
      const m = meter(get().project!);
      await cmd({ cmd: 'add_audio_clip', track: t.id, path: d.path, start: Math.round(nowTick() / m.bar) * m.bar / PPQ });
    } catch (e) { toast(errMsg(e), 'err', 8000); }
  };
  inp.click();
}

// -------------------------------------------------------------- recording
const rec = { on: false, chunks: [] as Float32Array[][], frames: 0, stream: null as MediaStream | null, src: null as MediaStreamAudioSourceNode | null, startTick: null as number | null, track: '' };
// the record button: notes from MIDI onto an instrument track, sound from the microphone onto an audio track
export const toggleRecord = () => {
  if (rec.on) return stopRecord();
  if (midiRecording()) return stopMidiRecord();
  if (get().mix) return toast('Return to the arrangement to record.');
  return track(get().sel.track)?.kind === 'instrument' ? startMidiRecord() : startRecord();
};
export async function startRecord() {
  const t = track(get().sel.track);
  if (!t || t.kind !== 'audio') { toast('Select a track to record onto: an audio track for the microphone, an instrument track for a MIDI keyboard.'); return; }
  if (!navigator.mediaDevices?.getUserMedia) { toast('The microphone is not available here: browsers only allow it over HTTPS or on localhost.', 'err', 8000); return; }
  try {
    await audioOn(); if (!live.audio) return;
    const stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false } });
    const ctx = live.audio.ctx; const src = ctx.createMediaStreamSource(stream);
    await ctx.audioWorklet.addModule(new URL('/worklet.js', location.origin).href);
    const node = new AudioWorkletNode(ctx, 'recorder', { numberOfInputs: 1, numberOfOutputs: 0 });
    Object.assign(rec, { on: true, chunks: [], frames: 0, stream, src, startTick: null, track: t.id });
    node.port.onmessage = (e) => {
      if (!rec.on || !get().playing) return; // capture starts with the transport
      const n = e.data[0].length, p = get().project!;
      // the first sample of this batch was heard n frames (plus input latency) ago
      if (rec.startTick === null) rec.startTick = Math.max(0, nowTick() - (n / ctx.sampleRate + (ctx.baseLatency || 0)) * p.tempo / 60 * PPQ);
      rec.chunks.push(e.data); rec.frames += n;
    };
    src.connect(node);
    set({ recording: true });
    if (!get().playing) await play();
  } catch (e) { toast('Could not record: ' + errMsg(e), 'err', 8000); }
}
function encodeWav(chunks: Float32Array[][], frames: number, sampleRate: number) {
  const ch = chunks[0].length; const buf = new ArrayBuffer(44 + frames * ch * 4); const v = new DataView(buf);
  const str = (o: number, s: string) => { for (let i = 0; i < s.length; i++) v.setUint8(o + i, s.charCodeAt(i)); };
  str(0, 'RIFF'); v.setUint32(4, 36 + frames * ch * 4, true); str(8, 'WAVE'); str(12, 'fmt '); v.setUint32(16, 16, true);
  v.setUint16(20, 3, true); v.setUint16(22, ch, true); v.setUint32(24, sampleRate, true); v.setUint32(28, sampleRate * ch * 4, true); v.setUint16(32, ch * 4, true); v.setUint16(34, 32, true);
  str(36, 'data'); v.setUint32(40, frames * ch * 4, true);
  let o = 44;
  for (const c of chunks) for (let i = 0; i < c[0].length; i++) for (let k = 0; k < ch; k++) { v.setFloat32(o, c[k][i], true); o += 4; }
  return buf;
}
export async function stopRecord() {
  if (!rec.on) return;
  rec.on = false; set({ recording: false });
  try { rec.src?.disconnect(); rec.stream?.getTracks().forEach((t) => t.stop()); } catch { /* already gone */ }
  if (get().playing) await stop();
  if (!rec.frames || !live.audio) { toast('Nothing was recorded.'); return; }
  try {
    const sr = live.audio.ctx.sampleRate;
    const name = `take-${new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14)}.wav`;
    const d = await upload(name, encodeWav(rec.chunks, rec.frames, sr));
    const r = await cmd({ cmd: 'add_audio_clip', track: rec.track, path: d.path, start: (rec.startTick || 0) / PPQ });
    if (r?.[0]?.clip) { selectClip(r[0].clip); setTab('roll'); toast(h(Fragment, null, `Recorded ${(rec.frames / sr).toFixed(1)} s to `, h('b', null, d.path), '. Alt-drag the clip to nudge its timing if needed.')); }
  } catch (e) { toast('Saving the recording failed: ' + errMsg(e), 'err', 8000); }
  rec.chunks = [];
}

// ---------------------------------------------------------------- comments
// A comment is about a target: what a menu was opened on, or the current selection. The server
// posts it to the configured webhook and keeps it beside the project, with its target and
// context, which is what the Comments section lists and links back to. Positions are in
// quarter-note beats from the start of the song, as in commands, with bar.beat beside them.
const spanOf = (a: number, b: number) => { const p = get().project!; return { from: beats(a), to: beats(b), from_pos: posText(p, a), to_pos: posText(p, b) }; };
export const T = {
  project: (): CommentTarget => ({ kind: 'project', label: `Project “${get().project!.name}”` }),
  track: (t: Track): CommentTarget => ({ kind: 'track', label: `Track “${t.name}”`, track: t.id, name: t.name, type: trackKind(t) }),
  clip: (t: Track, c: Track['clips'][number]): CommentTarget => { const p = get().project!; return { kind: 'clip', label: `Clip “${c.name}” on ${t.name}, ${posText(p, c.start)}–${posText(p, c.start + c.length)}`, clip: c.id, name: c.name, track: t.id, ...spanOf(c.start, c.start + c.length) }; },
  range: (a: number, b: number): CommentTarget => { const p = get().project!; return { kind: 'range', label: `Bars ${posText(p, a)}–${posText(p, b)}`, ...spanOf(a, b) }; },
  at: (tick: number, t?: Track | null): CommentTarget => { const p = get().project!; return { kind: 'position', label: `${t ? t.name + ' at ' : 'Position '}${posText(p, tick)}`, ...(t ? { track: t.id } : {}), at: beats(tick), pos: posText(p, tick) }; },
  // note times are inside the clip; from/to place the group in the song
  notes: (t: Track, clip: Track['clips'][number], notes: Note[]): CommentTarget => {
    const p = get().project!;
    const a = clip.start + Math.min(...notes.map((n) => n.start)), b = clip.start + Math.max(...notes.map((n) => n.start + n.length));
    return {
      kind: 'notes', label: `${notes.length} note${notes.length > 1 ? 's' : ''} in “${clip.name}” on ${t.name}, ${posText(p, a)}–${posText(p, b)}`, clip: clip.id, track: t.id, ...spanOf(a, b), count: notes.length,
      notes: [...notes].sort((x, y) => x.start - y.start || x.pitch - y.pitch).slice(0, 256).map((n) => ({ pitch: n.pitch, name: pitchName(n.pitch), start: beats(n.start), length: beats(n.length), velocity: n.velocity })),
    };
  },
};
/** What a comment made without a menu is about: selected notes, else the selected clip, the loop, the selected track. */
export function selectionTarget(): CommentTarget {
  const s = get();
  if (s.mix) {
    const slice = s.mix.state.getState().slice;
    if (!slice) return T.project();
    const [a, b] = slice, range = T.range(a, b);
    return { ...range, label: `Full mix · ${range.label}`, from: a / PPQ, to: b / PPQ };
  }
  const [t, c] = findClip(s.sel.clip);
  if (s.tab === 'roll' && t && c && !c.audio && live.roll.sel.size) {
    const notes = (live.roll.notes || c.notes).filter((n) => live.roll.sel.has(nkey(n)));
    if (notes.length) return T.notes(t, c, notes);
  }
  if (t && c) return T.clip(t, c);
  if (s.loop) return T.range(...s.loop);
  const tr = track(s.sel.track);
  return tr ? T.track(tr) : T.project();
}
export function openComment(target: CommentTarget) {
  const s = get(), loop = s.loop;
  if (s.mix) {
    const slice = s.mix.state.getState().slice;
    set({ composing: { target, context: { tab: 'mix', playhead: s.mix.position() / PPQ,
      selection: { track: null, clip: null, loop: slice ? [slice[0] / PPQ, slice[1] / PPQ] : null } } } });
    return;
  }
  // what was selected when the comment was started, whatever the target is (ids only: the
  // receiver can read the project itself; the loop and playhead are not in it)
  set({ composing: { target, context: { playhead: beats(nowTick()), tab: s.tab, selection: { track: s.sel.track, clip: s.sel.clip, loop: loop ? [beats(loop[0]), beats(loop[1])] : null } } } });
}
export async function fetchComments() {
  try { set({ comments: (await ok(client.GET('/api/projects/{pid}/comments', inProject()))).comments as unknown as Comment[] }); } catch { /* shown elsewhere */ }
}
/** Put the song back to how it was when the comment was made, after asking. Undo takes it back. */
export async function revertComment(c: Comment) {
  const since = c.revision != null && get().project ? get().project!.revision - c.revision : 0;
  const yes = await confirm('Revert to before this comment',
    `The song goes back to how it was when this comment was made${since > 0 ? `: ${since} change${since > 1 ? 's' : ''} since then, by anyone, ${since > 1 ? 'are' : 'is'} taken back` : ''}. Undo (Ctrl+Z) brings ${since > 1 ? 'them' : 'it'} back.`, 'Revert', true);
  if (!yes) return;
  try { gotComment(await revertToComment(c.id) as unknown as Comment); await fetchProject(); toast('The song is back to how it was before the comment. Undo brings the changes back.'); }
  catch (e) { toast(errMsg(e), 'err', 7000); }
}
export function gotComment(c: Comment) {
  set((s) => { const list = [...s.comments]; const i = list.findIndex((x) => x.id === c.id); if (i < 0) list.push(c); else list[i] = c; return { comments: list }; });
}
export function setCommentsOpen(open: boolean) {
  localStorage.setItem('daw-comments', open ? 'open' : 'closed');
  set({ commentsOpen: open });
  if (open) fetchComments();
}
export const hookHost = (u: string) => { try { return new URL(u).host; } catch { return u; } };
export async function setWebhook() {
  try {
    const cur = (await getWebhook()).url || '';
    const u = await askText('Comment webhook', 'Address comments are sent to (leave empty to turn comments off)', cur, 'https://example.com/hook');
    if (u === null || u.trim() === cur) return;
    const got = (await putWebhook(u.trim())).url;
    toast(got ? h(Fragment, null, 'Comments now go to ', h('b', null, hookHost(got)), '.') : 'Comment webhook removed.');
  } catch (e) { toast(errMsg(e), 'err', 7000); }
}

/** Put the interface back where a comment was made: the track and clip selected then, the loop,
 *  the playhead and the tab, with what the comment is about picked out. Whatever has been deleted
 *  since is named in a notification; the rest is still restored. */
export async function showComment(c: Comment) {
  const tg = c.target || ({} as CommentTarget), cx = c.context || {}, sel = cx.selection || ({} as NonNullable<typeof cx.selection>);
  if (cx.tab === 'mix') {
    const mix = openMix();
    if (mix && tg.kind === 'range' && tg.from != null && tg.to != null) {
      const a = Math.max(0, Math.round(tg.from * PPQ)), b = Math.min(mix.end, Math.round(tg.to * PPQ));
      if (b > a) { mix.fit(); mix.select([a, b]); }
    }
    return;
  }
  closeMix();
  const gone: string[] = [];
  const t = track(tg.track) || track(sel.track);
  if (tg.track && !track(tg.track)) gone.push('its track');
  const clip = tg.clip ? findClip(tg.clip)[1] : findClip(sel.clip)[1];
  if (tg.clip && !clip) gone.push('its clip');
  if (t) selectTrack(t.id);
  if ((clip?.id || null) !== get().sel.clip && (clip || tg.clip || cx.selection)) selectClip(clip?.id || null);
  const loop = tg.kind === 'range' ? [tg.from!, tg.to!] : sel.loop;
  try {
    if (loop && loop[1] > loop[0]) { await transportCall({ action: 'loop', from: loop[0], to: loop[1] }); set({ loop: [loop[0] * PPQ, loop[1] * PPQ] }); }
    const at = tg.kind === 'position' ? tg.at : cx.playhead ?? tg.from;
    if (at != null && !get().playing) await seek(at * PPQ);
  } catch (e) { toast(errMsg(e), 'err'); }
  // bring the place into view in the arrangement
  const where = tg.from ?? tg.at ?? cx.playhead ?? null;
  if (where != null) { const x = tx(where * PPQ); if (x < 0 || x > (arrangeWidth() - 60)) set((s) => ({ view: { ...s.view, scrollX: Math.max(0, where * s.view.ppb - 60), free: s.playing } })); }
  const tabs: Tab[] = ['mixer', 'devices', 'roll', 'auto', 'history', 'agents'];
  const known = (n: unknown): n is Tab => typeof n === 'string' && tabs.includes(n as Tab);
  const tab: Tab | null = tg.kind === 'notes' && clip ? 'roll' : tg.kind === 'automation' ? 'auto' : tg.device ? 'devices' : known(cx.tab) ? cx.tab : tg.kind === 'clip' && clip ? 'roll' : null;
  if (tg.kind === 'automation' && t && tg.param) set({ autoTarget: tg.param, autoView: 'edit' });
  if (tab) setTab(tab);
  if (tg.kind === 'notes' && clip) {
    const want = new Set((tg.notes || []).map((n) => `${n.pitch}:${Math.round(n.start * PPQ)}:${Math.round(n.length * PPQ)}`));
    const found = clip.notes.filter((n) => want.has(nkey(n)));
    if (found.length) { live.roll.selClip = clip.id; live.roll.sel = new Set(found.map(nkey)); revealNotes(found); }
    if (found.length < want.size) gone.push(found.length ? `${want.size - found.length} of its ${want.size} notes` : want.size > 1 ? 'its notes' : 'its note');
  }
  if (tg.device && t) {
    // the device rack renders after the tab switch; give it a frame
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    const card = document.querySelector<HTMLElement>(`[data-device="${CSS.escape(tg.device)}"]`);
    if (!card) gone.push('its device');
    else {
      const knobs = Object.keys(tg.params || {}).map((n) => card.querySelector<HTMLElement>(`[data-param="${CSS.escape(n)}"]`)).filter((x): x is HTMLElement => !!x);
      card.scrollIntoView({ block: 'nearest', inline: 'center' });
      for (const el of knobs.length ? knobs : [card]) { el.classList.remove('flash'); void el.offsetWidth; el.classList.add('flash'); }
    }
  }
  set((s) => ({ redraw: s.redraw + 1 }));
  if (gone.length) toast(`Since this comment, ${gone.join(' and ')} ${gone.length > 1 || /notes$/.test(gone[0]) ? 'have' : 'has'} been changed or deleted.`, '', 6000);
}

// Hooks the views register so shared code can reach them without importing them.
let arrangeWidthFn = () => 800;
export const arrangeWidth = () => arrangeWidthFn();
export function registerArrangeWidth(fn: () => number) { arrangeWidthFn = fn; }
let revealNotesFn: (notes: Note[]) => void = () => {};
/** Scroll the piano roll so these notes are in view (the roll registers this). */
export const revealNotes = (notes: Note[]) => revealNotesFn(notes);
export function registerRevealNotes(fn: (notes: Note[]) => void) { revealNotesFn = fn; }
