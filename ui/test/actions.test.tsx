import { beforeEach, describe, expect, test, vi } from 'vitest';
import * as A from '../src/state/actions';
import '../src/state/session'; // sends the browser to sign in on 401, as in the app
import { get, live, nkey, onProbe, onReconnect, set } from '../src/state/store';
import { levels, stepMeters, toDb } from '../src/lib/meters';
import { notifications } from '@mantine/notifications';
import { renderUI, loadSong, tick, until } from './render';
import { BOB, ME, PID, server, SONG } from './server';
import { FakeAudioContext, FakeWorker, FakeWorkletNode } from './setup';
import { _engine } from '../src/state/engine';

/** The engine's worklet node (the player), and what the app posted to it, by type. */
const engineNode = () => FakeWorkletNode.all.filter((n) => n.name === 'daw-engine').at(-1)!;
const posted = (n: FakeWorkletNode, type: string) => n.port.posted.filter((m: any) => m?.type === type) as any[];

const lastTransport = () => [...server.calls].reverse().find((c) => c.song === '/transport')?.body;
const notes = () => [...document.querySelectorAll('.mantine-Notification-root')].map((n) => n.textContent || '');

beforeEach(async () => { await renderUI(<div />); await loadSong(); });

describe('project sync', () => {
  test('loads the project, the transport and a default selection', () => {
    const s = get();
    expect(s.project!.tracks.length).toBe(8);
    expect(s.sel.track).toBe('drums');
    expect(s.canUndo).toBe(true);
  });
  test('drops a selection that no longer exists', async () => {
    set({ sel: { track: 'gone', clip: 'gone/clip' } });
    await A.fetchProject();
    expect(get().sel).toEqual({ track: 'drums', clip: null });
  });
  test('concurrent fetches share one request', async () => {
    const n = server.calls.length;
    await Promise.all([A.fetchProject(), A.fetchProject()]);
    expect(server.calls.length - n).toBe(1);
  });
  test('lookups', () => {
    expect(A.track('bass')!.name).toBe('Bass');
    expect(A.track(null)).toBeUndefined();
    expect(A.findClip('vox/take')[0]!.id).toBe('vox');
    expect(A.findClip('nope')).toEqual([null, null]);
    expect(A.project()!.name).toBe('Test Song');
  });
});

describe('api', () => {
  test('an expired session sends the browser to sign in, coming back here', async () => {
    history.replaceState(null, '', '/p/p1?x=1');
    server.failures[SONG + '/history'] = [401, 'no'];
    await expect(A.getHistory()).rejects.toBeInstanceOf(A.NotAuthorised);
    expect(get().me).toBeNull();
    expect(location.pathname + location.search).toBe('/login?next=%2Fp%2Fp1%3Fx%3D1');
  });
  test('errors carry the server message; without one, the status', async () => {
    server.failures[SONG + '/history'] = [400, 'bad thing'];
    await expect(A.getHistory()).rejects.toThrow('bad thing');
    const realFetch = globalThis.fetch;
    globalThis.fetch = async () => new Response('oops', { status: 502, statusText: 'Bad Gateway' });
    await expect(A.getHistory()).rejects.toThrow('oops');
    globalThis.fetch = async () => new Response('', { status: 503, statusText: '' });
    await expect(A.getHistory()).rejects.toThrow('request failed (503)');
    globalThis.fetch = realFetch;
  });
  test('song calls need an open project', () => {
    set({ pid: null });
    expect(() => A.pid()).toThrow('No project is open.');
  });
  test('cmd applies commands, refreshes, and reports failures', async () => {
    const r = await A.cmd({ cmd: 'set_track', track: 'bass', mute: true });
    expect(r).toEqual([{ clip: 'bass/new', track: 'bass' }]);
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'bass', mute: true });
    server.failures[SONG + '/commands'] = [400, 'unknown field'];
    expect(await A.cmd({ cmd: 'x' })).toBeNull();
    await until(() => notes().some((t) => t.includes('unknown field')));
  });
  test('upload sends the file and returns its path', async () => {
    expect((await A.upload('a.wav', new Blob(['x']))).path).toBe('audio/a.wav');
    server.failures[SONG + '/upload'] = [400, 'too big'];
    await expect(A.upload('b.wav', new Blob(['x']))).rejects.toThrow('too big');
  });
});

describe('socket', () => {
  beforeEach(async () => { A.connect(); await until(() => get().connected); });
  test('connects, and reconnect listeners run', async () => {
    const fn = vi.fn(); const off = onReconnect(fn);
    A.connect(); await until(() => fn.mock.calls.length > 0); off();
    expect(new URL(server.ws.url).pathname).toBe(SONG + '/ws');
    expect(server.ws.url).not.toContain('token');
  });
  test('the shared transport moves the playhead and loop, and the engine here follows it', async () => {
    await A.audioOn();
    const node = engineNode();
    server.emit({ type: 'transport', playing: true, tick: 960, loop: [0, 3840] });
    expect(get().playing).toBe(true);
    expect(get().loop).toEqual([0, 3840]);
    expect(posted(node, 'loop').at(-1)).toEqual({ type: 'loop', range: [0, 3840] });
    // the event left the server a moment ago: the engine goes where the song is by now
    const seek = posted(node, 'seek').at(-1);
    expect(seek.tick).toBeGreaterThan(960); expect(seek.tick).toBeLessThan(960 + 400);
    expect(posted(node, 'play').at(-1)).toEqual({ type: 'play', on: true });
    // the engine reports where it is; an echo of the same position does not move it again
    node.port.onmessage!({ data: { type: 'pos', tick: 1000, playing: true, time: 0 } } as MessageEvent);
    const seeks = posted(node, 'seek').length;
    server.emit({ type: 'transport', playing: true, tick: 1010, loop: [0, 3840] });
    expect(posted(node, 'seek').length).toBe(seeks);
    server.emit({ type: 'transport', playing: false, tick: 0, loop: null });
    expect(get().loop).toBeNull();
    expect(posted(node, 'play').at(-1)).toEqual({ type: 'play', on: false });
    expect(posted(node, 'seek').at(-1)).toEqual({ type: 'seek', tick: 0 });
  });
  test('our own transport moves are not made twice: their echo does not move the engine back', async () => {
    await A.audioOn();
    const node = engineNode();
    server.emit({ type: 'hello', session: 6 });
    await A.play();
    // the move says who made it, and the engine here moved at once
    expect(lastTransport()).toEqual({ action: 'play', session: 6 });
    expect(posted(node, 'play').at(-1)).toEqual({ type: 'play', on: true });
    node.port.onmessage!({ data: { type: 'pos', tick: 900, playing: true, time: 0 } } as MessageEvent);
    const seeks = posted(node, 'seek').length;
    // its echo, a round trip later, names the position when the server got it: not followed
    server.emit({ type: 'transport', playing: true, tick: 0, loop: null, by: 6 });
    expect(posted(node, 'seek').length).toBe(seeks);
    // someone else's move is followed
    server.emit({ type: 'transport', playing: true, tick: 7680, loop: null, by: 9 });
    expect(posted(node, 'seek').at(-1).tick).toBeGreaterThanOrEqual(7680);
    // an echo that finds the engine in another state corrects it, still without moving it
    node.port.onmessage!({ data: { type: 'pos', tick: 7700, playing: false, time: 0 } } as MessageEvent);
    const n = posted(node, 'seek').length;
    server.emit({ type: 'transport', playing: true, tick: 0, loop: null, by: 6 });
    expect(posted(node, 'play').at(-1)).toEqual({ type: 'play', on: true });
    expect(posted(node, 'seek').length).toBe(n);
  });
  test('an engine that cannot keep up switches to its light devices, and phones start with them', async () => {
    await A.audioOn();
    let node = engineNode();
    // a computer: full devices, the smallest buffers
    expect(node.opts.processorOptions.light).toBe(false);
    expect(FakeAudioContext.last!.opts?.latencyHint).toBe('interactive');
    const now = vi.spyOn(performance, 'now');
    const pos = (time: number, wall: number, playing = true) => { now.mockReturnValue(wall); node.port.onmessage!({ data: { type: 'pos', tick: 0, playing, time } } as MessageEvent); };
    // the audio clock keeps up with the page's: nothing happens
    pos(0, 1000); pos(1.5, 2500); pos(3.1, 4100);
    expect(posted(node, 'light')).toHaveLength(0);
    // stopped, or the context not running: not measured
    pos(3.2, 9000, false);
    FakeAudioContext.last!.state = 'suspended'; pos(3.3, 9100); FakeAudioContext.last!.state = 'running';
    expect(posted(node, 'light')).toHaveLength(0);
    // it falls behind (the sound stops for seconds): the light devices, said once, and remembered
    pos(10, 20000); pos(11, 23500);
    expect(posted(node, 'light')).toEqual([{ type: 'light', on: true }]);
    expect(_engine.light).toBe(true);
    await until(() => notes().some((t) => t.includes('could not play the song in real time')));
    expect(localStorage.getItem('daw-light-engine')).toBe('1');
    pos(20, 40000); pos(21, 45000); // already light: no second switch
    expect(posted(node, 'light')).toHaveLength(1);
    now.mockRestore();
    // next time it starts light
    A.audioOff(); await A.audioOn(); node = engineNode();
    expect(node.opts.processorOptions.light).toBe(true);
    // a phone: light devices and bigger buffers from the start
    localStorage.removeItem('daw-light-engine');
    const real = window.matchMedia;
    window.matchMedia = ((q: string) => ({ ...real.call(window, q), matches: q.includes('pointer: coarse') })) as typeof window.matchMedia;
    try {
      A.audioOff(); await A.audioOn(); node = engineNode();
      expect(node.opts.processorOptions.light).toBe(true);
      expect(FakeAudioContext.last!.opts?.latencyHint).toBe('balanced');
    } finally { window.matchMedia = real; }
  });
  test('meters, device readings and missing files come from the engine', async () => {
    await A.audioOn();
    const node = engineNode();
    node.port.onmessage!({ data: { type: 'meters', meters: { bass: [0.5, 0.25] } } } as MessageEvent);
    node.port.onmessage!({ data: { type: 'meters', meters: { bass: [0.1, 0.9] } } } as MessageEvent);
    stepMeters(performance.now() + 1000);
    expect(levels.bass.db[0]).toBeCloseTo(toDb(0.5)); expect(levels.bass.db[1]).toBeCloseTo(toDb(0.9));
    const fn = vi.fn(); const off = onProbe(fn);
    node.port.onmessage!({ data: { type: 'probe', devices: [{ id: 'bass/eq', in: -6 }] } } as MessageEvent);
    off();
    expect(fn).toHaveBeenCalledWith(expect.objectContaining({ devices: [{ id: 'bass/eq', in: -6 }] }));
    // the project refers to a file the engine has not got: it is fetched from the server, once
    server.files['audio/take.wav'] = new Uint8Array([82, 73, 70, 70]);
    node.port.onmessage!({ data: { type: 'missing', files: ['audio/take.wav', 'audio/gone.wav'] } } as MessageEvent);
    await until(() => posted(node, 'file').length === 1);
    expect(posted(node, 'file')[0]).toMatchObject({ type: 'file', path: 'audio/take.wav' });
    expect(server.calls.filter((c) => c.song === '/file' && c.path.includes('take.wav'))).toHaveLength(1);
    // the player asks for audio it lacks: a worker prepares it (never the audio thread), once
    // however often it is asked meanwhile, and the player is handed the result
    expect(engineNode().port.posted.length).toBeGreaterThan(0);
    const workers = FakeWorker.all.length;
    node.port.onmessage!({ data: { type: 'need-audio', items: [{ path: 'audio/take.wav', stretch: 1 }, { path: 'audio/take.wav', stretch: 1.5 }] } } as MessageEvent);
    node.port.onmessage!({ data: { type: 'need-audio', items: [{ path: 'audio/take.wav', stretch: 1 }] } } as MessageEvent);
    await until(() => posted(node, 'audio').length === 1);
    expect(FakeWorker.all.length).toBe(workers + 1);
    const job = FakeWorker.all.at(-1)!;
    expect(job.url).toBe('/engine/audio-worker.js');
    expect(Object.keys(job.posted[0].files)).toEqual(['audio/take.wav']);
    expect(job.posted[0].sampleRate).toBe(FakeAudioContext.last!.sampleRate);
    expect(posted(node, 'audio')[0].entries.map((x: { key: string }) => x.key)).toEqual(['audio/take.wav']);
    expect(job.terminated).toBe(true);
    // a file the server does not have: nothing to prepare, nothing handed over
    node.port.onmessage!({ data: { type: 'need-audio', items: [{ path: 'audio/gone.wav', stretch: 1 }] } } as MessageEvent);
    await tick(50);
    expect(posted(node, 'audio')).toHaveLength(1);
    node.port.onmessage!({ data: { type: 'error', message: 'oops' } } as MessageEvent); // only logged
    // edits reach the engine as the project changes
    // the player is started in prepared-audio mode
    expect(node.opts.processorOptions.preparedAudio).toBe(true);
    const loads = posted(node, 'load').length;
    set({ project: { ...get().project!, revision: 42 } });
    expect(posted(node, 'load').length).toBe(loads + 1);
  });
  test('an agent edit refreshes the project and says who did it', async () => {
    const n = server.calls.filter((c) => c.song === '/state').length;
    server.emit({ type: 'project', history: { actor: 'claude', label: 'Add a bassline' } });
    await until(() => server.calls.filter((c) => c.song === '/state').length > n);
    await until(() => notes().some((t) => t.includes('claude') && t.includes('Add a bassline')));
  });
  test('your own edits are not announced; another contributor’s are, in the people style', async () => {
    set({ me: ME, members: server.members[PID] });
    server.emit({ type: 'project', history: { actor: ME.name, label: 'Moved a clip' } });
    server.emit({ type: 'project', history: { actor: BOB.name, label: 'Added a clip' } });
    await until(() => notes().some((t) => t.includes('Bob Moog') && t.includes('Added a clip')));
    expect(notes().some((t) => t.includes('Moved a clip'))).toBe(false);
    expect(A.actorKind(ME.name)).toBe('me'); expect(A.actorKind(BOB.email)).toBe('person'); expect(A.actorKind('claude')).toBe('agent'); expect(A.actorKind(undefined)).toBe('agent');
  });
  test('comments and reactions arrive', async () => {
    server.emit({ type: 'comment', comment: { id: 'c9', text: 'hi', author: 'human', time: 1 } });
    expect(get().comments.map((c) => c.id)).toEqual(['c9']);
    server.emit({ type: 'reaction', comment: { id: 'c9', text: 'x'.repeat(100), author: 'human', time: 1, reaction: { reaction: 'eyes', by: 'claude', time: 2 } } });
    expect(get().comments[0].reaction!.reaction).toBe('eyes');
    await until(() => notes().some((t) => t.includes('is looking at')));
    server.emit({ type: 'reaction', comment: { id: 'c9', text: 'short', author: 'human', time: 1, reaction: { reaction: 'cleared', by: 'claude', time: 3 } } });
    await until(() => notes().some((t) => t.includes('cleared the comment')));
    // a reply that comes with the reaction is announced, and kept on the comment
    server.emit({ type: 'reaction', comment: { id: 'c9', text: 'short', author: 'human', time: 1, reaction: { reaction: 'cleared', by: 'pi', time: 50 }, reply: { text: 'Done: -3 dB.', by: 'pi', time: 50 } } });
    await until(() => notes().some((t) => t.includes('cleared the comment “short” and replied')));
    expect(get().comments[0].reply!.text).toBe('Done: -3 dB.');
    server.emit({ type: 'reaction', comment: { id: 'c9', text: 'short', author: 'human', time: 1, reaction: { reaction: 'eyes', by: 'pi', time: 60 }, reply: { text: 'Which bar?', by: 'pi', time: 60 } } });
    await until(() => notes().some((t) => t.includes('replied to the comment “short”')));
  });
  test('a finished render offers the file', async () => {
    server.emit({ type: 'render', url: SONG + '/renders/song.wav', file: 'song.wav', actor: 'claude' });
    await until(() => document.querySelector('.mantine-Notification-root audio'));
    expect(document.querySelector('.mantine-Notification-root a')!.getAttribute('href')).toMatch(new RegExp(`^${SONG}/renders/song.wav\\?t=\\d+$`));
    // a server that names only the file: the address is built for this project
    expect(A.renderUrl(undefined, 'a b.wav')).toBe(SONG + '/renders/a%20b.wav');
  });
  test('notes played in other browsers (or by agents) play here; ours are not played twice', async () => {
    await A.audioOn();
    const node = engineNode();
    server.emit({ type: 'hello', session: 5 });
    server.emit({ type: 'note', track: 'bass', pitch: 60, velocity: 90, on: true, from: 8 });
    server.emit({ type: 'note', track: 'bass', pitch: 62, on: true, from: 5 });
    server.emit({ type: 'note', track: 'bass', pitch: 64 });
    expect(posted(node, 'note').map((n) => n.pitch)).toEqual([60, 64]);
    server.emit({ type: 'panic' });
    expect(posted(node, 'panic')).toHaveLength(1);
    // binary frames (an old server's audio) are ignored
    server.ws.receive(new Float32Array([0.1, 0.2]).buffer);
  });
  test('an editor offers to render for agents, and renders the jobs handed to it', async () => {
    server.emit({ type: 'hello', session: 3 });
    await until(() => server.sentOfType('renderer').length === 1);
    server.emit({ type: 'render_job', id: 'r1', session: 9, from: 0, to: 3840, tail: 1, oversample: 1, sample_rate: null, tracks: [], dry_master: false });
    server.emit({ type: 'render_job', id: 'r2', session: 3, from: 0, to: 3840, tail: 1, oversample: 2, sample_rate: 44100, tracks: ['bass'], dry_master: true });
    await until(() => server.calls.some((c) => c.song === '/render-jobs/r2'));
    expect(FakeWorker.all).toHaveLength(1); // r1 was for another browser
    expect(FakeWorker.all[0].posted[0]).toMatchObject({ sampleRate: 44100, bits: 32, opts: { from: 0, to: 3840, tail: 1, oversample: 2, tracks: ['bass'], dry_master: true } });
    expect(FakeWorker.all[0].terminated).toBe(true);
    // a render that fails sends the reason back instead
    FakeWorker.fail = 'out of memory';
    server.emit({ type: 'render_job', id: 'r3', session: 3, from: 0, to: 960, tail: 0, oversample: 1, sample_rate: null, tracks: [], dry_master: false });
    await until(() => server.calls.some((c) => c.song === '/render-jobs/r3'));
    expect(server.calls.find((c) => c.song === '/render-jobs/r3')!.body).toEqual({ error: 'out of memory' });
    // a job for an edit that has not arrived here yet waits for it, then renders that revision
    FakeWorker.fail = '';
    const rev = get().project!.revision, workers = FakeWorker.all.length;
    server.emit({ type: 'render_job', id: 'r4', session: 3, revision: rev + 1, from: 0, to: 960, tail: 0, oversample: 1, sample_rate: null, tracks: [], dry_master: false });
    await tick(200);
    expect(FakeWorker.all.length).toBe(workers);
    set({ project: { ...get().project!, revision: rev + 1 } });
    await until(() => server.calls.some((c) => c.song === '/render-jobs/r4'));
    expect(FakeWorker.all.length).toBe(workers + 1);
  });
  test('without the engine, nothing offers to render', async () => {
    server.engineServed = false;
    _engine.module = null; // forget the compiled one
    server.emit({ type: 'hello', session: 4 });
    await tick(50);
    expect(server.sentOfType('renderer')).toHaveLength(0);
    _engine.module = null;
  });
  test('closing retries', async () => {
    vi.useFakeTimers();
    try {
      const before = server.ws;
      before.close();
      expect(get().connected).toBe(false);
      vi.advanceTimersByTime(1600);
      expect(server.ws).not.toBe(before);
    } finally { vi.useRealTimers(); }
  });
  test('wsSend refuses when there is no open socket', () => {
    expect(A.wsSend({ a: 1 })).toBe(true);
    live.ws = null;
    expect(A.wsSend({ a: 1 })).toBe(false);
  });
  test('audition plays and releases a note, here and for the other listeners', async () => {
    A.audition('bass', 60, 90, 60);
    await until(() => server.sentOfType('note').length === 1);
    expect(server.sentOfType('note')[0]).toMatchObject({ track: 'bass', pitch: 60, velocity: 90, on: true });
    expect(posted(engineNode(), 'note')[0]).toMatchObject({ track: 'bass', pitch: 60, velocity: 90, on: true });
    await until(() => server.sentOfType('note').length === 2);
    expect(server.sentOfType('note')[1]).toMatchObject({ pitch: 60, on: false });
    expect(posted(engineNode(), 'note')[1]).toMatchObject({ pitch: 60, on: false });
  });
  // MIDI input is tested in midi.test.tsx
  test('audio on and off', async () => {
    A.audioOff(); // from off, whatever earlier tests left
    // a new socket: wait for it to open ("connected" is still true from the one it replaces)
    A.connect(); await until(() => live.ws?.readyState === 1);
    await Promise.all([A.audioOn(), A.audioOn()]);
    expect(get().audioOn).toBe(true);
    // one engine, playing the project into the listening volume; nothing asked of the server
    expect(FakeWorkletNode.all.filter((n) => n.name === 'daw-engine')).toHaveLength(1);
    expect(engineNode().connected[0]).toBe(live.audio!.gain);
    expect(server.sentOfType('audio')).toEqual([]);
    await A.audioOn();
    A.audioOff();
    expect(get().audioOn).toBe(false);
    expect(FakeAudioContext.last!.closed).toBe(true);
    A.audioOff();
  });
  test('audio that cannot start says why', async () => {
    (globalThis as any).AudioContext = class { constructor() { throw new Error('no device'); } };
    await A.audioOn();
    await until(() => notes().some((t) => t.includes('no device')));
    // a failure does not stick: the next attempt starts audio
    (globalThis as any).AudioContext = FakeAudioContext;
    await A.audioOn();
    expect(get().audioOn).toBe(true);
    // a server without the engine: nothing can play, and it says so
    A.audioOff(); server.engineServed = false; _engine.module = null;
    await A.audioOn();
    await until(() => notes().some((t) => t.includes('does not provide the audio engine')));
    expect(get().audioOn).toBe(false);
    _engine.module = null;
  });
  test('play, stop, toggle, seek', async () => {
    await A.play(); expect(lastTransport()).toEqual({ action: 'play' });
    set({ playing: true }); await A.togglePlay(); expect(lastTransport()).toEqual({ action: 'stop' });
    set({ playing: false }); await A.togglePlay(); expect(lastTransport()).toEqual({ action: 'play' });
    await A.seek(1920);
    expect(lastTransport()).toEqual({ action: 'seek', position: 2 });
    expect(A.nowTick()).toBe(1920);
    server.failures[SONG + '/transport'] = [500, 'busy']; await A.play();
    server.failures[SONG + '/transport'] = [500, 'busy']; await A.stop();
    await until(() => notes().filter((t) => t.includes('busy')).length === 2);
  });
  test('play at the end of the song starts again from the top (unless looping)', async () => {
    const end = 3840 * 8;
    live.transport = { tick: end + 10, at: performance.now() };
    await A.play();
    const calls = server.calls.filter((c) => c.song === '/transport').map((c) => c.body);
    expect(calls.slice(-2)).toEqual([{ action: 'seek', position: 0 }, { action: 'play' }]);
    // just before the end, and with a loop, it plays from where it is
    live.transport = { tick: end - 960, at: performance.now() }; server.calls = [];
    await A.play();
    expect(server.calls.filter((c) => c.song === '/transport').map((c) => c.body)).toEqual([{ action: 'play' }]);
    set({ loop: [0, 3840] }); live.transport = { tick: end + 10, at: performance.now() }; server.calls = [];
    await A.play();
    expect(server.calls.filter((c) => c.song === '/transport').map((c) => c.body)).toEqual([{ action: 'play' }]);
  });
  test('nowTick runs ahead while playing and wraps in the loop', () => {
    set({ playing: true, loop: [0, 960] });
    live.transport = { tick: 900, at: performance.now() - 1000 };
    const t = A.nowTick();
    expect(t).toBeGreaterThanOrEqual(0); expect(t).toBeLessThan(960);
    live.audio = { ctx: { outputLatency: 0.02 } as any, node: {} as any };
    expect(A.nowTick()).toBeLessThan(960);
  });
  test('loop toggles over the selected clip or the song', async () => {
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    await A.toggleLoop();
    expect(get().loop).toEqual([3840, 3840 * 3]);
    await A.toggleLoop();
    expect(get().loop).toBeNull();
    set({ sel: { track: 'bass', clip: null } });
    await A.toggleLoop();
    expect(get().loop).toEqual([0, 3840 * 8]);
    server.failures[SONG + '/transport'] = [500, 'nope'];
    await A.toggleLoop();
    await until(() => notes().some((t) => t.includes('nope')));
  });
  test('setLoop jumps into the loop; clearLoop clears it', async () => {
    await A.setLoop(3840, 7680);
    expect(A.nowTick()).toBe(3840);
    await A.clearLoop();
    expect(get().loop).toBeNull();
    await A.clearLoop();
    set({ loop: [0, 960] });
    server.failures[SONG + '/transport'] = [500, 'loop failed'];
    await A.clearLoop();
    server.failures[SONG + '/transport'] = [500, 'loop failed'];
    await A.setLoop(0, 960);
    await until(() => notes().filter((t) => t.includes('loop failed')).length === 2);
  });
  test('ruler release: a click seeks, a drag loops at least one grid step', async () => {
    await A.rulerRelease({ t0: 1000, t1: 1000, moved: false }, false);
    expect(A.nowTick()).toBe(960);
    await A.rulerRelease({ t0: 3840, t1: 3900, moved: true }, false);
    expect(get().loop![1] - get().loop![0]).toBeGreaterThan(0);
    await A.rulerRelease({ t0: 7680, t1: 3840, moved: true }, true);
    expect(get().loop).toEqual([3840, 7680]);
  });
  test('snapTick follows the zoom', () => {
    set((s) => ({ view: { ...s.view, ppb: 2 } }));
    expect(A.snapTick(5000)).toBe(3840);
    set((s) => ({ view: { ...s.view, ppb: 40 } }));
    expect(A.snapTick(1000)).toBe(960);
    expect(A.snapTick(1000, true)).toBe(960);
    expect(A.snapTick(-100)).toBe(0);
  });
});

describe('time axis', () => {
  test('tx and xt invert each other; scroll and zoom', () => {
    set({ view: { ppb: 20, scrollX: 100, free: false } });
    expect(A.xt(A.tx(4800))).toBeCloseTo(4800);
    A.scrollTimeline(-5); expect(get().view.scrollX).toBe(0);
    set({ playing: true }); A.scrollTimeline(50); expect(get().view.free).toBe(true);
    A.zoomTimeline(2, 0); expect(get().view.ppb).toBe(40);
    A.zoomTimeline(1000, 0); expect(get().view.ppb).toBe(240);
    A.zoomToFit(830); expect(get().view.ppb).toBe(25);
  });
  test('wheel: Ctrl zooms, Shift or sideways scrolls, plain is left alone', () => {
    set({ view: { ppb: 20, scrollX: 0, free: false } });
    const w = (o: WheelEventInit) => { const e = new WheelEvent('wheel', { cancelable: true, ...o }); A.wheelTime(e, 10, false); return e.defaultPrevented; };
    expect(w({ ctrlKey: true, deltaY: -1 })).toBe(true); expect(get().view.ppb).toBeGreaterThan(20);
    expect(w({ ctrlKey: true, deltaY: 1 })).toBe(true);
    expect(w({ shiftKey: true, deltaY: 30 })).toBe(true); expect(get().view.scrollX).toBe(30);
    expect(w({ deltaX: 40, deltaY: 1 })).toBe(true); expect(get().view.scrollX).toBe(70);
    expect(w({ deltaY: 40 })).toBe(false);
  });
});

describe('selection, tabs, history', () => {
  test('select, tabs, open automation', () => {
    A.selectTrack('bass'); A.selectTrack('bass'); expect(get().sel.track).toBe('bass');
    live.roll.notes = [];
    A.selectClip('bass/a'); expect(live.roll.notes).toBeNull(); A.selectClip('bass/a');
    A.setTab('devices'); expect(get()).toMatchObject({ tab: 'devices', mobileView: 'panel' });
    A.openAutomation('nope', 'volume'); expect(get().tab).toBe('devices');
    A.openAutomation('vox', 'pan'); expect(get()).toMatchObject({ tab: 'auto', autoView: 'edit', autoTarget: 'pan', sel: { track: 'vox' } });
  });
  test('undo, redo; undoing someone else’s change asks first', async () => {
    await A.undo(); expect(server.calls.at(-2)!.song).toBe('/undo');
    await A.redo(); expect(server.calls.some((c) => c.song === '/redo')).toBe(true);
    server.failures[SONG + '/undo'] = [400, 'nothing to undo; the latest change is by claude. Use all=true'];
    const p = A.undo();
    const ok = await until(() => [...document.querySelectorAll('button')].find((b) => b.textContent === 'Undo it'));
    ok.click(); await p;
    expect(server.calls.filter((c) => c.song === '/undo').at(-1)!.body).toEqual({ all: true });
    server.failures[SONG + '/undo'] = [400, 'database on fire'];
    await A.undo(); await until(() => notes().some((t) => t.includes('database on fire')));
    server.failures[SONG + '/redo'] = [400, 'nothing to redo'];
    await A.redo(); await until(() => notes().some((t) => t.includes('nothing to redo')));
  });
});

describe('tracks', () => {
  test('add each kind of track', async () => {
    server.results.push([{ track: 't1' }]);
    await A.addTrack('synth', 'saw_bass');
    expect(server.lastCommand()).toEqual({ cmd: 'add_track', name: 'Saw Bass', instrument: 'synth', preset: 'saw_bass' });
    expect(get().sel.track).toBe('t1');
    await A.addTrack('drums'); expect(server.lastCommand()).toMatchObject({ name: 'Drums', instrument: 'drums' });
    await A.addTrack('audio'); expect(server.lastCommand()).toMatchObject({ name: 'Audio', kind: 'audio' });
    await A.addTrack('bus'); expect(server.lastCommand()).toMatchObject({ name: 'Bus', kind: 'bus' });
  });
  test('rename and delete ask first', async () => {
    const t = A.track('bass')!;
    const r = A.renameTrack(t);
    const input = await until(() => document.querySelector<HTMLInputElement>('.mantine-Modal-content input'));
    input.focus(); document.execCommand('selectAll'); document.execCommand('insertText', false, 'Low end');
    input.form!.requestSubmit(); await r;
    await until(() => server.lastCommand()?.name === 'Low end');
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'bass', name: 'Low end' });
    const d = A.removeTrack(t);
    (await until(() => [...document.querySelectorAll('button')].find((b) => b.textContent === 'Delete'))).click(); await d;
    await until(() => server.lastCommand()?.cmd === 'remove_track');
    expect(server.lastCommand()).toEqual({ cmd: 'remove_track', track: 'bass' });
    await A.setTrack(t, { solo: true });
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'bass', solo: true });
  });
});

describe('clips', () => {
  beforeEach(() => set({ sel: { track: 'bass', clip: 'bass/a' } }));
  test('split needs the playhead inside the clip', async () => {
    A.splitClip(); await until(() => notes().some((t) => t.includes('Move the playhead')));
    live.transport = { tick: 5000, at: 0 };
    A.splitClip(); await until(() => server.lastCommand()?.cmd === 'split_clip');
    expect(server.lastCommand()).toEqual({ cmd: 'split_clip', clip: 'bass/a', at: 5040 / 960 });
    set({ sel: { track: null, clip: null } }); A.splitClip();
  });
  test('mute, delete, duplicate', async () => {
    A.toggleClipMute(); await until(() => server.lastCommand()?.cmd === 'set_clip');
    expect(server.lastCommand()).toEqual({ cmd: 'set_clip', clip: 'bass/a', muted: true });
    A.removeSelectedClip(); await until(() => server.lastCommand()?.cmd === 'remove_clip');
    server.results.push([{ clip: 'bass/dup' }]);
    await A.duplicateClip();
    expect(server.lastCommand()).toEqual({ cmd: 'duplicate_clip', clip: 'bass/a', start: 3 * 3840 / 960 });
    expect(get().sel.clip).toBe('bass/dup');
    set({ sel: { track: null, clip: null } }); A.toggleClipMute(); A.removeSelectedClip(); await A.duplicateClip();
  });
  test('copy, cut and paste', async () => {
    await A.pasteClip(); await until(() => notes().some((t) => t.includes('Nothing to paste')));
    A.copyClip();
    expect(get().clipboard!.clip.id).toBe('bass/a');
    expect(A.pasteKind()).toBe('instrument');
    server.results.push([{ clip: 'bass/p1' }]);
    await A.pasteClip();
    expect(server.lastCommand()).toMatchObject({ cmd: 'paste_clip', track: 'bass', start: 0 });
    expect(A.nowTick()).toBe(3840 * 2);
    set({ playing: true });
    server.results.push([{ clip: 'bass/p2' }]);
    await A.pasteClip(1920, 'drums');
    expect(server.lastCommand()).toMatchObject({ track: 'drums', start: 2 });
    set({ playing: false });
    // a note clip cannot go on an audio track
    await A.pasteClip(0, 'vox'); await until(() => notes().some((t) => t.includes('note clip')));
    server.failures[SONG + '/commands'] = [400, 'x']; await A.pasteClip(0, 'bass');
    set({ sel: { track: 'bass', clip: 'bass/a' } }); A.copyClip(true); await until(() => server.lastCommand()?.cmd === 'remove_clip');
    set({ sel: { track: 'vox', clip: 'vox/take' } }); A.copyClip(); expect(A.pasteKind()).toBe('audio');
    set({ sel: { track: null, clip: null } }); A.copyClip();
  });
  test('add a clip on a lane opens it', async () => {
    server.results.push([{ clip: 'bass/new1' }]);
    await A.addClipAt(A.track('bass')!, 5000);
    expect(server.lastCommand()).toEqual({ cmd: 'add_clip', track: 'bass', start: 4, length: 16 });
    expect(get()).toMatchObject({ tab: 'roll', sel: { clip: 'bass/new1' } });
    await A.addClipAt(A.track('vox')!, 0); await until(() => notes().some((t) => t.includes('Audio clips come from')));
    await A.addClipAt(A.track('space')!, 0); await until(() => notes().some((t) => t.includes('instrument or audio tracks')));
  });
});

describe('peaks, render, import', () => {
  test('peaks load once and redraw', async () => {
    expect(A.peaksFor('a.wav')).toBeNull();
    expect(A.peaksFor('a.wav')).toBeNull();
    await until(() => A.peaksFor('a.wav'));
    expect(A.peaksFor('a.wav')!.seconds).toBe(4);
    server.failures[SONG + '/peaks'] = [404, 'missing'];
    A.peaksFor('b.wav'); await until(() => live.peaks['b.wav'] !== 'loading');
    expect(A.peaksFor('b.wav')).toEqual({ seconds: 0, peaks: [] });
  });
  test('export renders here, in a worker, with the project\'s files, and saves a WAV', async () => {
    // a clip plays a file: the worker is given it (fetched from the server)
    const p = get().project!;
    const vox = p.tracks.find((t) => t.id === 'vox')!;
    server.files[vox.clips[0].audio!.path] = new Uint8Array([1, 2, 3]);
    // the download link the app clicks, kept instead of followed
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    const saved = () => click.mock.contexts[0] as HTMLAnchorElement;
    try {
      await A.doRender();
      expect(server.calls.some((c) => c.song === '/render')).toBe(false); // nothing rendered on the server
      const job = FakeWorker.all.at(-1)!.posted[0];
      expect(job).toMatchObject({ sampleRate: p.sample_rate, bits: 24, opts: {} });
      expect(Object.keys(job.files)).toContain(vox.clips[0].audio!.path);
      expect(JSON.parse(job.project).name).toBe(p.name);
      expect(saved().download).toBe('Test Song.wav');
      await until(() => notes().some((t) => t.includes('Exported Test Song.wav')));
      FakeWorker.fail = 'disk full'; await A.doRender();
      await until(() => notes().some((t) => t.includes('Export failed: disk full')));
    } finally { click.mockRestore(); }
  });
  test('import needs an audio track, then uploads the file', async () => {
    A.importAudio(); await until(() => notes().some((t) => t.includes('Select an audio track first')));
    set({ sel: { track: 'vox', clip: null } });
    let picker: HTMLInputElement | null = null;
    const orig = HTMLInputElement.prototype.click;
    // keep the file input the app clicks, instead of opening a file chooser
    // eslint-disable-next-line @typescript-eslint/no-this-alias
    HTMLInputElement.prototype.click = function (this: HTMLInputElement) { if (this.type === 'file') picker = this; else orig.call(this); };
    try {
      A.importAudio();
      const inp = picker!; expect(inp.accept).toContain('.wav');
      const dt = new DataTransfer(); dt.items.add(new File(['RIFF'], 'loop.wav', { type: 'audio/wav' }));
      inp.files = dt.files; inp.dispatchEvent(new Event('change'));
      await until(() => server.lastCommand()?.cmd === 'add_audio_clip');
      expect(server.lastCommand()).toMatchObject({ track: 'vox', path: 'audio/loop.wav' });
      A.importAudio(); const inp2 = picker!;
      server.failures[SONG + '/upload'] = [400, 'not a wav'];
      inp2.files = dt.files; inp2.dispatchEvent(new Event('change'));
      await until(() => notes().some((t) => t.includes('not a wav')));
      A.importAudio(); picker!.dispatchEvent(new Event('change'));
    } finally { HTMLInputElement.prototype.click = orig; }
  });
});

describe('recording', () => {
  const mic = () => { const t = { stop: vi.fn() }; (navigator.mediaDevices as any).getUserMedia = async () => ({ getTracks: () => [t] }); return t; };
  test('needs an audio track and a microphone', async () => {
    await A.startRecord(); await until(() => notes().some((t) => t.includes('Select a track to record onto')));
    set({ sel: { track: 'vox', clip: null } });
    (navigator.mediaDevices as any).getUserMedia = undefined;
    await A.startRecord(); await until(() => notes().some((t) => t.includes('only allow it over HTTPS')));
    (navigator.mediaDevices as any).getUserMedia = async () => { throw new Error('mic blocked'); };
    await A.startRecord(); await until(() => notes().some((t) => t.includes('mic blocked')));
  });
  test('records while playing, uploads a WAV and adds the clip', async () => {
    A.connect(); await until(() => get().connected);
    set({ sel: { track: 'vox', clip: null } });
    const track = mic();
    await A.startRecord();
    expect(get().recording).toBe(true);
    expect(lastTransport()).toEqual({ action: 'play' });
    const rec = FakeWorkletNode.all.find((n) => n.name === 'recorder')!;
    rec.port.onmessage!({ data: [new Float32Array(128)] } as MessageEvent); // not playing yet: ignored
    set({ playing: true }); live.transport = { tick: 3840, at: performance.now() };
    rec.port.onmessage!({ data: [new Float32Array(128), new Float32Array(128)] } as MessageEvent);
    rec.port.onmessage!({ data: [new Float32Array(64), new Float32Array(64)] } as MessageEvent);
    server.results.push([{ clip: 'vox/rec' }]);
    // the transport stopping ends the take
    server.emit({ type: 'transport', playing: false, tick: 4000 });
    await until(() => server.lastCommand()?.cmd === 'add_audio_clip');
    expect(track.stop).toHaveBeenCalled();
    const up = server.calls.find((c) => c.song === '/upload')!;
    expect(up.path).toMatch(/take-\d+\.wav/);
    expect(get()).toMatchObject({ recording: false, tab: 'roll', sel: { clip: 'vox/rec' } });
  });
  test('stopping with nothing recorded says so; a failed upload too', async () => {
    set({ sel: { track: 'vox', clip: null } }); mic();
    await A.toggleRecord(); expect(get().recording).toBe(true);
    await A.toggleRecord(); await until(() => notes().some((t) => t.includes('Nothing was recorded')));
    await A.stopRecord();
    await A.startRecord(); set({ playing: true });
    FakeWorkletNode.all.at(-1)!.port.onmessage!({ data: [new Float32Array(32)] } as MessageEvent);
    server.failures[SONG + '/upload'] = [500, 'upload broke'];
    await A.stopRecord(); await until(() => notes().some((t) => t.includes('upload broke')));
  });
});

describe('comments', () => {
  test('targets describe what a comment is about', () => {
    const p = get().project!; const bass = p.tracks[1];
    expect(A.T.project().label).toBe('Project “Test Song”');
    expect(A.T.track(bass)).toMatchObject({ kind: 'track', type: 'synth' });
    expect(A.T.clip(bass, bass.clips[0])).toMatchObject({ kind: 'clip', from: 4, to: 12, from_pos: '2.1' });
    expect(A.T.range(0, 3840).label).toBe('Bars 1.1–2.1');
    expect(A.T.at(1920).label).toBe('Position 1.3');
    expect(A.T.at(1920, bass)).toMatchObject({ track: 'bass', label: 'Bass at 1.3' });
    const n = A.T.notes(bass, bass.clips[0], bass.clips[0].notes.slice(0, 2));
    expect(n).toMatchObject({ kind: 'notes', count: 2, notes: [{ name: 'E2' }, { name: 'G2' }] });
    expect(A.T.notes(bass, bass.clips[0], bass.clips[0].notes.slice(0, 1)).label).toMatch(/^1 note in/);
  });
  test('the selection decides the target', () => {
    set({ sel: { track: null, clip: null } }); expect(A.selectionTarget().kind).toBe('project');
    set({ sel: { track: 'bass', clip: null } }); expect(A.selectionTarget().kind).toBe('track');
    set({ loop: [0, 3840] }); expect(A.selectionTarget().kind).toBe('range');
    set({ sel: { track: 'bass', clip: 'bass/a' } }); expect(A.selectionTarget().kind).toBe('clip');
    set({ tab: 'roll' }); live.roll.sel = new Set([nkey(get().project!.tracks[1].clips[0].notes[0])]);
    expect(A.selectionTarget().kind).toBe('notes');
    live.roll.sel = new Set(['nothing']); expect(A.selectionTarget().kind).toBe('clip');
  });
  test('opening a comment records the context', () => {
    set({ sel: { track: 'bass', clip: 'bass/a' }, loop: [0, 1920], tab: 'mixer' });
    A.openComment(A.T.project());
    expect(get().composing!.context).toEqual({ playhead: 0, tab: 'mixer', selection: { track: 'bass', clip: 'bass/a', loop: [0, 2] } });
    set({ loop: null }); A.openComment(A.T.project());
    expect(get().composing!.context.selection!.loop).toBeNull();
  });
  test('comments panel open state is remembered', async () => {
    server.comments.push({ id: 'c1', text: 'a', author: 'human', time: 1 });
    A.setCommentsOpen(true); expect(localStorage.getItem('daw-comments')).toBe('open');
    await until(() => get().comments.length === 1);
    A.setCommentsOpen(false); expect(localStorage.getItem('daw-comments')).toBe('closed');
    server.failures[SONG + '/comments'] = [500, 'x']; await A.fetchComments();
    expect(A.hookHost('https://a.example/x')).toBe('a.example'); expect(A.hookHost('not a url')).toBe('not a url');
  });
  test('setting the webhook', async () => {
    const p = A.setWebhook();
    const input = await until(() => document.querySelector<HTMLInputElement>('.mantine-Modal-content input'));
    input.focus(); document.execCommand('selectAll'); document.execCommand('insertText', false, 'https://new.example/hook');
    input.form!.requestSubmit(); await p; await modalGone();
    expect(server.webhook).toBe('https://new.example/hook');
    await until(() => notes().some((t) => t.includes('new.example')));
    const q = A.setWebhook();
    const input2 = await until(() => document.querySelector<HTMLInputElement>('.mantine-Modal-content input'));
    input2.focus(); document.execCommand('selectAll'); document.execCommand('delete');
    input2.form!.requestSubmit(); await q; await modalGone();
    expect(server.webhook).toBeNull();
    await until(() => notes().some((t) => t.includes('removed')));
    const r = A.setWebhook(); // cancelled
    (await until(() => [...document.querySelectorAll('.mantine-Modal-content button')].find((b) => b.textContent === 'Cancel') as HTMLElement)).click(); await r; await modalGone();
    server.failures[SONG + '/webhook'] = [500, 'hook store down']; await A.setWebhook();
    await until(() => notes().some((t) => t.includes('hook store down')));
  });
  test('showComment restores the place a comment was made', async () => {
    const reveal = vi.fn(); A.registerRevealNotes(reveal); A.registerArrangeWidth(() => 400);
    await A.showComment({ id: 'x', text: 't', author: 'human', time: 1,
      target: { kind: 'notes', label: 'n', track: 'bass', clip: 'bass/a', from: 40, notes: [{ pitch: 40, start: 0, length: 0.5, velocity: 100 }, { pitch: 99, start: 9, length: 1, velocity: 1 }] },
      context: { playhead: 4, tab: 'mixer', selection: { track: 'bass', clip: 'bass/a', loop: [4, 8] } } });
    expect(get()).toMatchObject({ tab: 'roll', sel: { track: 'bass', clip: 'bass/a' }, loop: [3840, 7680] });
    expect(reveal).toHaveBeenCalled();
    expect(live.roll.sel.size).toBe(1);
    expect(get().view.scrollX).toBeGreaterThan(0);
    await until(() => notes().some((t) => t.includes('1 of its 2 notes')));
    notesClean();
    await A.showComment({ id: 'y', text: 't', author: 'human', time: 1, target: { kind: 'clip', label: 'c', track: 'gone', clip: 'gone/c' }, context: {} });
    await until(() => notes().some((t) => t.includes('its track and its clip have been')));
    notesClean();
    await A.showComment({ id: 'z', text: 't', author: 'human', time: 1, target: { kind: 'range', label: 'r', from: 0, to: 4 }, context: { tab: 'history' } });
    expect(get().tab).toBe('history');
    await A.showComment({ id: 'p', text: 't', author: 'human', time: 1, target: { kind: 'position', label: 'p', at: 2, track: 'vox' } });
    expect(A.nowTick()).toBe(1920);
    await A.showComment({ id: 'a', text: 't', author: 'human', time: 1, target: { kind: 'automation', label: 'a', track: 'bass', param: 'pan' } });
    expect(get()).toMatchObject({ tab: 'auto', autoView: 'edit', autoTarget: 'pan' });
    await A.showComment({ id: 'n', text: 't', author: 'human', time: 1, target: { kind: 'notes', label: 'n', track: 'bass', clip: 'bass/a', notes: [{ pitch: 1, start: 1, length: 1, velocity: 1 }] } });
    await until(() => notes().some((t) => t.includes('its note has')));
    await A.showComment({ id: 'n2', text: 't', author: 'human', time: 1, target: { kind: 'notes', label: 'n', track: 'bass', clip: 'bass/a', notes: [{ pitch: 1, start: 1, length: 1, velocity: 1 }, { pitch: 2, start: 1, length: 1, velocity: 1 }] } });
    await until(() => notes().some((t) => t.includes('its notes have')));
    // a device: its card (and the knobs named) flash
    document.body.insertAdjacentHTML('beforeend', '<div data-device="bass/eq" id="card"><div data-param="gain" id="knob"></div></div>');
    await A.showComment({ id: 'd', text: 't', author: 'human', time: 1, target: { kind: 'param', label: 'd', track: 'bass', device: 'bass/eq', params: { gain: 1 } } });
    expect(document.getElementById('knob')!.classList.contains('flash')).toBe(true);
    await A.showComment({ id: 'd2', text: 't', author: 'human', time: 1, target: { kind: 'device', label: 'd', track: 'bass', device: 'bass/eq' } });
    expect(document.getElementById('card')!.classList.contains('flash')).toBe(true);
    document.getElementById('card')!.remove();
    await A.showComment({ id: 'd3', text: 't', author: 'human', time: 1, target: { kind: 'device', label: 'd', track: 'bass', device: 'bass/none' } });
    await until(() => notes().some((t) => t.includes('its device')));
    server.failures[SONG + '/transport'] = [500, 'no transport'];
    await A.showComment({ id: 'e', text: 't', author: 'human', time: 1, target: { kind: 'range', label: 'r', from: 0, to: 4 } });
    await until(() => notes().some((t) => t.includes('no transport')));
    expect(A.arrangeWidth()).toBe(400); A.revealNotes([]);
  });
});

function notesClean() { notifications.clean(); }
const modalGone = () => until(() => !document.querySelector('.mantine-Modal-content'));
