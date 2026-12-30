// The engine in a real browser: Chromium runs it inside an AudioWorklet, offline (to compare
// every sample) and in real time (to see it keep up and answer messages).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { chromium } from 'playwright';
import { compare, DEMO, engine, everything, peak, ROOT, SR, WASM } from './helpers.mjs';

let server, base, browser, page;

before(async () => {
  const js = join(ROOT, 'wasm/js');
  server = createServer((req, res) => {
    const path = new URL(req.url, 'http://x').pathname;
    const send = (type, body) => { res.writeHead(200, { 'content-type': type }); res.end(body); };
    if (path === '/') return send('text/html', '<!doctype html><title>engine</title>');
    if (path === '/daw.wasm') return send('application/wasm', readFileSync(WASM));
    if (['/js/engine.js', '/js/worklet.js', '/js/monitor-worker.js'].includes(path)) return send('text/javascript', readFileSync(join(js, path.slice(4))));
    res.writeHead(404).end();
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  base = `http://127.0.0.1:${server.address().port}`;
  browser = await chromium.launch({ args: ['--autoplay-policy=no-user-gesture-required'] });
  page = await browser.newPage();
  page.on('console', (m) => m.type() === 'error' && console.log('  [page]', m.text()));
  await page.goto(base + '/');
});

after(async () => {
  await browser?.close();
  server?.close();
});

const b64 = (bytes) => Buffer.from(bytes).toString('base64');
const fromB64 = (s) => { const b = Buffer.from(s, 'base64'); return new Float32Array(b.buffer, b.byteOffset, b.length / 4); };

/** The every-device project and its files, built with the engine's own commands. */
async function fixture() {
  const { files, commands } = everything();
  const e = await engine();
  e.apply(commands);
  const project = e.project();
  e.free();
  return { project, files };
}

/** What the worklet should produce: the same engine in Node, playing in 128-frame blocks. */
async function reference(project, files, frames) {
  const e = await engine();
  for (const [p, b] of Object.entries(files)) e.addFile(p, b);
  e.load(project);
  for (let i = 0; i < 8; i++) e.process(128); // as the worklet primes itself
  e.play(true);
  const out = new Float32Array(frames * 2);
  for (let at = 0; at < frames; at += 128) out.set(e.process(Math.min(128, frames - at)), at * 2);
  e.free();
  return out;
}

test('offline, an AudioWorklet in Chromium plays every sample as the engine does in Node', async () => {
  const { project, files } = await fixture();
  const secs = 8, frames = secs * SR;
  const got = await page.evaluate(async ({ project, files, frames, sr }) => {
    const bytes = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
    const module = await WebAssembly.compileStreaming(fetch('/daw.wasm'));
    const ctx = new OfflineAudioContext(2, frames, sr);
    await ctx.audioWorklet.addModule('/js/worklet.js');
    const node = new AudioWorkletNode(ctx, 'daw-engine', {
      numberOfInputs: 0, outputChannelCount: [2],
      processorOptions: { module, project, files: Object.fromEntries(Object.entries(files).map(([p, s]) => [p, bytes(s)])), playing: true },
    });
    const errors = [];
    node.port.onmessage = (e) => e.data.type === 'error' && errors.push(e.data.message);
    node.connect(ctx.destination);
    const buf = await ctx.startRendering();
    const l = buf.getChannelData(0), r = buf.getChannelData(1);
    const x = new Float32Array(frames * 2);
    for (let i = 0; i < frames; i++) { x[2 * i] = l[i]; x[2 * i + 1] = r[i]; }
    let s = '';
    const u = new Uint8Array(x.buffer);
    for (let i = 0; i < u.length; i += 0x8000) s += String.fromCharCode(...u.subarray(i, i + 0x8000));
    return { samples: btoa(s), errors, rate: buf.sampleRate };
  }, { project, files: Object.fromEntries(Object.entries(files).map(([p, b]) => [p, b64(b)])), frames, sr: SR });
  assert.deepEqual(got.errors, []);
  assert.equal(got.rate, SR);
  const browserOut = fromB64(got.samples);
  const c = compare(browserOut, await reference(project, files, frames));
  console.log(`  ${secs} s through the worklet: max difference ${c.maxDiffDb} dBFS, peak ${(20 * Math.log10(c.peak)).toFixed(1)} dBFS`);
  assert.ok(peak(browserOut) > 0.1, 'the worklet made sound');
  assert.equal(c.maxDiff, 0, 'bit-identical');
});

test('in real time, the worklet keeps up and answers the transport, notes and stats', async () => {
  const { project, files } = await fixture();
  const r = await page.evaluate(async ({ project, files }) => {
    const bytes = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
    const module = await WebAssembly.compileStreaming(fetch('/daw.wasm'));
    const ctx = new AudioContext({ sampleRate: 48000, latencyHint: 'interactive' });
    await ctx.audioWorklet.addModule('/js/worklet.js');
    const node = new AudioWorkletNode(ctx, 'daw-engine', {
      numberOfInputs: 0, outputChannelCount: [2],
      processorOptions: { module, project, files: Object.fromEntries(Object.entries(files).map(([p, s]) => [p, bytes(s)])) },
    });
    const replies = [];
    let waiting = null;
    node.port.onmessage = (e) => { replies.push(e.data); if (e.data.type === 'stats' && waiting) { waiting(e.data); waiting = null; } };
    const stats = () => new Promise((res) => { waiting = res; node.port.postMessage({ type: 'stats' }); });
    const sleep = (ms) => new Promise((res) => setTimeout(res, ms));
    // measure what reaches the output
    const analyser = ctx.createAnalyser();
    analyser.fftSize = 2048;
    node.connect(analyser);
    analyser.connect(ctx.destination);
    const level = () => { const a = new Float32Array(analyser.fftSize); analyser.getFloatTimeDomainData(a); return Math.max(...a.map(Math.abs)); };
    await ctx.resume();
    const start = { time: ctx.currentTime, ...(await stats()) };
    const silentStopped = level();
    node.port.postMessage({ type: 'play', on: true });
    let playing = 0;
    for (let i = 0; i < 60; i++) { await sleep(50); playing = Math.max(playing, level()); }
    const mid = { time: ctx.currentTime, ...(await stats()) };
    // stop, then seek: the other way round a block can play between the two messages
    node.port.postMessage({ type: 'play', on: false });
    node.port.postMessage({ type: 'seek', tick: 960 * 4 * 2 });
    const afterSeek = await stats();
    node.port.postMessage({ type: 'note', track: 'bass', pitch: 48, velocity: 120, on: true });
    let noteLevel = 0;
    for (let i = 0; i < 6; i++) { await sleep(50); noteLevel = Math.max(noteLevel, level()); }
    node.port.postMessage({ type: 'nonsense-is-ignored' });
    node.port.postMessage({ type: 'load', project: '{broken' });
    await sleep(100);
    const end = { time: ctx.currentTime, ...(await stats()) };
    const playout = ctx.playoutStats ? { underrunEvents: ctx.playoutStats.underrunEvents, underrunDuration: ctx.playoutStats.underrunDuration, totalDuration: ctx.playoutStats.totalDuration } : null;
    await ctx.close();
    return { start, mid, end, afterSeek, silentStopped, playing, noteLevel, errors: replies.filter((x) => x.type === 'error').map((x) => x.message), playout, baseLatency: ctx.baseLatency };
  }, { project, files: Object.fromEntries(Object.entries(files).map(([p, b]) => [p, b64(b)])) });

  const elapsed = r.end.time - r.start.time;
  const expected = (elapsed * SR) / 128;
  const blocks = r.end.blocks - r.start.blocks;
  console.log(`  ${elapsed.toFixed(2)} s of audio time: ${blocks} blocks processed (${expected.toFixed(0)} due)` +
    (r.end.busy ? `, engine busy ${((r.end.busy / elapsed) * 100).toFixed(1)}% of the time, longest block ${(r.end.max * 1000).toFixed(2)} ms` : ', no clock in the worklet to time blocks') +
    (r.playout ? `, underruns: ${r.playout.underrunEvents} (${(r.playout.underrunDuration * 1000).toFixed(1)} ms)` : ''));
  assert.ok(Math.abs(blocks - expected) < expected * 0.02 + 4, `the worklet ran every block: ${blocks} of ${expected.toFixed(0)}`);
  assert.equal(r.silentStopped, 0, 'stopped: silence');
  assert.ok(r.playing > 0.1, `playing: sound at the output (loudest ${r.playing})`);
  assert.ok(r.mid.position > 960, `the playhead moved (${r.mid.position})`);
  assert.equal(Math.round(r.afterSeek.position), 960 * 8, 'seek moved the playhead');
  assert.ok(r.noteLevel > 0.01, `a live note is heard (${r.noteLevel})`);
  assert.deepEqual(r.errors.length, 1, 'the broken project is reported');
  assert.match(r.errors[0], /not a project/);
  if (r.playout) assert.equal(r.playout.underrunEvents, 0, 'no underruns');
});

test('in Chromium, the engine runs several times faster than real time', async () => {
  const project = readFileSync(join(DEMO, 'project.json'), 'utf8');
  const r = await page.evaluate(async ({ project }) => {
    const { DawEngine } = await import('/js/engine.js');
    const e = await DawEngine.create(await WebAssembly.compileStreaming(fetch('/daw.wasm')), 48000);
    e.load(project);
    e.play(true);
    for (let i = 0; i < 200; i++) e.process(128);
    const times = [];
    const t0 = performance.now();
    for (let i = 0; i < (20 * 48000) / 128; i++) { const b = performance.now(); e.process(128); times.push(performance.now() - b); }
    const secs = (performance.now() - t0) / 1000;
    times.sort((a, b) => a - b);
    e.free();
    return { factor: 20 / secs, p999: times[Math.floor(times.length * 0.999)], max: times[times.length - 1] };
  }, { project });
  console.log(`  neon-drive in Chromium: ${r.factor.toFixed(1)}x real time, 99.9% of blocks under ${r.p999.toFixed(2)} ms, worst ${r.max.toFixed(2)} ms (budget 2.67 ms)`);
  assert.ok(r.factor > 3);
});

test('in Chromium, the Full mix worker streams an audition, its overview peaks and source thumbnails', async () => {
  const e = await engine();
  e.apply([
    { cmd: 'set_project', tempo: 120, length: 8 },
    { cmd: 'add_track', name: 'Glass', instrument: 'graph', code: 'tone = osc(hz)\nout = .3*tanh(2*tone)' },
    { cmd: 'add_clip', track: 'glass', start: 0, length: 8, notes: 'A3 1.1.0 2b' },
  ]);
  const project = JSON.stringify(e.project()), rev = e.project().revision;
  e.free();
  const run = (request) => page.evaluate(async ({ project, request }) => {
    const module = await WebAssembly.compileStreaming(fetch('/daw.wasm'));
    const w = new Worker('/js/monitor-worker.js', { type: 'module' });
    const got = [];
    await new Promise((resolve) => {
      w.onmessage = (m) => {
        const d = m.data;
        got.push({ type: d.type, pos: d.pos, frames: d.frames, n: (d.samples || d.peaks || []).length, max: Math.max(0, ...(d.samples || d.peaks || [0]).map(Math.abs)), sources: d.sources, message: d.message });
        if (['done', 'sources', 'error'].includes(d.type)) resolve();
      };
      w.postMessage({ module, project, files: {}, request });
    });
    w.terminate();
    return got;
  }, { project, request });
  const pcm = await run({ revision: rev, mode: 'pcm', from: 0, to: 2 });
  assert.deepEqual(pcm[0], { type: 'start', pos: undefined, frames: 48000, n: 0, max: 0, sources: undefined, message: undefined });
  const blocks = pcm.filter((m) => m.type === 'pcm');
  assert.equal(blocks.reduce((n, m) => n + m.n / 2, 0), 48000, 'every frame, in blocks');
  assert.ok(blocks.every((m, i) => i === 0 || m.pos === blocks[i - 1].pos + blocks[i - 1].n / 2), 'contiguous');
  assert.ok(Math.max(...blocks.map((m) => m.max)) > 0.05, 'the graph instrument sounds');
  assert.equal(pcm.at(-1).type, 'done');
  const peaks = await run({ revision: rev, mode: 'peaks', from: 0, to: 2 });
  assert.equal(peaks.filter((m) => m.type === 'peaks').reduce((n, m) => n + m.n, 0), Math.ceil(48000 / 128));
  const thumbs = await run({ revision: rev, mode: 'sources', from: 0, to: 2 });
  assert.deepEqual(Object.keys(thumbs[0].sources), ['glass']);
  const stale = await run({ revision: rev + 1, mode: 'pcm' });
  assert.match(stale[0].message, /song changed/);
});

test('in Chromium, a live audition stays a few seconds ahead of the listener instead of rendering the whole song', async () => {
  const e = await engine();
  e.apply([
    { cmd: 'set_project', tempo: 120, length: 64 },
    { cmd: 'add_track', name: 'Pad', preset: 'analog_pad' },
    { cmd: 'add_clip', track: 'pad', start: 0, length: 64, loop: 4, notes: 'C3+E3+G3 1.1.0 1b' },
  ]);
  const project = JSON.stringify(e.project()), rev = e.project().revision;
  e.free();
  const frames = await page.evaluate(async ({ project, rev }) => {
    const module = await WebAssembly.compileStreaming(fetch('/daw.wasm'));
    const w = new Worker('/js/monitor-worker.js', { type: 'module' });
    let got = 0;
    w.onmessage = (m) => { if (m.data.type === 'pcm') got += m.data.samples.length / 2; };
    w.postMessage({ module, project, files: {}, request: { revision: rev, mode: 'live', from: 0, to: 64 } });
    await new Promise((r) => setTimeout(r, 1500));
    w.terminate();
    return got;
  }, { project, rev });
  // 32 s of song: after 1.5 s it holds the 4 s lead and a little more, not everything
  assert.ok(frames > 4 * SR && frames < 7 * SR, `rendered ${(frames / SR).toFixed(1)} s after 1.5 s`);
});
