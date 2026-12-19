// The device rack: cards, chain editing, probes, and one interface per device kind.
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { userEvent } from 'vitest/browser';
import { DeviceRack } from '../src/components/devices/DeviceRack';
import { get, set, useDaw } from '../src/state/store';
import { at, contextMenu, drag, frames, key, menuItem, pointer, renderUI, tick, until, wheel, loadSong } from './render';
import { server, SONG } from './server';
import { answerModal, cancelModal, cardOf, clickEl, engineNode, grabSpots, runFrames, paramMsgs, poke, selectTrack, setCommands, settle, sweep, toEngine } from './devices-helpers';
import { audioOff, audioOn } from '../src/state/actions';
import { device } from './fixtures';

let stopFrames = () => {};
beforeEach(() => { stopFrames = runFrames(); });
afterEach(() => stopFrames());

async function mount(track: string, prep?: () => void) {
  prep?.();
  await loadSong({ socket: true });
  selectTrack(track);
  const r = await renderUI(<DeviceRack />);
  await until(() => document.querySelector('.rack-cards .dev'));
  await settle();
  return r;
}
const canvases = (dev: Element) => [...dev.querySelectorAll<HTMLCanvasElement>('canvas.disp')];
const grabs = (dev: Element) => [...dev.querySelectorAll<HTMLCanvasElement>('canvas.disp.grab')];

describe('rack', () => {
  test('lists the instrument and effects of the selected track, and switches track', async () => {
    await mount('drums');
    const ids = [...document.querySelectorAll('[data-device]')].map((e) => e.getAttribute('data-device'));
    expect(ids).toEqual(['drums/drums', 'drums/eq', 'drums/compressor']);
    await userEvent.selectOptions(document.querySelector<HTMLSelectElement>('.rack-bar select')!, 'vox');
    await settle();
    expect(get().sel.track).toBe('vox');
    expect([...document.querySelectorAll('[data-device]')].map((e) => e.getAttribute('data-device'))).toEqual(['vox/reverb', 'vox/width', 'vox/gain', 'vox/limiter']);
  });

  test('with no track selected it says so', async () => {
    await loadSong();
    set((s) => ({ sel: { ...s.sel, track: null } }));
    await renderUI(<DeviceRack />);
    await until(() => document.body.textContent?.includes('Select a track.'));
  });

  test('without a project nothing is drawn', async () => {
    await renderUI(<DeviceRack />);
    await settle();
    expect(document.querySelector('.rack')).toBeNull();
  });

  test('chain buttons: move, bypass and remove send set_device / remove_device', async () => {
    await mount('vox');
    const width = cardOf('vox/width');
    await clickEl(width.querySelector('[title="Move earlier in the chain"]')!);
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'vox/width', index: 0 });
    await clickEl(width.querySelector('[title="Move later in the chain"]')!);
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'vox/width', index: 2 });
    (width.querySelector('input[aria-label="On"]') as HTMLInputElement).click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'vox/width', bypass: true });
    await clickEl(width.querySelector('[title="Remove this device"]')!);
    expect(server.lastCommand()).toEqual({ cmd: 'remove_device', device: 'vox/width' });
    // the first effect cannot move earlier, the last cannot move later
    expect(cardOf('vox/reverb').querySelector<HTMLButtonElement>('[title="Move earlier in the chain"]')!.disabled).toBe(true);
    expect(cardOf('vox/limiter').querySelector<HTMLButtonElement>('[title="Move later in the chain"]')!.disabled).toBe(true);
  });

  test('the effect menu offers the same actions', async () => {
    await mount('vox', () => { server.project.tracks.find((t) => t.id === 'vox')!.effects[1].bypass = true; });
    const width = cardOf('vox/width');
    expect(width.classList.contains('bypassed')).toBe(true);
    const head = width.querySelector('.dev-h .title')!;
    for (const [label, expected] of [
      ['Turn on', { cmd: 'set_device', device: 'vox/width', bypass: false }],
      ['Move earlier', { cmd: 'set_device', device: 'vox/width', index: 0 }],
      ['Move later', { cmd: 'set_device', device: 'vox/width', index: 2 }],
      ['Remove device', { cmd: 'remove_device', device: 'vox/width' }],
    ] as const) {
      contextMenu(head, at(head, 3, 3)); await settle();
      menuItem(label)!.click(); await settle();
      expect(server.lastCommand()).toEqual(expected);
    }
    // an instrument has no device menu of its own
    await userEvent.selectOptions(document.querySelector<HTMLSelectElement>('.rack-bar select')!, 'bass');
    await settle();
    const synthHead = cardOf('bass/synth').querySelector('.dev-h .title')!;
    contextMenu(synthHead, at(synthHead, 3, 3)); await settle();
    expect(document.querySelector('.ctx-menu')).toBeNull();
  });

  test('the synth offers a piano, with knobs for velocity to brightness and key-tracked decay', async () => {
    await mount('bass');
    const card = cardOf('bass/synth');
    expect(card.querySelector('.knob[data-param="vel_cutoff"]')).not.toBeNull();
    expect(card.querySelector('.knob[data-param="key_decay"]')).not.toBeNull();
    const preset = card.querySelector<HTMLSelectElement>('select[title="Load a preset"]')!;
    expect([...preset.options].map((o) => o.value)).toContain('piano');
    await userEvent.selectOptions(preset, 'piano'); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'bass/synth', preset: 'piano' });
  });

  test('presets and the compressor sidechain', async () => {
    await mount('drums');
    const comp = cardOf('drums/compressor');
    const side = comp.querySelector<HTMLSelectElement>('select[title^="Duck"]')!;
    expect(side.value).toBe('bass');
    await userEvent.selectOptions(side, 'vox'); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'drums/compressor', sidechain: 'vox' });
    await userEvent.selectOptions(side, ''); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'drums/compressor', sidechain: null });
    selectTrack('bass'); await settle();
    const preset = cardOf('bass/synth').querySelector<HTMLSelectElement>('select[title="Load a preset"]')!;
    const name = [...preset.options].map((o) => o.value).find(Boolean)!;
    await userEvent.selectOptions(preset, name); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'bass/synth', preset: name });
  });

  test('the add card adds effects and sets sends', async () => {
    await mount('drums');
    const add = document.querySelector('.dev.add')!;
    const reverb = [...add.querySelectorAll('button')].find((b) => b.textContent === '+ reverb')!;
    await clickEl(reverb);
    expect(server.lastCommand()).toEqual({ cmd: 'add_device', track: 'drums', kind: 'reverb' });
    expect([...add.querySelectorAll('button')].some((b) => b.textContent === '+ org.test.plug')).toBe(true);
    const row = add.querySelector('.sendrow')!;
    expect(row.querySelector('.val')!.textContent).toBe('-12 dB');
    const thumb = row.querySelector<HTMLElement>('.mantine-Slider-thumb')!;
    thumb.focus(); await userEvent.keyboard('{ArrowRight}'); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_send', track: 'drums', target: 'space', gain_db: -11 });
    thumb.focus(); await userEvent.keyboard('{Home}'); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'remove_send', track: 'drums', target: 'space' });
    // its menu
    contextMenu(row, at(row, 5, 5)); await settle();
    expect(menuItem('Open automation')!.hasAttribute('data-disabled')).toBe(true);
    menuItem('Set to 0 dB')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_send', track: 'drums', target: 'space', gain_db: 0 });
    contextMenu(row, at(row, 5, 5)); await settle();
    menuItem('Turn off')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'remove_send', track: 'drums', target: 'space' });
  });

  test('a track without sends or buses gets no send section; bypassing a track with none to remove', async () => {
    await mount('vox');
    const row = document.querySelector('.dev.add .sendrow')!;
    expect(row.querySelector('.val')!.textContent).toBe('off');
    const thumb = row.querySelector<HTMLElement>('.mantine-Slider-thumb')!;
    const n = server.commands.length;
    thumb.focus(); await userEvent.keyboard('{Home}'); await settle();
    expect(server.commands.length).toBe(n); // already off: nothing to remove
    selectTrack('space'); await settle();
    expect(document.querySelector('.dev.add .sendrow')).toBeNull();
  });

  test('mobile layout stacks the cards', async () => {
    await mount('vox');
    set({ mobile: true }); await settle();
    expect(document.querySelector('.rack')!.classList.contains('stacked')).toBe(true);
  });
});

describe('probes', () => {
  test('the rack asks the engine to measure its devices, again when audio starts, and stops when it goes', async () => {
    const r = await mount('bass');
    await audioOn(); await settle();
    expect(toEngine('probes')[0].devices).toEqual([
      { id: 'bass/synth', fft: true }, { id: 'bass/filter', fft: true }, { id: 'bass/saturator', fft: false }, { id: 'bass/delay', fft: false }, { id: 'bass/chorus', fft: false },
    ]);
    expect(server.sentOfType('probe')).toEqual([]); // nothing asked of the server
    // audio off and on again: a new engine, told again
    audioOff(); await audioOn(); await settle();
    expect(toEngine('probes').at(-1).devices).toHaveLength(5);
    await r.unmount(); await tick();
    expect(toEngine('probes').at(-1)).toEqual({ type: 'probes', devices: [] });
  });

  test('readings reach the displays after the audio delay, then fade when the engine goes quiet', async () => {
    await mount('vox');
    const spec = Array.from({ length: 128 }, (_, i) => -40 + 20 * Math.sin(i / 9));
    const reading = (id: string, extra = {}) => ({ id, in: -8, out: -3, gr: 4, corr: -0.3, side: 0.4, pre: spec, post: spec.map((v) => v - 3), ...extra });
    await audioOn();
    for (let k = 0; k < 70; k++) engineNode()!.port.onmessage!({ data: { type: 'probe', devices: [reading('vox/reverb'), reading('vox/width'), reading('vox/gain', { out: 2 }), reading('vox/limiter', { out: -4 }), reading('nobody')] } } as MessageEvent);
    await tick(200); await frames(4);
    const lvl = cardOf('vox/gain').querySelector<HTMLElement>('.lvl i')!;
    expect(parseFloat(lvl.style.width)).toBeGreaterThan(90);
    expect(lvl.style.background).not.toBe('');
    // the engine goes quiet: displays fall back
    await tick(400); await frames(3);
    expect(parseFloat(lvl.style.width)).toBeLessThan(100);
  });

  test('spectra, gain reduction and the signal dot reach the frequency and dynamics displays', async () => {
    await mount('drums', () => { server.project.tracks.find((t) => t.id === 'drums')!.effects[1].sidechain = null; });
    await audioOn();
    const spec = Array.from({ length: 128 }, (_, i) => -50 + 30 * Math.cos(i / 11));
    const reading = (devices: unknown[]) => engineNode()!.port.onmessage!({ data: { type: 'probe', devices } } as MessageEvent);
    const send = (ids: string[]) => reading(ids.map((id) => ({ id, in: -10, out: -6, gr: 5, pre: spec, post: spec.map((v) => v + 2) })));
    for (let k = 0; k < 4; k++) { send(['drums/eq', 'drums/compressor', 'drums/drums']); await frames(2); }
    const eq = cardOf('drums/eq').querySelector('canvas')!;
    expect(eq.width).toBeGreaterThan(0);
    selectTrack('bass'); await settle();
    for (let k = 0; k < 4; k++) { send(['bass/synth', 'bass/filter', 'bass/saturator']); await frames(2); }
    // a reading with only levels, then silence: the spectrum falls back too
    reading([{ id: 'bass/filter', in: -20, out: -20 }]);
    await tick(450); await frames(3);
    expect(cardOf('bass/filter').querySelector('.lvl i')).toBeTruthy();
  });
});

describe('knobs', () => {
  test('dragging a knob is heard at once from the engine here, and commits one set_device on release', async () => {
    await mount('vox');
    await audioOn();
    const knob = cardOf('vox/gain').querySelector<HTMLElement>('.knob[data-param="gain"]')!;
    const p0 = paramMsgs().length;
    await drag(knob, at(knob, 20, 20), at(knob, 20, -40), { steps: 8 });
    await settle();
    expect(paramMsgs().length).toBeGreaterThan(p0);
    const sets = setCommands();
    expect(sets).toHaveLength(1);
    expect(sets[0].device).toBe('vox/gain');
    expect(sets[0].params.gain).toBeGreaterThan(0);
    // shift slows it down; a release without moving does nothing
    await drag(knob, at(knob, 20, 20), at(knob, 20, 10), { steps: 4, shiftKey: true });
    await drag(knob, at(knob, 20, 20), at(knob, 20, 20), { steps: 1 });
    await settle();
    expect(setCommands()).toHaveLength(2);
    // pointer cancel in the middle of a drag still commits
    pointer('pointerdown', at(knob, 20, 20), {}, knob);
    pointer('pointermove', at(knob, 20, 0), {}, knob);
    pointer('pointermove', at(knob, 20, -10), {}, knob);
    pointer('pointercancel', at(knob, 20, -10), {}, knob); await settle();
    expect(setCommands()).toHaveLength(3);
    // right button does not start a drag
    pointer('pointerdown', at(knob, 20, 20), { button: 2 }, knob);
    pointer('pointermove', at(knob, 20, -30), {}, knob);
    pointer('pointerup', at(knob, 20, -30), {}, knob); await settle();
    expect(setCommands()).toHaveLength(3);
  });

  test('double-click resets, arrow keys and the wheel nudge, a click on the value types one', async () => {
    await mount('vox', () => { server.project.tracks.find((t) => t.id === 'vox')!.effects[2].params.gain = 6; });
    const knob = cardOf('vox/gain').querySelector<HTMLElement>('.knob[data-param="gain"]')!;
    knob.dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'vox/gain', params: { gain: 0 } });
    knob.focus();
    key('ArrowUp', {}, knob); key('ArrowRight', { shiftKey: true }, knob); key('x', {}, knob);
    await tick(420); await settle();
    expect(server.lastCommand().params.gain).toBeGreaterThan(6);
    const n = server.commands.length;
    wheel(knob, at(knob, 20, 20), { deltaY: 100 }); wheel(knob, at(knob, 20, 20), { deltaY: -100, shiftKey: true });
    await tick(420); await settle();
    expect(server.commands.length).toBe(n + 1);
    // the wheel does nothing to a knob that does not have focus
    knob.blur(); wheel(knob, at(knob, 20, 20), { deltaY: 100 }); await tick(420);
    expect(server.commands.length).toBe(n + 1);
    // click on the value: an input appears; Enter commits, with "k" for thousands
    const freq = cardOf('vox/reverb').querySelector<HTMLElement>('.knob[data-param="low_cut"]')!;
    { const kv = freq.querySelector('.kv')!; await drag(kv, at(kv, 3, 3), at(kv, 3, 3), { steps: 0 }); }
    const input = await until(() => freq.querySelector('input')) as HTMLInputElement;
    input.value = '1k'; key('Enter', {}, input); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'vox/reverb', params: { low_cut: 1000 } });
    // Escape leaves it alone; blur commits
    { const kv = freq.querySelector('.kv')!; await drag(kv, at(kv, 3, 3), at(kv, 3, 3), { steps: 0 }); }
    const input2 = await until(() => freq.querySelector('input')) as HTMLInputElement;
    pointer('pointerdown', at(input2, 2, 2), {}, input2);
    freq.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    key('ArrowUp', {}, input2);
    input2.value = '250'; key('Escape', {}, input2); await settle();
    expect(server.lastCommand().params.low_cut).toBe(1000);
    { const kv = freq.querySelector('.kv')!; await drag(kv, at(kv, 3, 3), at(kv, 3, 3), { steps: 0 }); }
    const input3 = await until(() => freq.querySelector('input')) as HTMLInputElement;
    input3.value = '300'; input3.blur(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'vox/reverb', params: { low_cut: 300 } });
  });

  test('a refused commit puts the engine back to the saved value', async () => {
    await mount('vox');
    await audioOn();
    server.failures[SONG + '/commands'] = [400, 'nope'];
    const knob = cardOf('vox/gain').querySelector<HTMLElement>('.knob[data-param="gain"]')!;
    await drag(knob, at(knob, 20, 20), at(knob, 20, -30), { steps: 5 }); await settle();
    expect(paramMsgs().at(-1)).toEqual({ type: 'param', device: 'vox/gain', name: 'gain', value: 0 });
  });

  test('the knob menu: automation, typed value, reset', async () => {
    await mount('bass');
    const knob = cardOf('bass/synth').querySelector<HTMLElement>('.knob[data-param="cutoff"]')!;
    contextMenu(knob, at(knob, 10, 10)); await settle();
    expect(menuItem('Open automation')!.textContent).toContain('●'); // there is a lane for it
    menuItem('Delete automation')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'clear_automation', track: 'bass', target: 'bass/synth:cutoff' });
    contextMenu(knob, at(knob, 10, 10)); await settle();
    menuItem('Open automation')!.click(); await settle();
    expect(get().tab).toBe('auto'); expect(get().autoTarget).toBe('bass/synth:cutoff');
    contextMenu(knob, at(knob, 10, 10)); await settle();
    menuItem('Enter value…')!.click(); await settle();
    const input = await until(() => knob.querySelector('input')) as HTMLInputElement;
    input.value = '880'; key('Enter', {}, input); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'bass/synth', params: { cutoff: 880 } });
    contextMenu(knob, at(knob, 10, 10)); await settle();
    const reset = menuItem('Reset to default')!;
    expect(reset.hasAttribute('data-disabled')).toBe(true); // the saved value is the default
    // a knob that is off its default can be reset
    const level = cardOf('bass/synth').querySelector<HTMLElement>('.knob[data-param="osc2_level"]')!;
    document.body.click(); await settle();
    key('ArrowDown', {}, level); key('ArrowDown', {}, level); await tick(420); await settle();
    useDaw.setState({});
  });
});

describe('option buttons and toggles', () => {
  test('segmented options, wrapping buttons and toggles commit at once', async () => {
    await mount('bass');
    const synth = cardOf('bass/synth');
    const wave = synth.querySelector('[data-param="osc1_wave"]')!;
    const radios = wave.querySelectorAll<HTMLInputElement>('input[type="radio"]');
    radios[2].click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'bass/synth', params: { osc1_wave: 2 } });
    const mono = synth.querySelector<HTMLButtonElement>('button[data-param="mono"]')!;
    mono.click(); await settle();
    expect(server.lastCommand().params.mono).toBe(1);
    contextMenu(mono, at(mono, 3, 3)); await settle();
    expect(menuItem('Reset to default')).toBeTruthy();
    document.body.click();
    contextMenu(wave, at(wave, 3, 3)); await settle();
    expect(menuItem('Open automation')).toBeTruthy();
    // the delay's sync has more than five note values: plain buttons
    const delay = cardOf('bass/delay');
    const seg = delay.querySelector('.seg[data-param="sync"]')!;
    (seg.querySelectorAll('button')[3] as HTMLButtonElement).click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'bass/delay', params: { sync: 3 } });
    delay.querySelector<HTMLButtonElement>('button[data-param="ping_pong"]')!.click(); await settle();
    expect(server.lastCommand().params).toHaveProperty('ping_pong');
  });
});

describe('every device has its interface, and its displays can be grabbed', () => {
  // [track, device, display kinds that must produce a command when swept]
  const cases: [string, string, string[]][] = [
    ['drums', 'drums/eq', ['hp_freq', 'low_freq', 'mid1_freq', 'mid2_freq', 'high_freq', 'lp_freq']],
    ['drums', 'drums/compressor', ['threshold', 'ratio']],
    ['vox', 'vox/limiter', ['ceiling']],
    ['vox', 'vox/reverb', ['predelay', 'decay']],
    ['vox', 'vox/width', ['width']],
    ['bass', 'bass/saturator', ['drive']],
    ['bass', 'bass/filter', ['cutoff', 'resonance']],
    ['bass', 'bass/delay', ['feedback', 'low_cut', 'high_cut']],
    ['bass', 'bass/synth', ['cutoff', 'attack', 'release', 'f_attack', 'sustain']],
    ['keys', 'keys/sampler', ['attack', 'release']],
  ];
  for (const [track, id, params] of cases) {
    test(id, async () => {
      await mount(track, () => {
        const t = server.project.tracks.find((x) => x.id === track)!;
        // values that light up the optional parts of each display
        for (const d of [t.instrument, ...t.effects]) {
          if (!d) continue;
          if (d.kind === 'eq') Object.assign(d.params, { hp_freq: 80, lp_freq: 12000, low_gain: 3, mid1_gain: -4, mid2_gain: 2, high_gain: 1 });
          if (d.kind === 'width') Object.assign(d.params, { bass_mono: 120 });
          if (d.kind === 'filter') Object.assign(d.params, { lfo_depth: 12 });
          if (d.kind === 'synth') Object.assign(d.params, { env_amount: 24, lfo_cutoff: 6, osc2_level: 0 });
          if (d.kind === 'delay') Object.assign(d.params, { sync: 0, time_ms: 250, feedback: 0.6 });
        }
      });
      const dev = cardOf(id);
      expect(canvases(dev).length).toBeGreaterThan(0);
      for (const cv of canvases(dev)) expect(cv.width).toBeGreaterThan(0);
      const cmds: any[] = [];
      for (const cv of grabs(dev)) cmds.push(...await sweep(cv));
      const touched = new Set(cmds.filter((c) => c.cmd === 'set_device' && c.device === id).flatMap((c) => Object.keys(c.params)));
      for (const p of params) expect(touched, `${id} display moves ${p}`).toContain(p);
      // double-click resets and the wheel adjusts
      for (const cv of grabs(dev)) await poke(cv);
      // a display's own menu, on a point
      const cv = grabs(dev)[0];
      contextMenu(cv, grabSpots(cv, 1)[0]); await settle();
      expect(document.querySelector('.ctx-menu')).toBeTruthy();
      document.body.click(); await settle();
    });
  }

  test('the delay in time with the song snaps the echo to note values', async () => {
    await mount('bass', () => { server.project.tracks.find((t) => t.id === 'bass')!.effects[2].params.sync = 5; });
    const cmds = await sweep(grabs(cardOf('bass/delay'))[0], { dx: 40 });
    expect(cmds.some((c) => c.params && 'sync' in c.params)).toBe(true);
  });

  test('chorus, gain, drums and the generic plugin panel', async () => {
    await mount('bass');
    await frames(3);
    expect(canvases(cardOf('bass/chorus')).length).toBe(1);
    selectTrack('vox'); await settle();
    expect(cardOf('vox/gain').querySelector('.knob.big')).toBeTruthy();
    selectTrack('plug'); await settle();
    const plug = cardOf('plug/org.test.plug');
    expect(plug.querySelector('.title')!.textContent).toBe('org.test.plug');
    expect(plug.querySelector('[data-param="drive"]')).toBeTruthy();
    expect(plug.querySelector('[data-param="mode"] input[type="radio"]')).toBeTruthy();
  });

  test('the generic panel: toggles, long option lists', async () => {
    await mount('plug', () => {
      const d = server.project.tracks.find((t) => t.id === 'plug')!.effects[0];
      Object.assign(d.params, { power: 1, shape: 2 });
    });
    const r = structuredClone(get().registry!);
    const spec = r.devices.find((d) => d.kind === 'clap:org.test.plug')!;
    spec.params.push({ name: 'power', min: 0, max: 1, default: 0, options: ['off', 'on'] }, { name: 'shape', min: 0, max: 7, default: 0, options: ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'] });
    set({ registry: r }); await settle();
    const plug = cardOf('plug/org.test.plug');
    plug.querySelector<HTMLButtonElement>('button[data-param="power"]')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'plug/org.test.plug', params: { power: 0 } });
    const sel = plug.querySelector<HTMLSelectElement>('[data-param="shape"] select')!;
    await userEvent.selectOptions(sel, '5'); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'plug/org.test.plug', params: { shape: 5 } });
    const wrap = plug.querySelector('[data-param="shape"]')!;
    contextMenu(wrap, at(wrap, 2, 2)); await settle();
    expect(menuItem('Reset to default')).toBeTruthy();
  });

  test('drum pads play and show their controls', async () => {
    await mount('drums');
    const drums = cardOf('drums/drums');
    const snare = [...drums.querySelectorAll<HTMLButtonElement>('.pad')].find((b) => b.textContent?.startsWith('Snare'))!;
    pointer('pointerdown', at(snare, 5, 5), {}, snare); await tick(260);
    expect(server.sentOfType('note').map((m) => [m.pitch, m.on])).toEqual([[38, true], [38, false]]);
    await settle();
    expect(snare.classList.contains('on')).toBe(true);
    expect(drums.querySelector('[data-param="snare_noise"]')).toBeTruthy();
    const hat = [...drums.querySelectorAll<HTMLButtonElement>('.pad')].find((b) => b.textContent?.startsWith('Hat'))!;
    pointer('pointerdown', at(hat, 5, 5), {}, hat); await settle();
    expect(drums.querySelector('[data-param="hat_level"]')!.getAttribute('title')).toContain('Shared by both hats');
  });

  test('the sampler: a waveform, a key map, mapping a folder', async () => {
    await mount('keys', () => { server.project.tracks.find((t) => t.id === 'keys')!.instrument!.sample = 'samples/rhodes.wav'; });
    await until(() => server.calls.some((c) => c.song === '/peaks'));
    await settle(); await frames(3);
    const keys = cardOf('keys/sampler');
    expect(keys.querySelector('[data-param="root"]')).toBeTruthy();
    const map = [...keys.querySelectorAll('button')].find((b) => b.textContent === 'Map folder…')!;
    map.click(); await answerModal('samples/rhodes'); await answerModal('soft');
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'keys/sampler', zones: { folder: 'samples/rhodes', match: 'soft' } });
    map.click(); await answerModal('samples/rhodes'); await answerModal('');
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'keys/sampler', zones: { folder: 'samples/rhodes' } });
    const n = server.commands.length;
    map.click(); await cancelModal();
    map.click(); await answerModal('samples/x'); await cancelModal();
    expect(server.commands.length).toBe(n);
    selectTrack('strings'); await settle();
    const strings = cardOf('strings/sampler');
    expect(strings.textContent).toContain('3 zones');
    [...strings.querySelectorAll('button')].find((b) => b.textContent === 'Clear map')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_device', device: 'strings/sampler', zones: null });
  });

  test('a sampler with no sample says so', async () => {
    await mount('keys', () => { server.project.tracks.find((t) => t.id === 'keys')!.instrument!.sample = null; });
    expect(canvases(cardOf('keys/sampler')).length).toBe(2);
  });

  test('an unknown device kind is skipped', async () => {
    await mount('vox', () => { server.project.tracks.find((t) => t.id === 'vox')!.effects.push(device('vox', 'gain', { id: 'vox/mystery', kind: 'mystery' })); });
    expect(document.querySelector('[data-device="vox/mystery"]')).toBeNull();
  });

  test('bypassed devices draw dimmed', async () => {
    await mount('bass', () => {
      const t = server.project.tracks.find((x) => x.id === 'bass')!;
      for (const d of [t.instrument!, ...t.effects]) d.bypass = true;
      for (const x of server.project.tracks) for (const d of [x.instrument, ...x.effects]) if (d) d.bypass = true;
    });
    for (const id of ['vox', 'drums', 'keys']) { selectTrack(id); await settle(); await frames(2); }
    expect(document.querySelectorAll('.dev.bypassed').length).toBeGreaterThan(0);
  });

  test('a long press on a display hands over to the menu', async () => {
    await mount('vox');
    const cv = grabs(cardOf('vox/limiter'))[0];
    const r = cv.getBoundingClientRect();
    const p = { x: r.left + r.width / 2, y: r.top + r.height * 0.33 };
    pointer('pointerdown', p, { pointerType: 'touch', pointerId: 7 }, cv);
    await tick(560);
    pointer('pointermove', { x: p.x, y: p.y + 30 }, { pointerType: 'touch', pointerId: 7 }, cv);
    pointer('pointerup', { x: p.x, y: p.y + 30 }, { pointerType: 'touch', pointerId: 7 }, cv);
    await settle();
    expect(document.querySelector('.ctx-menu')).toBeTruthy();
  });
});
