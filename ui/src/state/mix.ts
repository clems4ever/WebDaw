// One private monitor per open Full mix. Only apply() writes to the song.
import { createStore } from 'zustand/vanilla';
import { client, HttpError, ok, type Schemas } from '../api/client';
import type { Project } from '../lib/types';
import { clamp, PPQ, songEnd } from '../lib/util';
import { errMsg, toast } from '../lib/ui';
import * as monitor from './monitor';

export type Range = [number, number];
export type Branch = Schemas['SliceBranch'];
export const rangeOf = (g: Branch): Range => [Math.round(g.spec.from * PPQ), Math.round(g.spec.to * PPQ)];
export const seconds = (p: Project, tick: number) => tick * 60 / (PPQ * p.tempo);
const same = (a: Range | null, b: Range) => a && a[0] === b[0] && a[1] === b[1];
interface Take { group: Branch; index: number }
const keyOf = (t: Take) => `${t.group.id}:${t.index}`;
interface State {
  view: Range; slice: Range | null; varying: boolean; solo: string[];
  groups: Branch[]; agent: boolean; focus: string | null; picked: number;
  playing: boolean; loop: boolean; heard: boolean; applying: boolean;
  progress: number | null; error: string;
}
type Entry = ReturnType<typeof monitor.phrase> & { size: number };
const limit = 96 * 1024 * 1024;

export class MixSession {
  private context?: AudioContext;
  private output?: GainNode;
  private player?: monitor.Player;
  private cursor = 0;
  private disposed = false;
  private overview?: AbortController;
  private generation = new AbortController();
  private refreshId = 0;
  private clips = new Map<string, Entry>();
  private size = 0;
  private warmed = new Map<string, AbortController>();
  private queue = Promise.resolve();
  private waves = new Map<string, monitor.Wave>();
  full: monitor.Wave;
  readonly state = createStore<State>(() => ({
    view: [0, 0], slice: null, varying: false, solo: [], groups: [], agent: false, focus: null, picked: -1,
    playing: false, loop: false, heard: false, applying: false, progress: null, error: '',
  }));
  private get = this.state.getState;
  private set = this.state.setState;

  constructor(readonly pid: string, private project: Project, private gain: number, private reload: () => Promise<void>) {
    this.full = monitor.waveform(this.sample(this.end));
    this.fit(); this.mapSong(); this.refresh();
  }
  get end() { return songEnd(this.project); }
  get focused() { const s = this.get(); return s.groups.find(g => g.id === s.focus); }
  private sample(tick: number) { return Math.round(seconds(this.project, tick) * this.project.sample_rate); }
  private short([a, b]: Range) { return seconds(this.project, b - a) <= 16; }
  private request(mode: monitor.Preview['mode'], [a, b]: Range, take?: Take): monitor.Preview {
    return { mode, revision: this.project.revision, from: a / PPQ, to: b / PPQ, variation: take?.group.takes[take.index].command };
  }
  private report(e: unknown) {
    if (this.disposed || (e instanceof DOMException && e.name === 'AbortError')) return;
    if (e instanceof HttpError && e.status === 409) this.reload();
    toast(errMsg(e), 'err');
  }
  setGain(gain: number) {
    this.gain = gain;
    if (this.output) this.output.gain.setTargetAtTime(gain, this.output.context.currentTime, 0.015);
  }
  dispose() {
    this.disposed = true; this.stop(); this.context?.close();
    this.overview?.abort(); this.generation.abort(); this.refreshId++;
    this.warmed.forEach(c => c.abort()); this.clips.clear();
  }

  // One overview on open. Keep it across edits; refresh only auditioned regions.
  async mapSong() {
    this.overview?.abort();
    const { signal } = this.overview = new AbortController();
    const full = this.full;
    full.updated = new Uint8Array(full.peaks.length);
    this.set({ progress: 0, error: '' });
    try {
      await monitor.read(this.project, this.request('peaks', [0, this.end]), signal, (peaks, pos, frames) => {
        monitor.writePeaks(full, peaks, pos, true);
        this.set({ progress: Math.min(1, (pos + peaks.length * 128) / frames) });
      });
      if (signal.aborted) return;
      full.max = full.peaks.reduce((max, v) => Math.max(max, v), 0);
      this.set({ progress: null });
    } catch (e) {
      if (!signal.aborted) this.set({ progress: null, error: errMsg(e) });
    } finally { if (!signal.aborted) full.updated = undefined; }
  }
  sync(next: Project) {
    if (this.project.revision === next.revision) return;
    const { playing, slice, view } = this.get(), old = this.project, oldEnd = this.end;
    this.stop(false); this.generation.abort(); this.generation = new AbortController();
    this.clips.clear(); this.size = 0;
    this.project = next;
    const end = this.end;
    if (oldEnd !== end || old.sample_rate !== next.sample_rate || old.tempo !== next.tempo) {
      this.overview?.abort(); this.set({ progress: null });
      const previous = this.full;
      this.full = monitor.waveform(this.sample(end));
      const ratio = old.sample_rate / next.sample_rate * next.tempo / old.tempo;
      for (let i = 0; i < this.full.peaks.length; i++) this.full.peaks[i] = previous.peaks[Math.floor(i * ratio)] || 0;
      this.full.max = previous.max;
    }
    this.cursor = clamp(this.cursor, 0, end);
    const crop = ([a, b]: Range): Range => [a, Math.min(end, b)];
    const range = slice && slice[0] < end ? crop(slice) : null;
    this.set({ view: same(view, [0, oldEnd]) || view[0] >= end ? [0, end] : crop(view), slice: range,
      focus: null, picked: -1, heard: false, ...(!range && { varying: false, solo: [] }) });
    this.refresh();
    if (playing) this.play();
    else if (range && this.short(range) && range[1] - range[0] < end) this.phrase(range).catch(() => {});
  }

  // Share in-flight requests and recently heard short phrases. Retain just
  // the thumbnails across song revisions, never the playable audio.
  wave(group: Branch, index: number) { return this.waves.get(keyOf({ group, index })); }
  private phrase(range: Range, take?: Take, listener?: monitor.Player, solo: string[] = []): Promise<monitor.Audio> {
    const key = JSON.stringify([range, take && keyOf(take), solo]);
    const cached = this.clips.get(key);
    if (cached) {
      this.clips.delete(key); this.clips.set(key, cached);
      if (listener) cached.listen(listener);
      return cached.promise;
    }
    const size = (this.sample(range[1]) - this.sample(range[0])) * 8;
    while (this.clips.size && this.size + size > limit) {
      const [old, entry] = this.clips.entries().next().value!;
      this.clips.delete(old); this.size -= entry.size;
    }
    const generation = this.generation.signal, branch = take && this.warmed.get(take.group.id);
    const signal = branch ? AbortSignal.any([generation, branch.signal]) : generation;
    const entry = monitor.phrase(this.project, { ...this.request('pcm', range, take), solo }, signal);
    if (listener) entry.listen(listener);
    const promise = entry.promise.then(async audio => {
      signal.throwIfAborted();
      if (take) {
        const reference = await this.phrase(range);
        signal.throwIfAborted();
        if (!monitor.different(reference, audio)) throw new Error('No audible change. Try another source or slice.');
        this.waves.set(keyOf(take), { peaks: audio.peaks, max: audio.max });
      } else if (!solo.length) monitor.writePeaks(this.full, audio.peaks, this.sample(range[0]));
      this.set({}); // redraw the waveform
      return audio;
    }).catch(e => {
      if (this.clips.get(key)?.promise === promise) { this.clips.delete(key); this.size -= size; }
      throw e;
    });
    this.clips.set(key, { promise, size, listen: entry.listen }); this.size += size;
    return promise;
  }

  position() {
    if (!this.player) return this.cursor;
    const [a, b] = this.get().slice || [0, this.end];
    const tick = this.cursor + this.player.elapsed() / seconds(this.project, 1);
    return this.player.loop ? a + (tick - a) % (b - a) : Math.min(b, tick);
  }
  stop(reset = true) {
    this.cursor = reset ? this.get().slice?.[0] ?? 0 : this.position();
    this.player?.stop(); this.player = undefined;
    this.set({ playing: false });
  }
  async play(index = this.get().picked) {
    const s = this.get(), group = this.focused;
    if (index >= 0 && !group?.takes[index]) return;
    this.stop(false);
    if (s.playing && index === s.picked) return;
    const [a, b] = s.slice || [0, this.end];
    const take = group && index >= 0 ? { group, index } : undefined;
    if ((!(s.playing && s.loop) && index !== s.picked) || this.cursor < a || this.cursor >= b) this.cursor = a;
    let p: monitor.Player | undefined;
    try {
      const ctx = this.context ??= new AudioContext({ sampleRate: this.project.sample_rate, latencyHint: 'interactive' });
      if (!this.output) { this.output = ctx.createGain(); this.output.gain.value = this.gain; this.output.connect(ctx.destination); }
      p = this.player = new monitor.Player(ctx, this.output, s.loop, seconds(this.project, this.cursor - a), () => this.stop());
      this.set({ playing: true, picked: index, heard: s.picked === index && s.heard });
      await ctx.resume();
      if (this.player !== p) return;
      if (s.slice && this.short(s.slice)) {
        await this.phrase(s.slice, take, p, s.solo);
        if (take && this.get().picked === index && this.get().focus === group?.id) this.set({ heard: true });
        return;
      }
      // Pace long selections and ordinary playback. Cancelling the response
      // stops the server as well, including while it is warming up.
      let from = Math.round(this.cursor);
      if (from >= b) from = a;
      const dest = take ? monitor.waveform(this.sample(b) - this.sample(a)) : this.full;
      if (take) this.waves.set(keyOf(take), dest);
      do {
        const offset = this.sample(from) - (take ? this.sample(a) : 0);
        await monitor.read(this.project, { ...this.request('live', [from, b], take), solo: s.solo }, p.signal, (samples, pos, frames, rate) => {
          const block = monitor.audio(samples, rate);
          p!.add(block.buffer, 0, false, pos + block.buffer.length === frames);
          if (!s.solo.length) { monitor.writePeaks(dest, block.peaks, pos + offset); this.set({ heard: !!take }); }
        });
        from = a;
      } while (this.player === p && s.loop);
    } catch (e) {
      if (p && this.player !== p) return;
      this.stop(false); this.report(e);
    }
  }
  toggleLoop() {
    const { playing, loop } = this.get(); this.stop(false); this.set({ loop: !loop });
    if (playing) this.play();
  }
  select(slice: Range | null, group?: Branch) {
    const s = this.get();
    const keep = this.player && s.picked < 0 && slice && same(s.slice, slice);
    if (!keep) { this.stop(); this.cursor = slice?.[0] ?? 0; }
    else if (s.solo.length) this.stop(false);
    this.set({ slice, varying: false, solo: [], focus: group?.id ?? null, picked: -1, heard: false });
    if (keep && s.solo.length) this.play();
  }
  seek(tick: number) {
    const resume = this.get().playing;
    this.select(null); this.cursor = tick;
    if (resume) this.play();
  }
  fit() { this.set({ view: [0, this.end] }); }
  zoom() { const { slice } = this.get(); if (slice) this.set({ view: slice }); }
  vary() {
    const { slice } = this.get(); if (!slice) return;
    this.select(slice);
    if (this.player && !this.player.loop) this.stop(false);
    this.set({ varying: true, loop: true });
    if (!this.player) this.play();
  }
  sources(range: Range, signal: AbortSignal) { return monitor.sources(this.project, this.request('sources', range), signal); }
  async solo(ids: string[]) {
    const { slice, varying, solo } = this.get();
    if (!slice || !varying) return;
    const current = this.player;
    this.set({ solo: ids });
    if (!current) return;
    // Leave the current combination sounding until its replacement is ready.
    try {
      if (this.short(slice)) await this.phrase(slice, undefined, undefined, ids);
      if (this.player !== current || this.get().solo !== ids) return;
      this.stop(false); this.play(-1);
    } catch (e) {
      if (this.player !== current || this.get().solo !== ids) return;
      this.set({ solo }); this.report(e);
    }
  }

  // Background completions never steal the current selection. Each new short
  // branch warms only once; later edits invalidate audio but do not re-render it.
  async refresh() {
    const request = ++this.refreshId;
    try {
      const { groups, agent } = await ok(client.GET('/api/projects/{pid}/branches', { params: { path: { pid: this.pid } } }));
      if (request !== this.refreshId || this.disposed) return;
      for (const [id, ctrl] of this.warmed) if (!groups.some(g => g.id === id)) {
        ctrl.abort(); this.warmed.delete(id);
        for (const key of this.waves.keys()) if (key.startsWith(id + ':')) this.waves.delete(key);
      }
      const s = this.get();
      if (s.focus && !groups.some(g => g.id === s.focus)) this.select(s.slice);
      this.set({ groups, agent });
      for (const group of groups) {
        if (!group.takes.length || this.warmed.has(group.id)) continue;
        const ctrl = new AbortController(), generation = this.generation;
        this.warmed.set(group.id, ctrl);
        const range = rangeOf(group);
        if (this.short(range)) this.queue = this.queue.then(async () => {
          for (const index of group.takes.keys()) {
            if (ctrl.signal.aborted || generation.signal.aborted) return;
            await this.phrase(range, { group, index }).catch(() => {});
          }
        });
      }
    } catch (e) { if (request === this.refreshId) this.report(e); }
  }
  async generate(body: Schemas['SliceSpec']) {
    const { slice } = this.get();
    try {
      await ok(client.POST('/api/projects/{pid}/branches', { params: { path: { pid: this.pid } }, body }));
      if (this.disposed) return;
      if (this.get().slice === slice && this.get().varying) this.select(slice);
      await this.refresh();
    } catch (e) { this.report(e); }
  }
  async discard() {
    const bid = this.get().focus; if (!bid) return;
    try {
      await ok(client.POST('/api/projects/{pid}/branches/{bid}/discard', { params: { path: { pid: this.pid, bid } } }));
      if (!this.disposed) await this.refresh();
    } catch (e) { this.report(e); }
  }
  async apply() {
    const { focus: bid, heard, applying, picked } = this.get();
    if (!bid || !heard || applying || picked < 0) return;
    this.set({ applying: true });
    try {
      await ok(client.POST('/api/projects/{pid}/branches/{bid}/apply', { params: { path: { pid: this.pid, bid } },
        body: { take: picked + 1, expected_revision: this.project.revision } }));
      if (this.disposed) return;
      await this.reload();
      toast(`Applied variation ${picked + 1}. Undo with Ctrl+Z.`);
    } catch (e) { this.report(e); }
    finally { this.set({ applying: false }); }
  }
  key(e: KeyboardEvent) {
    const s = this.get();
    if (e.key === 'Escape') this.select(null);
    else if (e.key === 'Home') { e.preventDefault(); this.stop(); }
    else if (e.key.toLowerCase() === 'l') this.toggleLoop();
    else if (this.focused && /^[0-8]$/.test(e.key) && (!this.player || +e.key - 1 !== s.picked)) this.play(+e.key - 1);
  }
}
