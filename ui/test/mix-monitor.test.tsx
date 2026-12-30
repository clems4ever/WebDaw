// The Full mix's monitor: auditions rendered by the browser's engine in a worker, never asked of
// the server.
import { expect, test } from 'vitest';
import { HttpError } from '../src/api/client';
import { filesFor, read, sources } from '../src/state/monitor';
import { _engine } from '../src/state/engine';
import { loadSong } from './render';
import { server } from './server';
import { FakeWorker } from './setup';

test('an audition streams from a worker, with the files it needs, and the server hears nothing of it', async () => {
  await loadSong();
  const p = (await import('../src/state/store')).get().project!;
  // a webhook's take brings its own recording
  const body = { revision: p.revision, mode: 'pcm' as const, from: 0, to: 0.5, variation: { cmd: 'vary_slice', idea: { clips: [{ clip: 'x', path: 'audio/branches/b1/take.wav' }] }, variant: 3 } };
  expect(filesFor(p, body)).toContain('audio/branches/b1/take.wav');
  server.files['audio/branches/b1/take.wav'] = new Uint8Array([82, 73, 70, 70]);
  const got: [number, number, number, number][] = [];
  await read(p, body, new AbortController().signal, (samples, pos, frames, rate) => got.push([samples.length, pos, frames, rate]));
  expect(got.reduce((n, g) => n + g[0] / 2, 0)).toBe(12000);
  expect(got.every((g) => g[2] === 12000 && g[3] === 48000)).toBe(true);
  const job = FakeWorker.all.at(-1)!;
  expect(job.url).toBe('/engine/monitor-worker.js');
  expect(Object.keys(job.posted[0].files)).toContain('audio/branches/b1/take.wav');
  expect(job.terminated).toBe(true);
  expect(server.calls.some((c) => c.song === '/mix-preview')).toBe(false);
  expect(await sources(p, { revision: p.revision, mode: 'sources', from: 0, to: 1 }, new AbortController().signal)).toEqual({ bass: [0, 20, 255], drums: [255, 0, 0] });
});

test('a stale audition asks the mix to reload; others say why; aborting stops the worker', async () => {
  await loadSong();
  const p = (await import('../src/state/store')).get().project!;
  const body = { revision: p.revision, mode: 'pcm' as const, from: 0, to: 1 };
  FakeWorker.fail = 'The song changed. Refresh the mix and try again.';
  const stale = await read(p, body, new AbortController().signal, () => {}).catch((e) => e);
  expect(stale).toBeInstanceOf(HttpError);
  expect(stale.status).toBe(409);
  FakeWorker.fail = 'Select a non-empty range inside the song or take';
  const bad = await read(p, body, new AbortController().signal, () => {}).catch((e) => e);
  expect(bad).not.toBeInstanceOf(HttpError);
  expect(bad.message).toContain('non-empty range');
  FakeWorker.fail = '';
  const stop = new AbortController();
  const pending = read(p, { ...body, to: 100 }, stop.signal, () => stop.abort()).catch((e) => e);
  expect((await pending).name).toBe('AbortError');
  expect(FakeWorker.all.at(-1)!.terminated).toBe(true);
  // without the engine nothing can be previewed
  server.engineServed = false; _engine.module = null;
  await expect(read(p, body, new AbortController().signal, () => {})).rejects.toThrow(/audio engine/);
  _engine.module = null;
});
