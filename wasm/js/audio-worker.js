// Prepares a project's audio for the player, in a worker: files decoded, resampled to the
// player's rate and time-stretched as their clips ask. That work can take seconds for a long
// sample; done in the audio thread it would stop playback, so the player only ever takes the
// result (DawEngine.importAudio), never does it itself.
//
//   const w = new Worker('/engine/audio-worker.js', { type: 'module' });
//   w.postMessage({ module, sampleRate, project, files });   // files: { path: bytes }
//   w.onmessage = (e) => e.data.entries ([{key, sampleRate, frames}]) or e.data.error
import { DawEngine } from './engine.js';

self.onmessage = async (e) => {
  const { module, sampleRate, project, files } = e.data;
  try {
    const engine = await DawEngine.create(module, sampleRate);
    for (const [path, bytes] of Object.entries(files || {})) engine.addFile(path, bytes);
    engine.load(project); // preparing the graph prepares the audio it plays
    const entries = engine.exportAudio();
    engine.free();
    self.postMessage({ entries }, entries.map((x) => x.frames.buffer));
  } catch (err) {
    self.postMessage({ error: String(err?.message ?? err) });
  }
};
