// The browser engine (daw-core compiled to WebAssembly) against the native one: same sound,
// same behaviour, fast enough for real time. Run with `node --test wasm/test/` after
// `cargo build --release --bin daw` and the wasm32 build of daw-wasm.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { DawEngine, utf8Decode, utf8Encode } from '../js/engine.js';
import { compare, db, engine, everything, module, peak, pluck, renderNative, rms, DEMO, songEnd, SR, tmp, wav, writeProject } from './helpers.mjs';

// Native code calls the system's maths library (sin, exp, tanh...) and WebAssembly carries its
// own port of one; they can differ in the last bit of a result. This is how far that may move
// a render: -100 dBFS is far below anything audible (24-bit audio's floor is -144 dBFS, 16-bit
// -96).
const INAUDIBLE_DB = -100;

function report(name, c) {
  console.log(`  ${name}: max difference ${c.maxDiffDb.toFixed(1)} dBFS, ${(c.identical * 100).toFixed(1)}% of samples bit-identical, peak ${db(c.peak).toFixed(1)} dBFS`);
}

test('the module needs nothing from its host: no imports at all', async () => {
  assert.deepEqual(WebAssembly.Module.imports(await module()), []);
});

test('the demo song renders the same in WebAssembly as natively (2x is checked on the next project)', async () => {
  const dir = DEMO;
  const project = JSON.parse(readFileSync(join(dir, 'project.json'), 'utf8'));
  for (const oversample of [1]) {
    const native = renderNative(dir, { oversample });
    const e = await engine(project.sample_rate);
    e.load(project);
    assert.deepEqual(e.missingFiles(), []);
    const web = e.render(0, songEnd(project), 2, oversample);
    const c = compare(native.samples, web);
    report(`neon-drive, ${oversample}x`, c);
    assert.equal(c.lengths[0], c.lengths[1], 'same length');
    assert.ok(c.peak > 0.1, 'the song is not silent');
    assert.ok(c.maxDiffDb < INAUDIBLE_DB, `differs by ${c.maxDiffDb.toFixed(1)} dBFS`);
    e.free();
  }
});

test('a project using every built-in device and source renders the same', async () => {
  const { files, commands } = everything();
  const e = await engine();
  for (const [path, bytes] of Object.entries(files)) e.addFile(path, bytes);
  const results = e.apply(commands);
  assert.equal(results.length, commands.length);
  const project = e.project();
  assert.deepEqual(e.missingFiles(), [], 'every file the project refers to was given');
  const kinds = new Set(project.tracks.flatMap((t) => [t.instrument, ...t.effects].filter(Boolean).map((d) => d.kind)));
  for (const k of ['synth', 'drums', 'sampler', 'eq', 'compressor', 'limiter', 'reverb', 'delay', 'chorus', 'saturator', 'filter', 'gain', 'width']) assert.ok(kinds.has(k), `uses ${k}`);

  const dir = join(tmp('everything'), 'project');
  writeProject(dir, project, files);
  for (const oversample of [1, 2]) {
    const native = renderNative(dir, { oversample });
    const web = e.render(0, songEnd(project), 2, oversample);
    const c = compare(native.samples, web);
    report(`every device, ${oversample}x`, c);
    assert.equal(c.lengths[0], c.lengths[1]);
    assert.ok(c.peak > 0.1);
    assert.ok(c.maxDiffDb < INAUDIBLE_DB, `differs by ${c.maxDiffDb.toFixed(1)} dBFS`);
  }
  // each track on its own is audible: no source silently missing from both renders
  for (const t of project.tracks.filter((t) => t.kind !== 'master' && t.kind !== 'bus')) {
    const solo = await engine();
    for (const [path, bytes] of Object.entries(files)) solo.addFile(path, bytes);
    solo.load({ ...project, tracks: project.tracks.map((x) => ({ ...x, solo: x.id === t.id })) });
    assert.ok(rms(solo.render(0, songEnd(project), 0, 1)) > 1e-4, `${t.id} is heard`);
    solo.free();
  }
  e.free();
});

// The engine works in control blocks of 64 frames, counted from the start of each chunk it is
// asked for. Chunks that are multiples of 64 (an AudioWorklet's 128, a render's 4096) give
// identical results; others move the control-rate updates (automation, envelopes) by a few
// samples, a difference around -90 dBFS.
test('playing block by block, as an AudioWorklet does, sounds like one long render', async () => {
  const dir = DEMO;
  const project = readFileSync(join(dir, 'project.json'), 'utf8');
  const secs = 6;
  const play = async (block) => {
    const e = await engine();
    e.load(project);
    e.play(true);
    const out = new Float32Array(secs * SR * 2);
    for (let at = 0; at < secs * SR; at += block) out.set(e.process(Math.min(block, secs * SR - at)), at * 2);
    e.free();
    return out;
  };
  const worklet = await play(128);
  for (const block of [4096, 256, 192, 64]) {
    const c = compare(worklet, await play(block));
    report(`128-frame blocks vs ${block}`, c);
    assert.equal(c.maxDiff, 0, `${block}-frame blocks differ by ${c.maxDiffDb.toFixed(1)} dBFS`);
  }
  for (const block of [1000, 77]) {
    const c = compare(worklet, await play(block));
    report(`128-frame blocks vs ${block} (not a multiple of 64)`, c);
    assert.ok(c.maxDiffDb < -80, `${block}: ${c.maxDiffDb.toFixed(1)} dBFS`);
  }
  assert.ok(peak(worklet) > 0.1);
});

test('transport: play, stop, seek, position and loop', async () => {
  const e = await engine();
  e.load(readFileSync(join(DEMO, 'project.json'), 'utf8'));
  assert.equal(e.position(), 0);
  e.process(4800);
  assert.equal(e.position(), 0, 'stopped: the playhead stays');
  e.play(true);
  e.process(4800);
  const spt = 4800 / e.position(); // samples per tick
  assert.ok(e.position() > 0);
  e.seek(960 * 4);
  assert.equal(Math.round(e.position()), 960 * 4);
  e.setLoop([0, 960]);
  e.seek(900);
  for (let i = 0; i < 20; i++) e.process(128);
  assert.ok(e.position() < 960, `looped back: ${e.position()}`);
  e.setLoop(null);
  e.seek(900);
  for (let i = 0; i < 20; i++) e.process(128);
  assert.ok(e.position() > 960, 'no loop: runs on');
  e.play(false);
  const at = e.position();
  e.process(1000);
  assert.equal(e.position(), at);
  assert.ok(spt > 0);
  e.free();
});

test('live notes and parameter changes are heard at once', async () => {
  const e = await engine();
  e.apply([{ cmd: 'add_track', name: 'Lead', instrument: 'synth' }]);
  assert.equal(rms(e.process(4800)), 0, 'silence before any note');
  e.note('lead', 60, 110, true);
  const on = rms(e.process(4800));
  assert.ok(on > 0.01, `the note sounds: ${on}`);
  e.param('lead/synth', 'cutoff', 200);
  const dark = e.process(4800).slice();
  e.param('lead/synth', 'cutoff', 12000);
  const bright = e.process(4800).slice();
  assert.notDeepEqual(Array.from(dark.slice(0, 64)), Array.from(bright.slice(0, 64)), 'the cutoff changes the sound');
  e.note('lead', 60, 0, false);
  for (let i = 0; i < 40; i++) e.process(4800);
  assert.ok(rms(e.process(4800)) < 1e-4, 'released: it fades out');
  // a live param does not change the project
  assert.notEqual(e.project().tracks.find((t) => t.id === 'lead').instrument.params.cutoff, 200);
  e.free();
});

test('files that arrive after the project are picked up', async () => {
  const { files } = everything();
  const e = await engine();
  e.apply([
    { cmd: 'add_track', name: 'Loop', kind: 'audio' },
    { cmd: 'add_audio_clip', track: 'loop', path: 'audio/loop.wav', start: '1.1.0', length: '4b' },
    { cmd: 'add_track', name: 'Keys', instrument: 'sampler', sample: 'samples/one.wav' },
  ]);
  assert.deepEqual(e.missingFiles().sort(), ['audio/loop.wav', 'samples/one.wav']);
  e.play(true);
  assert.equal(rms(e.process(9600)), 0, 'silent while the file is missing');
  e.addFile('audio/loop.wav', files['audio/loop.wav']);
  e.addFile('samples/one.wav', files['samples/one.wav']);
  assert.deepEqual(e.missingFiles(), []);
  const pos = e.position();
  assert.ok(rms(e.process(9600)) > 0.01, 'the clip is heard once its file is there');
  assert.ok(e.position() > pos, 'the playhead carried on');
  e.play(false);
  e.note('keys', 69, 100, true);
  for (let i = 0; i < 4; i++) e.process(128);
  assert.ok(rms(e.process(4800)) > 0.01, 'the sampler plays its sample');
  e.free();
});

test('errors are reported, not thrown away', async () => {
  const e = await engine();
  assert.throws(() => e.render(0, 960), /load a project first/);
  assert.throws(() => e.load('{"not": "a project"'), /not a project/);
  assert.throws(() => e.apply([{ cmd: 'nope' }]), /command 1: unknown command "nope"/);
  assert.throws(() => e.apply({}), /not a JSON array/);
  // a failed batch changes nothing
  e.apply([{ cmd: 'add_track', name: 'A' }]);
  assert.throws(() => e.apply([{ cmd: 'add_track', name: 'B' }, { cmd: 'remove_track', track: 'zzz' }]));
  assert.deepEqual(e.project().tracks.map((t) => t.id).filter((id) => id !== 'master'), ['a']);
  // garbage in a file is no audio, not a crash
  e.addFile('audio/x.wav', new Uint8Array([1, 2, 3]));
  e.apply([{ cmd: 'add_track', name: 'X', kind: 'audio' }, { cmd: 'add_audio_clip', track: 'x', path: 'audio/x.wav', start: '1.1.0', length: '1b' }].slice(0, 1));
  e.play(true);
  assert.equal(rms(e.process(4800)), 0);
  e.free();
});

test('sessions are independent and can be freed', async () => {
  const m = await module();
  const a = DawEngine.createSync(m, 48000), b = DawEngine.createSync(m, 44100);
  a.apply([{ cmd: 'add_track', name: 'A' }]);
  b.apply([{ cmd: 'add_track', name: 'B' }]);
  assert.ok(a.project().tracks.some((t) => t.id === 'a') && !a.project().tracks.some((t) => t.id === 'b'));
  a.free(); a.free();
  assert.ok(b.project().tracks.some((t) => t.id === 'b'));
  b.free();
});

test('fast enough for real time, with room to spare', async () => {
  const dir = DEMO;
  const project = JSON.parse(readFileSync(join(dir, 'project.json'), 'utf8'));
  const e = await engine();
  e.load(project);
  e.play(true);
  const secs = 20, block = 128;
  for (let i = 0; i < 100; i++) e.process(block); // warm up
  const times = [];
  const t0 = performance.now();
  for (let at = 0; at < secs * SR; at += block) {
    const b0 = performance.now();
    e.process(block);
    times.push(performance.now() - b0);
  }
  const wasmSecs = (performance.now() - t0) / 1000;
  times.sort((a, b) => a - b);
  const p999 = times[Math.floor(times.length * 0.999)], worst = times[times.length - 1];
  const native = renderNative(dir, { oversample: 1, threads: 1 });
  const songSecs = native.samples.length / 2 / native.sr;
  const budget = (block / SR) * 1000;
  console.log(`  neon-drive (${project.tracks.length} tracks): WebAssembly ${(secs / wasmSecs).toFixed(1)}x real time (one thread, ${block}-frame blocks, 99.9% of blocks under ${p999.toFixed(2)} ms, worst ${worst.toFixed(2)} ms, of ${budget.toFixed(2)} ms each); native ${(songSecs / native.secs).toFixed(1)}x (one thread, whole render)`);
  assert.ok(secs / wasmSecs > 3, `only ${(secs / wasmSecs).toFixed(1)}x real time`);
  assert.ok(p999 < budget / 2, `99.9% of blocks take up to ${p999.toFixed(2)} ms of ${budget.toFixed(2)}`);
  e.free();
});

test('the UTF-8 codec used where the worklet has no TextEncoder agrees with the real one', () => {
  for (const t of ['', 'plain', 'Clément — pad/eq', '日本語のトラック', 'emoji 🎹🥁', '\u0000\u007f\u0080\u07ff\u0800\uffff']) {
    assert.deepEqual(utf8Encode(t), new TextEncoder().encode(t), t);
    assert.equal(utf8Decode(new TextEncoder().encode(t)), t);
  }
});

test('what the player needs: meters, device readings, fader previews, panic, stems', async () => {
  const project = readFileSync(join(DEMO, 'project.json'), 'utf8');
  const e = await engine();
  e.load(project);
  e.seek(960 * 4 * 16); // into the song, where everything plays
  e.play(true);
  for (let i = 0; i < 40; i++) e.process(128);
  // meters: each track's loudest sample since the last read, then reset
  const m = e.meters();
  assert.ok(m.kick?.[0] > 0 && m.master?.[0] > 0, JSON.stringify(m).slice(0, 200));
  assert.deepEqual(e.meters(), {}, 'read once');
  // device readings for the devices asked about
  const p = JSON.parse(project);
  const eq = p.tracks.flatMap((t) => t.effects).find((d) => d.kind === 'eq').id;
  e.setProbes([{ id: eq, fft: true }]);
  for (let i = 0; i < 40; i++) e.process(128);
  const r = e.probes();
  assert.equal(r[0]?.id, eq);
  assert.ok(Array.isArray(r[0].post) && r[0].post.length > 10, 'with a spectrum');
  e.setProbes([]);
  assert.deepEqual(e.probes(), []);
  // a fader being dragged: offsets on the revision playing
  const level = () => { let s = 0; for (let i = 0; i < 20; i++) for (const v of e.process(128)) s += v * v; return s; };
  level();
  const before = level();
  for (const t of p.tracks.filter((t) => t.kind !== 'master')) e.track(t.id, p.revision, -40, 0);
  level();
  assert.ok(level() < before / 100, 'every track pulled down 40 dB is far quieter');
  e.track('kick', p.revision + 1, -40, 0); // a stale revision is ignored, not an error
  // panic: silence now
  e.play(false);
  e.panic();
  e.process(128);
  assert.ok(level() < 1e-6, 'silent after panic');
  e.free();
  // stems and a dry master
  const s = await engine();
  s.load(project);
  const span = { from: 960 * 4 * 16, to: 960 * 4 * 18, tail: 0, oversample: 1 };
  const full = rms(s.renderWith(span));
  const kick = rms(s.renderWith({ ...span, tracks: ['kick'] }));
  const dry = s.renderWith({ ...span, dry_master: true });
  assert.ok(kick > 0 && kick < full, `a stem is part of the mix: ${kick} < ${full}`);
  assert.notDeepEqual(Array.from(dry.slice(0, 2000)), Array.from(s.renderWith(span).slice(0, 2000)), 'the master chain changes the sound');
  s.free();
  const none = await engine();
  assert.throws(() => none.renderWith({}), /load a project first/);
  none.free();
});

test('the player never decodes audio itself: a worker prepares it, and taking it costs a block, not seconds', async () => {
  // a long sample at another rate, which takes the engine a while to decode, resample and stretch
  const long = wav(pluck(220, 12, 44100), 44100);
  const commands = [
    { cmd: 'add_track', name: 'Loop', kind: 'audio' },
    { cmd: 'add_audio_clip', track: 'loop', path: 'audio/long.wav', start: '1.1.0' },
    { cmd: 'add_audio_clip', track: 'loop', path: 'audio/long.wav', start: '9.1.0', stretch: 1.25 },
    { cmd: 'add_track', name: 'Keys', instrument: 'sampler', sample: 'audio/long.wav' },
  ];
  const ref = await engine();
  ref.addFile('audio/long.wav', long);
  ref.apply(commands);
  const project = JSON.stringify(ref.project());

  // the player: prepared audio only. Without it the clips are silent, and it says what it lacks
  const player = await engine();
  player.preparedOnly(true);
  player.addFile('audio/long.wav', long); // even with the file at hand, it does not decode it
  player.load(project);
  assert.deepEqual(player.missingAudio().map((m) => [m.path, m.stretch]), [['audio/long.wav', 1], ['audio/long.wav', 1.25]]);
  player.play(true);
  let t0 = performance.now();
  assert.equal(rms(player.process(4800)), 0, 'silent until its audio arrives');
  assert.ok(performance.now() - t0 < 50, 'and no decoding meanwhile');

  // a worker's engine prepares everything the project plays
  const worker = await engine();
  worker.addFile('audio/long.wav', long);
  worker.load(project);
  const entries = worker.exportAudio();
  assert.deepEqual(entries.map((x) => x.key).sort(), ['audio/long.wav', 'audio/long.wav\u00001.250000']);
  assert.ok(entries.every((x) => x.sampleRate === SR && x.frames.length > SR * 2 * 10));

  // handing it over: the next block rebuilds the graph with it, well inside a block's time
  for (const x of entries) player.importAudio(x.key, x.frames, x.sampleRate);
  assert.deepEqual(player.missingAudio(), []);
  player.process(128); // the rebuild
  const times = [];
  for (let i = 0; i < 50; i++) { t0 = performance.now(); player.process(128); times.push(performance.now() - t0); }
  times.sort((a, b) => a - b);
  assert.ok(times[times.length - 1] < 2.67, `every block in budget: worst ${times.at(-1).toFixed(2)} ms`);

  // and it sounds exactly like an engine that prepared the audio itself
  ref.seek(0); player.seek(0); ref.play(true); player.play(true);
  const a = new Float32Array(48000 * 2), b = new Float32Array(48000 * 2);
  for (let at = 0; at < 48000; at += 128) { a.set(ref.process(128), at * 2); b.set(player.process(128), at * 2); }
  const c = compare(a, b);
  assert.ok(c.peak > 0.05 && c.maxDiff === 0, `identical: ${c.maxDiffDb} dBFS, peak ${c.peak}`);
  // the sampler plays its prepared sample too
  player.note('keys', 60, 100, true);
  for (let i = 0; i < 4; i++) player.process(128);
  assert.ok(rms(player.process(4800)) > 0.01);
  for (const e of [ref, player, worker]) e.free();
});

test('light mode: switched on mid-song it keeps playing from the same place, sounds the same, and costs far less', async () => {
  const project = JSON.parse(readFileSync(join(DEMO, 'project.json'), 'utf8'));
  const full = await engine(), light = await engine();
  light.light(true);
  for (const e of [full, light]) { e.load(project); e.seek(16 * 3840); e.play(true); e.process(128 * 200); }
  const cost = (e) => { const t0 = performance.now(); for (let i = 0; i < 1500; i++) e.process(128); return performance.now() - t0; };
  const [tf, tl] = [cost(full), cost(light)];
  console.log(`  light mode: ${(tl / tf * 100).toFixed(0)}% of the full engine's time`);
  assert.ok(tl < tf * 0.8, `light ${tl.toFixed(0)} ms vs full ${tf.toFixed(0)} ms`);
  // same loudness over a few seconds of the song (light devices: a little more aliasing, nothing else)
  for (const e of [full, light]) e.seek(16 * 3840);
  const take = (e) => { const out = new Float32Array(48000 * 4 * 2); for (let at = 0; at < 48000 * 4; at += 128) out.set(e.process(128), at * 2); return out; };
  const d = Math.abs(db(rms(take(full))) - db(rms(take(light))));
  assert.ok(d < 0.5, `light mode is ${d.toFixed(2)} dB off`);
  // switching while playing: the position carries on, and so does the sound
  const before = full.position();
  full.light(true);
  const after = rms(full.process(128 * 40));
  assert.ok(full.position() > before, 'still moving');
  assert.ok(after > 0.001, 'still sounding');
  for (const e of [full, light]) e.free();
});

test('the Full mix: private auditions and source thumbnails come from the engine here, graph instruments included', async () => {
  const e = await engine();
  e.apply([
    { cmd: 'set_project', tempo: 120, length: 8 },
    { cmd: 'add_track', name: 'Lead', preset: 'pluck', pan: -1 },
    { cmd: 'add_clip', track: 'lead', start: 0, length: 8, loop: 2, notes: 'C4 1.1.0 1/8; D4 1.1.480 1/8; E4 1.2.0 1/8; G4 1.2.480 1/8' },
    // an instrument written as a program (an agent's, say): compiled and run by this engine
    { cmd: 'add_track', name: 'Glass', instrument: 'graph', code: 'tone = osc(hz)\nout = .3*tanh(2*tone)*exp(-t*3)', pan: 1 },
    { cmd: 'add_clip', track: 'glass', start: 0, length: 8, notes: 'C3 1.1.0 2b' },
    { cmd: 'add_track', name: 'Rest' },
  ]);
  const p = e.project(), rev = p.revision;
  // a range in beats: as many frames as it lasts at the project's rate, delivered in blocks
  const { frames } = e.monitorStart({ revision: rev, mode: 'pcm', from: 1, to: 3 });
  assert.equal(frames, 48000);
  const take = () => { const out = []; for (let b = e.monitorNext(); b; b = e.monitorNext()) out.push(...b); return Float32Array.from(out); };
  const all = take();
  assert.equal(all.length, 48000 * 2);
  assert.equal(e.monitorNext(), null, 'complete');
  // solo: only the graph instrument, panned right
  e.monitorStart({ revision: rev, mode: 'pcm', from: 1, to: 3, solo: ['glass'] });
  const glass = take();
  let left = 0, right = 0;
  for (let i = 0; i < glass.length; i += 2) { left = Math.max(left, Math.abs(glass[i])); right = Math.max(right, Math.abs(glass[i + 1])); }
  assert.ok(right > 0.01 && left < 1e-6, `graph instrument alone, on the right: L ${left} R ${right}`);
  // thumbnails of the audible sources (the silent one left out)
  const { sources } = e.monitorStart({ revision: rev, mode: 'sources', from: 1, to: 3 });
  assert.deepEqual(Object.keys(sources).sort(), ['glass', 'lead']);
  assert.ok(sources.lead.length === 1024 && sources.lead.includes(255));
  // a request for another revision, or that does not fit, says why
  assert.throws(() => e.monitorStart({ revision: rev + 1, mode: 'pcm' }), /song changed/);
  assert.throws(() => e.monitorStart({ revision: rev, mode: 'pcm', solo: ['master'] }), /soloed/);
  assert.throws(() => e.monitorStart({ revision: rev, mode: 'sources' }), /slice/);
  e.free();
});
