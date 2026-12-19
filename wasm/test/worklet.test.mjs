// The engine in a real browser: Chromium runs it inside an AudioWorklet, offline (to compare
// every sample) and in real time (to see it keep up and answer messages).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { chromium } from 'playwright';
import { compare, engine, everything, peak, ROOT, SR, WASM } from './helpers.mjs';

let server, base, browser, page;

before(async () => {
  const js = join(ROOT, 'wasm/js');
  server = createServer((req, res) => {
    const path = new URL(req.url, 'http://x').pathname;
    const send = (type, body) => { res.writeHead(200, { 'content-type': type }); res.end(body); };
    if (path === '/') return send('text/html', '<!doctype html><title>engine</title>');
    if (path === '/daw.wasm') return send('application/wasm', readFileSync(WASM));
    if (path === '/js/engine.js' || path === '/js/worklet.js') return send('text/javascript', readFileSync(join(js, path.slice(4))));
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
    node.port.postMessage({ type: 'seek', tick: 960 * 4 * 2 });
    node.port.postMessage({ type: 'play', on: false });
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
  const project = readFileSync(join(ROOT, 'projects/neon-drive/project.json'), 'utf8');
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
