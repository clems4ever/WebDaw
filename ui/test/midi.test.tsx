// MIDI keyboards: found and watched through Web MIDI (a fake one here, an Akai MPK mini), their
// notes play the selected instrument track, and recording turns them into a clip, pass after
// pass of a loop.
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { MidiButton, MidiPanel } from '../src/components/Midi';
import { get, live, runFrame, set } from '../src/state/store';
import { audioOn, nowTick, toggleRecord } from '../src/state/actions';
import { toEngine } from './devices-helpers';
import { _midi, initMidi, setQuantize } from '../src/state/midi';
import { loadSong, renderUI, until } from './render';
import { server } from './server';
import { settle } from './devices-helpers';

class FakeInput {
  type = 'input' as const;
  state: 'connected' | 'disconnected' = 'connected';
  onmidimessage: ((e: { data: Uint8Array; timeStamp: number }) => void) | null = null;
  constructor(public id: string, public name: string, public manufacturer: string) {}
  send(...bytes: number[]) { this.onmidimessage?.({ data: new Uint8Array(bytes), timeStamp: performance.now() }); }
}
class FakeAccess {
  inputs = new Map<string, FakeInput>();
  outputs = new Map();
  onstatechange: ((e: { port: FakeInput }) => void) | null = null;
  plug(i: FakeInput) { i.state = 'connected'; this.inputs.set(i.id, i); this.onstatechange?.({ port: i }); }
  unplug(i: FakeInput) { i.state = 'disconnected'; this.onstatechange?.({ port: i }); }
}

let access: FakeAccess, mpk: FakeInput, permission: string, asked: number;
const define = (obj: object, key: string, value: unknown) => Object.defineProperty(obj, key, { value, configurable: true, writable: true });
const toasts = () => [...document.querySelectorAll('.mantine-Notification-root')].map((n) => n.textContent || '');
const notes = () => server.sentOfType('note');
const btn = (label: string) => until(() => [...document.querySelectorAll<HTMLElement>('button')].find((b) => b.textContent?.trim() === label));

beforeEach(async () => {
  access = new FakeAccess();
  mpk = new FakeInput('mpk', 'MPK mini 3', 'AKAI');
  access.inputs.set(mpk.id, mpk);
  permission = 'prompt'; asked = 0;
  define(navigator, 'requestMIDIAccess', async () => { asked++; if (permission === 'denied') throw new Error('Permission denied'); return access; });
  define(navigator.permissions, 'query', async () => ({ state: permission }));
  localStorage.removeItem('daw-midi-off'); localStorage.removeItem('daw-midi-quantize');
  set({ midiStatus: 'off', midiDevices: [], midiOff: [], midiSeen: {}, midiQuantize: 'Off' });
  _midi.state.held.clear(); _midi.state.sustained.clear(); _midi.state.pedal = false; _midi.state.warned = -Infinity;
  await loadSong({ socket: true });
});

afterEach(async () => { vi.restoreAllMocks(); if (_midi.rec.on) await toggleRecord(); });

// The heard playhead moves with the clock while playing; the recording tests hold the clock
// still between steps, so a note lands exactly where the test put the playhead however slowly
// the browser runs (coverage instrumentation makes it slow). The clock still advances a little
// on every read, so waiting helpers time out as usual.
let clock = 0;
function freezeClock() {
  clock = performance.now();
  vi.spyOn(performance, 'now').mockImplementation(() => (clock += 1e-6));
}

/** Put the heard playhead exactly at `tick`, playing (as the server's transport events do). */
function playhead(tick: number) {
  server.emit({ type: 'transport', playing: true, tick, loop: get().loop });
  live.transport.tick += tick - nowTick();
}

describe('finding devices', () => {
  test('a browser without Web MIDI says so', async () => {
    define(navigator, 'requestMIDIAccess', undefined);
    await initMidi();
    expect(get().midiStatus).toBe('unsupported');
    await renderUI(<MidiPanel />);
    expect(document.body.textContent).toContain('This browser has no Web MIDI');
  });

  test('the first time, a click connects; the keyboard is listed with its maker', async () => {
    await initMidi();
    expect(asked).toBe(0); // not allowed yet: nothing is asked without a click
    await renderUI(<MidiPanel />);
    (await btn('Connect MIDI devices')).click();
    await until(() => get().midiStatus === 'on');
    await until(() => document.body.textContent?.includes('MPK mini 3'));
    expect(document.body.textContent).toContain('AKAI');
  });

  test('once allowed, it connects on its own at start', async () => {
    permission = 'granted';
    await initMidi();
    expect(get().midiStatus).toBe('on');
    expect(get().midiDevices).toEqual([{ id: 'mpk', name: 'MPK mini 3', manufacturer: 'AKAI', connected: true }]);
  });

  test('refused access is explained', async () => {
    permission = 'denied';
    await renderUI(<MidiPanel />);
    (await btn('Connect MIDI devices')).click();
    await until(() => get().midiStatus === 'denied');
    await until(() => toasts().some((t) => t.includes('MIDI access was refused')));
    expect(document.body.textContent).toContain('Allow it in the site settings');
  });

  test('plugging and unplugging are noticed', async () => {
    permission = 'granted'; await initMidi();
    await renderUI(<MidiPanel />);
    const pads = new FakeInput('pads', 'LPD8', 'AKAI');
    access.plug(pads);
    await until(() => toasts().some((t) => t.includes('LPD8 is connected')));
    expect(get().midiDevices.map((d) => d.name)).toEqual(['MPK mini 3', 'LPD8']);
    mpk.send(0x90, 60, 100); // a note held when it goes away is released
    set({ sel: { track: 'bass', clip: null } });
    mpk.send(0x90, 62, 100);
    access.unplug(mpk);
    await until(() => toasts().some((t) => t.includes('MPK mini 3 was unplugged')));
    expect(notes().at(-1)).toMatchObject({ pitch: 62, on: false });
    await until(() => [...document.querySelectorAll('.midi-dev')].map((d) => d.textContent).join() === 'LPD8AKAI');
  });
});

describe('playing', () => {
  beforeEach(async () => { permission = 'granted'; await initMidi(); set({ sel: { track: 'bass', clip: null } }); await renderUI(<div />); });

  test('keys play the selected instrument track; a release goes where its key went', async () => {
    mpk.send(0x90, 60, 100);
    expect(notes().at(-1)).toEqual({ type: 'note', track: 'bass', pitch: 60, velocity: 100, on: true });
    set({ sel: { track: 'keys', clip: null } });
    mpk.send(0x80, 60, 0);
    expect(notes().at(-1)).toEqual({ type: 'note', track: 'bass', pitch: 60, velocity: 0, on: false });
    // a note-on with velocity 0 is a release; pads on channel 10 play too
    mpk.send(0x99, 36, 90); mpk.send(0x99, 36, 0);
    expect(notes().slice(-2).map((n) => [n.track, n.pitch, n.on])).toEqual([['keys', 36, true], ['keys', 36, false]]);
    expect(get().midiSeen.mpk).toBeGreaterThan(0); // its light
  });

  test('notes are played by the engine here at once; the server only relays them to other listeners', async () => {
    await audioOn();
    mpk.send(0x90, 67, 110); mpk.send(0x80, 67, 0);
    expect(toEngine('note').map((n) => [n.track, n.pitch, n.on])).toEqual([['bass', 67, true], ['bass', 67, false]]);
    expect(notes().slice(-2).map((n) => [n.pitch, n.on])).toEqual([[67, true], [67, false]]);
  });

  test('the sustain pedal holds releases until it comes up', async () => {
    mpk.send(0xb0, 64, 127);
    mpk.send(0x90, 60, 100); mpk.send(0x80, 60, 0); mpk.send(0x90, 64, 100); mpk.send(0x80, 64, 0);
    expect(notes().filter((n) => !n.on)).toHaveLength(0);
    mpk.send(0xb0, 64, 0);
    expect(notes().filter((n) => !n.on).map((n) => n.pitch).sort()).toEqual([60, 64]);
    // "all notes off" releases everything
    mpk.send(0x90, 67, 100); mpk.send(0xb0, 123, 0);
    expect(notes().at(-1)).toMatchObject({ pitch: 67, on: false });
  });

  test('a device switched off is ignored, and an audio track is not played', async () => {
    await renderUI(<MidiPanel />);
    const sw = await until(() => document.querySelector<HTMLInputElement>('input[aria-label="Use MPK mini 3"]'));
    sw.click(); await settle();
    expect(get().midiOff).toEqual(['mpk']);
    mpk.send(0x90, 60, 100);
    expect(notes()).toHaveLength(0);
    sw.click(); await settle();
    set({ sel: { track: 'vox', clip: null } });
    mpk.send(0x90, 60, 100);
    expect(notes()).toHaveLength(0);
    await until(() => toasts().some((t) => t.includes('Select an instrument track')));
  });
});

describe('recording', () => {
  beforeEach(async () => { permission = 'granted'; await initMidi(); set({ sel: { track: 'bass', clip: null } }); await renderUI(<div />); freezeClock(); });

  test('a loop is recorded pass after pass: each pass is saved as it wraps, on top of the last', async () => {
    set({ loop: [0, 3840] });
    await toggleRecord();
    expect(get().recording).toBe(true);
    expect(server.songCalls('/transport').map((c) => c.body.action)).toEqual(['seek', 'play']);
    // pass 1
    playhead(480); mpk.send(0x90, 60, 100);
    playhead(960); mpk.send(0x80, 60, 0);
    playhead(1920); mpk.send(0x90, 64, 80);
    playhead(2400); mpk.send(0x80, 64, 0);
    playhead(3700); runFrame(performance.now());
    playhead(100); runFrame(performance.now()); // the wrap
    await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'add_clip', track: 'bass', start: 0, length: 4, name: 'take', notes: [
      { pitch: 60, start: 0.5, length: 0.5, velocity: 100 }, { pitch: 64, start: 2, length: 0.5, velocity: 80 }] });
    // pass 2 overdubs into the same clip; a key held over the wrap ends with the pass
    playhead(2880); mpk.send(0x90, 67, 110);
    playhead(3800); runFrame(performance.now());
    playhead(50); runFrame(performance.now());
    await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'add_notes', clip: 'bass/new', notes: [{ pitch: 67, start: 3, length: 1, velocity: 110 }] });
    mpk.send(0x80, 67, 0);
    await toggleRecord(); await settle();
    expect(get().recording).toBe(false);
    expect(server.songCalls('/transport').at(-1)!.body.action).toBe('stop');
    expect(get().sel.clip).toBe('bass/new');
    await until(() => toasts().some((t) => t.includes('Recorded 3 notes over 2 passes')));
  });

  test('notes snap to the chosen grid', async () => {
    setQuantize('1/16');
    expect(localStorage.getItem('daw-midi-quantize')).toBe('1/16');
    set({ loop: [3840, 7680] });
    await toggleRecord();
    playhead(3840 + 250); mpk.send(0x90, 60, 100);
    playhead(3840 + 700); mpk.send(0x80, 60, 0);
    playhead(7600); runFrame(performance.now());
    playhead(3900); runFrame(performance.now());
    await settle();
    const c = server.lastCommand();
    expect(c).toMatchObject({ cmd: 'add_clip', start: 4, length: 4, notes: [{ pitch: 60, start: 0.25 }] }); // 250 ticks in: on the 1/16 at 240
    expect(c.notes[0].length).toBeCloseTo(450 / 960, 3); // lengths are kept as played
  });

  test('without a loop the take runs until stop, over whole bars', async () => {
    playhead(3840 * 2 + 100);
    server.emit({ type: 'transport', playing: false, tick: 3840 * 2 + 100, loop: null });
    await toggleRecord();
    playhead(3840 * 2 + 960); mpk.send(0x90, 48, 100);
    playhead(3840 * 3 + 960); // still held at stop: it ends there
    await toggleRecord(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'add_clip', track: 'bass', start: 8, length: 8, name: 'take', notes: [{ pitch: 48, start: 1, length: 4, velocity: 100 }] });
  });

  test('stopping the transport ends the take; nothing played records nothing', async () => {
    set({ loop: [0, 3840] });
    await toggleRecord();
    const n = server.commands.length;
    playhead(1000);
    server.emit({ type: 'transport', playing: false, tick: 1000, loop: [0, 3840] });
    await until(() => !get().recording);
    await until(() => toasts().some((t) => t.includes('Nothing was played')));
    expect(server.commands.length).toBe(n);
  });

  test('it needs an instrument track and a connected keyboard', async () => {
    set({ sel: { track: 'vox', clip: null } }); // an audio track records the microphone instead
    set({ sel: { track: null, clip: null } });
    await toggleRecord();
    await until(() => toasts().some((t) => t.includes('Select a track to record onto')));
    set({ sel: { track: 'bass', clip: null } });
    access.unplug(mpk);
    await toggleRecord();
    await until(() => toasts().some((t) => t.includes('Plug in a MIDI keyboard first')));
    expect(get().recording).toBe(false);
  });
});

describe('the header button and panel', () => {
  test('the button shows a connected device and lights while it plays; the panel says what it plays', async () => {
    await renderUI(<MidiButton />);
    const b = await until(() => document.querySelector<HTMLElement>('[aria-label="MIDI"]'));
    expect(b.classList.contains('on')).toBe(false);
    permission = 'granted'; await initMidi(); await settle();
    expect(b.classList.contains('on')).toBe(true);
    const light = await until(() => b.querySelector('.midi-light'));
    set({ sel: { track: 'bass', clip: null } });
    mpk.send(0x90, 60, 100);
    runFrame(performance.now());
    expect(light.classList.contains('lit')).toBe(true);
    runFrame(performance.now() + 1000);
    expect(light.classList.contains('lit')).toBe(false);
    mpk.send(0x80, 60, 0);
    b.click();
    await until(() => document.body.textContent?.includes('Plays Bass, the selected track.'));
    expect(document.body.textContent).toContain('Set a loop, then press ●');
    set({ loop: [0, 3840] });
    await until(() => document.body.textContent?.includes('every pass of the loop is added on top'));
    set({ sel: { track: 'vox', clip: null } });
    await until(() => document.body.textContent?.includes('Select an instrument track to play it.'));
    // the grid choice
    (await until(() => [...document.querySelectorAll<HTMLElement>('label')].find((l) => l.textContent === '1/8'))).click();
    await until(() => get().midiQuantize === '1/8');
    // nothing connected
    access.unplug(mpk); await settle();
    await until(() => document.body.textContent?.includes('No MIDI device is connected'));
    expect(b.classList.contains('on')).toBe(false);
  });
});
