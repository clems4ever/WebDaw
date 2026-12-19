// Renders a project offline, in a worker so the page stays responsive: exports, and renders an
// agent asked for. The engine is the same as the player's; the result is a WAV file.
//
//   const w = new Worker('/engine/render-worker.js', { type: 'module' });
//   w.postMessage({ module, project, files, sampleRate, opts, bits });  // opts as DawEngine.renderWith
//   w.onmessage = (e) => e.data.wav (an ArrayBuffer) or e.data.error
import { DawEngine } from './engine.js';

/** Interleaved stereo float samples as a WAV file: 16 or 24-bit (TPDF-dithered) or 32-bit float. */
export function encodeWav(x, sampleRate, bits = 24) {
  const frames = x.length / 2, bytes = bits === 32 ? 4 : bits / 8;
  const buf = new ArrayBuffer(44 + frames * 2 * bytes), v = new DataView(buf);
  const str = (o, s) => { for (let i = 0; i < s.length; i++) v.setUint8(o + i, s.charCodeAt(i)); };
  str(0, 'RIFF'); v.setUint32(4, 36 + frames * 2 * bytes, true); str(8, 'WAVE'); str(12, 'fmt ');
  v.setUint32(16, 16, true); v.setUint16(20, bits === 32 ? 3 : 1, true); v.setUint16(22, 2, true);
  v.setUint32(24, sampleRate, true); v.setUint32(28, sampleRate * 2 * bytes, true); v.setUint16(32, 2 * bytes, true); v.setUint16(34, bits, true);
  str(36, 'data'); v.setUint32(40, frames * 2 * bytes, true);
  let o = 44;
  if (bits === 32) { for (let i = 0; i < x.length; i++, o += 4) v.setFloat32(o, x[i], true); return buf; }
  const full = 2 ** (bits - 1) - 1;
  for (let i = 0; i < x.length; i++, o += bytes) {
    const d = (Math.random() + Math.random() - 1) / full; // ±1 LSB, triangular
    const s = Math.max(-full - 1, Math.min(full, Math.round((x[i] + d) * full)));
    if (bytes === 2) v.setInt16(o, s, true);
    else { v.setUint8(o, s & 0xff); v.setUint8(o + 1, (s >> 8) & 0xff); v.setUint8(o + 2, (s >> 16) & 0xff); }
  }
  return buf;
}

self.onmessage = async (e) => {
  const { module, project, files, sampleRate, opts, bits } = e.data;
  try {
    const engine = await DawEngine.create(module, sampleRate);
    for (const [path, bytes] of Object.entries(files || {})) engine.addFile(path, bytes);
    engine.load(project);
    const missing = engine.missingFiles();
    const x = engine.renderWith(opts || {});
    engine.free();
    const wav = encodeWav(x, sampleRate, bits ?? 24);
    let peak = 0;
    for (const s of x) peak = Math.max(peak, Math.abs(s));
    self.postMessage({ wav, frames: x.length / 2, peak, missing }, [wav]);
  } catch (err) {
    self.postMessage({ error: String(err?.message ?? err) });
  }
};
