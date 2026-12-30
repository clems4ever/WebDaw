// Private auditions for the Full mix, rendered in a worker with the browser's engine (the server
// makes no sound): the audio of a range of the song or of a proposed variation, its overview
// peaks, or a thumbnail of each source. Results stream back as they are rendered, so playback
// and drawing start at once; terminating the worker abandons the job.
//
//   const w = new Worker('/engine/monitor-worker.js', { type: 'module' });
//   w.postMessage({ module, project, files, request });   // request: see DawEngine.monitorStart;
//   mode 'live' is paced to stay a few seconds ahead of real time, the others run flat out
//   from it: {type:'start', frames, sampleRate}, then {type:'pcm', pos, samples} (interleaved
//   stereo Float32Array, `pos` in frames) or {type:'peaks', pos, peaks} (one per 128 frames,
//   `pos` in frames), then {type:'done'}; or {type:'sources', sources}; or {type:'error', message}.
import { DawEngine } from './engine.js';

export const STRIDE = 128;
// about a tenth of a second per message at 48 kHz: smooth to play, cheap to post
const BATCH = 4096;
// a live audition (played from a position while it is rendered) stays this far ahead of the
// listener, so stopping a long song after a second costs about this much work, not the song
const LEAD_SECONDS = 4;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

self.onmessage = async (e) => {
  const { module, project, files, request } = e.data;
  try {
    const p = typeof project === 'string' ? JSON.parse(project) : project;
    const engine = await DawEngine.create(module, p.sample_rate);
    for (const [path, bytes] of Object.entries(files || {})) engine.addFile(path, bytes);
    engine.load(project);
    const started = engine.monitorStart(request);
    if (started.sources) { self.postMessage({ type: 'sources', sources: started.sources }); engine.free(); return; }
    const frames = started.frames, peaks = request.mode === 'peaks', live = request.mode === 'live';
    const t0 = performance.now();
    self.postMessage({ type: 'start', frames, sampleRate: p.sample_rate });
    let pos = 0, sent = 0, batch = new Float32Array(BATCH * 2), used = 0;
    let peak = 0, inBin = 0, bins = [];
    const flush = (last) => {
      if (peaks) {
        if (last && inBin) { bins.push(peak); peak = 0; inBin = 0; }
        if (bins.length) { const out = Float32Array.from(bins); self.postMessage({ type: 'peaks', pos: sent, peaks: out }, [out.buffer]); sent += bins.length * STRIDE; bins = []; }
        return;
      }
      if (!used) return;
      const out = batch.slice(0, used * 2);
      self.postMessage({ type: 'pcm', pos: sent, samples: out }, [out.buffer]);
      sent += used; used = 0;
    };
    for (let block = engine.monitorNext(); block; block = engine.monitorNext()) {
      const n = block.length / 2;
      if (peaks) {
        for (let i = 0; i < n; i++) {
          peak = Math.max(peak, Math.abs(block[2 * i]), Math.abs(block[2 * i + 1]));
          if (++inBin === STRIDE) { bins.push(peak); peak = 0; inBin = 0; }
        }
        if (bins.length * STRIDE >= BATCH * 8) flush(false);
      } else {
        for (let i = 0; i < n;) {
          const k = Math.min(n - i, BATCH - used);
          batch.set(block.subarray(2 * i, 2 * (i + k)), used * 2);
          used += k; i += k;
          if (used === BATCH) flush(false);
        }
      }
      pos += n;
      if (live) {
        const ahead = sent / p.sample_rate - (performance.now() - t0) / 1000;
        if (ahead > LEAD_SECONDS) await sleep((ahead - LEAD_SECONDS) * 1000);
      }
    }
    flush(true);
    engine.free();
    self.postMessage({ type: 'done', frames: pos });
  } catch (err) {
    self.postMessage({ type: 'error', message: String(err?.message ?? err) });
  }
};
