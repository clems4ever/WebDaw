// Local monitoring: live notes from a MIDI keyboard are played by the engine in this browser
// (an AudioWorklet beside the server's stream) instead of the server, when the track can be.
import { beforeEach, describe, expect, test } from 'vitest';
import { MidiPanel } from '../src/components/Midi';
import { get, live, set } from '../src/state/store';
import { audioOff, audioOn } from '../src/state/actions';
import { _midi, initMidi } from '../src/state/midi';
import { _local, localGap, localParams, playsLocally, setLocalMonitor, stopLocal } from '../src/state/local';
import { loadSong, renderUI, until } from './render';
import { server } from './server';
import { FakeAudioContext, FakeWorkletNode } from './setup';
import { settle } from './devices-helpers';

// the smallest valid WebAssembly module: what the app compiles before handing it to the worklet
const WASM = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
let served: boolean, modules: string[];

class FakeInput {
  type = 'input' as const; state = 'connected';
  onmidimessage: ((e: { data: Uint8Array; timeStamp: number }) => void) | null = null;
  id = 'mpk'; name = 'MPK mini 3'; manufacturer = 'AKAI';
  send(...bytes: number[]) { this.onmidimessage?.({ data: new Uint8Array(bytes), timeStamp: performance.now() }); }
}
let mpk: FakeInput;

const engineNode = () => FakeWorkletNode.all.find((n) => n.name === 'daw-engine');
const posted = (type: string) => (engineNode()?.port.posted ?? []).filter((m: any) => m.type === type) as any[];
const serverNotes = () => server.sentOfType('note');

beforeEach(async () => {
  served = true; modules = [];
  const fake = globalThis.fetch; // the fake server's
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url.endsWith('/engine/daw.wasm')) return served ? new Response(WASM) : new Response('missing', { status: 404 });
    return fake(input, init);
  }) as typeof fetch;
  mpk = new FakeInput();
  const access = { inputs: new Map([['mpk', mpk]]), outputs: new Map(), onstatechange: null };
  Object.defineProperty(navigator, 'requestMIDIAccess', { value: async () => access, configurable: true, writable: true });
  Object.defineProperty(navigator.permissions, 'query', { value: async () => ({ state: 'granted' }), configurable: true, writable: true });
  stopLocal(); _local.unavailable = '';
  _midi.state.held.clear();
  await loadSong({ socket: true });
  // the same fake, noting which worklet modules are loaded into it
  const addModule = async (u: string) => { modules.push(u); };
  (globalThis as any).AudioContext = class extends FakeAudioContext { audioWorklet = { addModule } as unknown as FakeAudioContext['audioWorklet']; };
  await initMidi();
  set({ sel: { track: 'bass', clip: null } });
});

/** Audio on, and the engine loaded into it. */
async function ready() {
  await audioOn();
  await until(() => get().localReady || get().localProblem);
}

describe('playing live notes in this browser', () => {
  test('with audio on and a keyboard, the engine starts beside the stream and plays the notes', async () => {
    await ready();
    expect(get().localReady).toBe(true);
    expect(modules).toEqual([new URL('/worklet.js', location.origin).href, '/engine/worklet.js']); // the stream's, then the engine's
    const node = engineNode()!;
    expect(node.connected[0]).toBe(live.audio!.gain); // through the listening volume
    expect(playsLocally('bass')).toBe(true);
    mpk.send(0x90, 60, 100);
    set({ sel: { track: 'drums', clip: null } });
    mpk.send(0x80, 60, 0);
    expect(posted('note')).toEqual([{ type: 'note', track: 'bass', pitch: 60, velocity: 100, on: true }, { type: 'note', track: 'bass', pitch: 60, velocity: 0, on: false }]);
    expect(serverNotes()).toEqual([]); // no round trip
  });

  test('it follows the project, and knobs being dragged', async () => {
    await ready();
    const before = posted('load').length;
    set({ project: { ...get().project!, revision: 99 } });
    expect(posted('load').length).toBe(before + 1);
    expect(JSON.parse(posted('load').at(-1).project).revision).toBe(99);
    localParams('bass/synth', { cutoff: 300, resonance: 0.5 });
    expect(posted('param')).toEqual([{ type: 'param', device: 'bass/synth', name: 'cutoff', value: 300 }, { type: 'param', device: 'bass/synth', name: 'resonance', value: 0.5 }]);
  });

  test('tracks with samples or plugins keep the server path', async () => {
    await ready();
    const track = (id: string) => get().project!.tracks.find((t) => t.id === id);
    expect(localGap(track('keys'))).toContain('samples');
    expect(localGap(track('strings'))).toContain('samples');
    expect(localGap(track('plug'))).toContain('plugin');
    expect(localGap(undefined)).toBe('no track');
    set({ sel: { track: 'keys', clip: null } });
    mpk.send(0x90, 62, 90); mpk.send(0x80, 62, 0);
    expect(serverNotes().map((n) => [n.track, n.on])).toEqual([['keys', true], ['keys', false]]);
    expect(posted('note')).toEqual([]);
    await renderUI(<MidiPanel />);
    await until(() => document.body.textContent?.includes('Keys goes through the server: it plays samples'));
  });

  test('when the engine is not served, notes go through the server and the panel says why', async () => {
    served = false;
    await ready();
    expect(get().localProblem).toContain('not served here (404)');
    expect(engineNode()).toBeUndefined();
    mpk.send(0x90, 60, 100);
    expect(serverNotes()).toHaveLength(1);
    await renderUI(<MidiPanel />);
    await until(() => document.body.textContent?.includes('Not available here'));
  });

  test('it can be switched off (remembered), and goes with the audio', async () => {
    await ready();
    await renderUI(<MidiPanel />);
    expect(document.body.textContent).toContain('notes sound as you play them');
    setLocalMonitor(false);
    expect(localStorage.getItem('daw-local-monitor')).toBe('0');
    expect(get().localReady).toBe(false);
    mpk.send(0x90, 60, 100); mpk.send(0x80, 60, 0);
    expect(serverNotes()).toHaveLength(2);
    await until(() => document.body.textContent?.includes('everyone listening hears them'));
    setLocalMonitor(true);
    await until(() => get().localReady);
    audioOff();
    expect(get().localReady).toBe(false);
    expect(playsLocally('bass')).toBe(false);
  });

  test('the first note turns audio on and gets the engine ready for the next', async () => {
    expect(get().audioOn).toBe(false);
    mpk.send(0x90, 60, 100); // heard through the server: nothing is loaded yet
    expect(serverNotes()).toHaveLength(1);
    await until(() => get().localReady);
    mpk.send(0x80, 60, 0); // its release goes where the note went
    expect(serverNotes()).toHaveLength(2);
    mpk.send(0x90, 64, 100);
    await settle();
    expect(posted('note')).toHaveLength(1);
  });
});
