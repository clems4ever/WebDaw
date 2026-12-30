// Puts the browser engine where the app loads it from (public/engine/, served as /engine/):
// its JavaScript wrapper, AudioWorklet and render worker from wasm/js, and the WebAssembly module when it has
// been built (cargo build --release -p daw-wasm --target wasm32-unknown-unknown, or $DAW_WASM).
// Without the module nothing can play: the server makes no sound.
import { copyFileSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ui = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(ui, 'public/engine');
mkdirSync(out, { recursive: true });
for (const f of ['engine.js', 'worklet.js', 'render-worker.js', 'audio-worker.js', 'monitor-worker.js']) copyFileSync(join(ui, '../wasm/js', f), join(out, f));
const wasm = process.env.DAW_WASM || join(ui, '../target/wasm32-unknown-unknown/release/daw_wasm.wasm');
if (existsSync(wasm)) {
  copyFileSync(wasm, join(out, 'daw.wasm'));
  console.log('engine: copied', wasm);
} else {
  console.log('engine: no WebAssembly module at', wasm, '(build it: nothing can play without it)');
}
