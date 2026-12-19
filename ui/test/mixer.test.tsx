// The mixer: one strip per track with sends, output, pan, fader and meter.
import { pushMeters, stepMeters } from '../src/lib/meters';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { userEvent } from 'vitest/browser';
import { Mixer } from '../src/components/mixer/Mixer';
import { Automation } from '../src/components/auto/Automation';
import { Meter } from '../src/components/Meter';
import { get, live, runFrame, set } from '../src/state/store';
import { isLog } from '../src/lib/params';
import { at, contextMenu, drag, frames, key, loadSong, menuItem, pointer, renderUI, tick, until } from './render';
import { server } from './server';
import { answerModal, runFrames, settle, toEngine } from './devices-helpers';
import { audioOn } from '../src/state/actions';
import type { Track } from '../src/lib/types';

let stopFrames = () => {};
beforeEach(() => { stopFrames = runFrames(); });
afterEach(() => stopFrames());

const bus = (id: string, name: string, extra: Partial<Track> = {}): Track => ({
  id, name, kind: 'bus', color: '#3ecf8e', volume_db: 0, pan: 0, mute: false, solo: false, output: null, sends: [],
  instrument: null, effects: [], clips: [], automation: [], ...extra,
});

async function mount(prep?: () => void) {
  prep?.();
  await loadSong({ socket: true });
  await renderUI(<div style={{ width: 900, height: 600, display: 'flex' }}><Mixer /></div>);
  await until(() => document.querySelector('.strip[data-track]'));
  await settle();
}
const strip = (id: string) => document.querySelector<HTMLElement>(`.strip[data-track="${id}"]`)!;
const slot = (track: string, busId: string) => strip(track).querySelector<HTMLElement>(`.snd[data-bus="${busId}"]`)!;
const dbl = (el: Element) => el.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));

describe('strips', () => {
  test('one strip per track, the master on its main out, and a strip to add a bus', async () => {
    await mount();
    const ids = [...document.querySelectorAll('.strip[data-track]')].map((s) => s.getAttribute('data-track'));
    expect(ids).toEqual(server.project.tracks.map((t) => t.id));
    expect(strip('master').querySelector('.s-out')!.textContent).toBe('Main out');
    // what the bus and the master receive
    expect(strip('space').querySelector('.snd.self')!.textContent).toContain('1 send');
    expect(strip('master').querySelector('.snd.self')!.textContent).toContain('tracks');
    // it has a volume lane, which sets the level: the strip shows the lane's value at the playhead
    expect(strip('bass').querySelector('.s-db')!.textContent).toBe('-12 dB ●');
    const add = document.querySelector('.strip.add button') as HTMLButtonElement;
    add.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'add_track', name: 'Bus', kind: 'bus' });
  });

  test('a mix with no bus explains what one is for; an empty bus says it receives nothing', async () => {
    await mount(() => {
      server.project.tracks = server.project.tracks.filter((t) => t.kind !== 'bus');
      for (const t of server.project.tracks) t.sends = [];
    });
    expect(document.querySelector('.strip.add')!.textContent).toContain('Add a bus');
  });

  test('clicking a strip selects its track, and a selected track scrolls into view', async () => {
    await mount();
    strip('vox').click(); await settle();
    expect(get().sel.track).toBe('vox');
    const box = document.querySelector<HTMLElement>('.mixer')!;
    set((s) => ({ sel: { ...s.sel, track: 'master' } })); await settle();
    expect(box.scrollLeft).toBeGreaterThan(0);
    set((s) => ({ sel: { ...s.sel, track: 'drums' } })); await settle();
    expect(box.scrollLeft).toBe(0);
  });

  test('mute and solo', async () => {
    await mount();
    (strip('vox').querySelector('.mini.m') as HTMLElement).click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'vox', mute: true });
    (strip('vox').querySelector('.mini.s') as HTMLElement).click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'vox', solo: true });
    expect(get().sel.track).not.toBe('vox'); // the buttons do not select the strip
  });

  test('output routing, without the buses that would loop back', async () => {
    await mount(() => { server.project.tracks.splice(6, 0, bus('echo', 'Echo', { output: 'space' })); });
    const out = strip('vox').querySelector<HTMLSelectElement>('.s-out select')!;
    await userEvent.selectOptions(out, 'space'); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'vox', output: 'space' });
    await userEvent.selectOptions(out, ''); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'vox', output: null });
    // Echo already feeds Space: Space cannot send or route to it
    expect(slot('space', 'echo').classList.contains('na')).toBe(true);
    expect([...strip('space').querySelectorAll('.s-out select option')].map((o) => (o as HTMLOptionElement).value)).toEqual(['']);
    expect(strip('echo').querySelector<HTMLSelectElement>('.s-out select')!.value).toBe('space');
    expect(strip('space').querySelector('.snd.self')!.textContent).toContain('1 track');
  });

  test('pointing at a bus lights up what feeds it; selecting a bus does too', async () => {
    await mount(() => { server.project.tracks.find((t) => t.id === 'vox')!.output = 'space'; });
    const sp = strip('space');
    sp.dispatchEvent(new PointerEvent('pointerover', { bubbles: true, pointerType: 'mouse' }));
    await settle();
    expect(slot('drums', 'space').classList.contains('hl')).toBe(true);
    expect(slot('bass', 'space').classList.contains('hl')).toBe(false); // no send there
    expect(strip('vox').querySelector('.s-out')!.classList.contains('hl')).toBe(true);
    sp.dispatchEvent(new PointerEvent('pointerout', { bubbles: true, pointerType: 'mouse', relatedTarget: document.body }));
    await settle();
    expect(slot('drums', 'space').classList.contains('hl')).toBe(false);
    set((s) => ({ sel: { ...s.sel, track: 'space' } })); await settle();
    expect(slot('drums', 'space').classList.contains('hl')).toBe(true);
  });

  test('send rows scroll together', async () => {
    await mount(() => {
      for (let i = 0; i < 6; i++) server.project.tracks.splice(6, 0, bus('b' + i, 'Bus ' + i));
    });
    const rows = [...document.querySelectorAll<HTMLElement>('.s-sends')];
    rows[0].scrollTop = 30; rows[0].dispatchEvent(new Event('scroll')); await settle();
    if (rows[0].scrollTop > 0) expect(rows[1].scrollTop).toBe(rows[0].scrollTop);
    rows[0].dispatchEvent(new Event('scroll')); // no change: nothing to do
    set({ mobile: true }); await settle();
    expect(document.querySelector('.mixer')!.classList.contains('compact')).toBe(true);
  });

  test('nothing is drawn without a project', async () => {
    await renderUI(<Mixer />); await settle();
    expect(document.querySelector('.mixer')).toBeNull();
  });
});

describe('fader', () => {
  test('dragging up raises the volume and commits once on release', async () => {
    await mount();
    const fd = strip('vox').querySelector<HTMLElement>('.fd')!;
    await drag(fd, at(fd, 10, 100), at(fd, 10, 60), { steps: 6 });
    await settle();
    const c = server.lastCommand();
    expect(c.cmd).toBe('set_track'); expect(c.track).toBe('vox'); expect(c.volume_db).toBeGreaterThan(0);
    expect(server.commands.filter((x) => x.cmd === 'set_track')).toHaveLength(1);
    expect(live.sliderBusy).toBe(0);
    // Shift for fine steps (no jump), and a click without moving does nothing
    await drag(fd, at(fd, 10, 100), at(fd, 10, 90), { steps: 4, shiftKey: true }); await settle();
    const n = server.commands.length;
    await drag(fd, at(fd, 10, 100), at(fd, 10, 100), { steps: 1 }); await settle();
    expect(server.commands.length).toBe(n);
    // cancelled in the middle still commits; the right button does nothing
    pointer('pointerdown', at(fd, 10, 100), {}, fd); await tick(); pointer('pointermove', at(fd, 10, 70), {}, fd); await settle(); pointer('pointercancel', at(fd, 10, 70), {}, fd); await settle();
    expect(server.commands.length).toBe(n + 1);
    pointer('pointerdown', at(fd, 10, 100), { button: 2 }, fd); pointer('pointermove', at(fd, 10, 60), {}, fd); pointer('pointerup', at(fd, 10, 60), {}, fd); pointer('pointercancel', at(fd, 10, 60), {}, fd); await settle();
    expect(server.commands.length).toBe(n + 1);
  });

  test('arrow keys nudge it and double-click resets it', async () => {
    await mount();
    const fd = strip('space').querySelector<HTMLElement>('.fd')!;
    fd.focus(); key('ArrowUp', {}, fd); key('ArrowUp', { shiftKey: true }, fd); key('Enter', {}, fd);
    await tick(450); await settle();
    expect(server.lastCommand().volume_db).toBeGreaterThan(-4);
    dbl(fd); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'space', volume_db: 0 });
    const n = server.commands.length;
    dbl(strip('vox').querySelector('.fd')!); await settle(); // already at 0 dB
    expect(server.commands.length).toBe(n);
  });

  test('its menu: automation, a typed value, reset', async () => {
    await mount();
    const fd = strip('space').querySelector<HTMLElement>('.fd')!;
    contextMenu(fd, at(fd, 5, 50)); await settle();
    menuItem('Enter value…')!.click(); await answerModal('-3');
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'space', volume_db: -3 });
    contextMenu(fd, at(fd, 5, 50)); await settle();
    menuItem('Reset to default')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'space', volume_db: 0 });
    contextMenu(fd, at(fd, 5, 50)); await settle();
    menuItem('Open automation')!.click(); await settle();
    expect(get().tab).toBe('auto'); expect(get().autoTarget).toBe('volume');
  });
});

describe('dragging is heard before it is saved', () => {
  // heard from the engine in this browser while dragging; saved (for everyone) on release
  const previews = () => toEngine('track');
  beforeEach(async () => { await loadSong({ socket: true }); await audioOn(); });

  test('a fader sends its offset on every move, against the revision playing, and saves on release', async () => {
    await mount();
    const fd = strip('space').querySelector<HTMLElement>('.fd')!; // -4 dB, no lane
    await drag(fd, at(fd, 10, 150), at(fd, 10, 100), { steps: 5 }); await settle();
    const p = previews();
    expect(p.length).toBeGreaterThanOrEqual(4);
    expect(p.every((m) => m.track === 'space' && m.revision === 7 && m.pan === 0)).toBe(true);
    // offsets from where the drag started, growing as it goes up
    const offs = p.map((m) => m.volume_db);
    expect(offs[0]).toBeGreaterThan(0);
    expect(offs).toEqual([...offs].sort((a, b) => a - b));
    // the saved value is the start plus the last offset
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'space', volume_db: +(-4 + offs.at(-1)!).toFixed(1) });
  });

  test('pan previews its offset too', async () => {
    await mount();
    const pan = strip('bass').querySelector<HTMLElement>('.snd.pan')!; // L20
    await drag(pan, at(pan, 40, 8), at(pan, 100, 8), { steps: 4 }); await settle();
    const last = previews().at(-1)!;
    expect(last.volume_db).toBe(0); expect(last.pan).toBeGreaterThan(0);
    expect(server.lastCommand().pan).toBeCloseTo(-0.2 + last.pan, 5);
  });

  test('on an automated track the preview and the saved lane move by the same amount', async () => {
    await mount();
    const fd = strip('bass').querySelector<HTMLElement>('.fd')!; // its lane is at -12 dB here
    await drag(fd, at(fd, 10, 150), at(fd, 10, 120), { steps: 4 }); await settle();
    const off = previews().at(-1)!.volume_db;
    expect(off).toBeGreaterThan(0);
    expect(server.lastCommand().points.map((p: { value: number }) => p.value)).toEqual([-12 + off, -3 + off, -6 + off].map((v) => +v.toFixed(3)));
  });

  test('a refused save takes the preview back', async () => {
    await mount();
    server.failures['/api/projects/' + get().pid + '/commands'] = [400, 'nope'];
    const fd = strip('space').querySelector<HTMLElement>('.fd')!;
    await drag(fd, at(fd, 10, 150), at(fd, 10, 110), { steps: 4 }); await settle();
    expect(previews().at(-1)).toEqual({ type: 'track', track: 'space', revision: 7, volume_db: 0, pan: 0 });
  });
});

describe('an automated fader', () => {
  // bass's volume lane: -12 dB at the start, ramping to -3 dB at tick 7680 (held), then -6 dB at 15360
  const lane = () => server.lastCommand().points as { time: number; value: number; hold: boolean }[];

  test('follows its lane under the playhead', async () => {
    await mount();
    const fd = strip('bass').querySelector<HTMLElement>('.fd')!;
    expect(fd.classList.contains('automated')).toBe(true);
    expect(fd.title).toContain('follows the volume lane');
    expect(fd.getAttribute('aria-valuetext')).toBe('-12 dB');
    live.transport = { tick: 3840, at: performance.now() }; runFrame(performance.now()); await settle();
    expect(fd.getAttribute('aria-valuetext')).toBe('-7.5 dB'); // halfway up the ramp
    expect(strip('bass').querySelector('.s-db')!.textContent).toBe('-7.5 dB ●');
    live.transport = { tick: 9000, at: performance.now() }; runFrame(performance.now()); await settle();
    expect(fd.getAttribute('aria-valuetext')).toBe('-3 dB'); // held
    // a track without a lane is untouched by the playhead
    expect(strip('space').querySelector('.fd')!.getAttribute('aria-valuetext')).toBe('-4 dB');
    expect(strip('space').querySelector('.fd')!.classList.contains('automated')).toBe(false);
  });

  test('dragging it moves the whole lane, keeping its shape', async () => {
    await mount();
    const fd = strip('bass').querySelector<HTMLElement>('.fd')!;
    await drag(fd, at(fd, 10, 150), at(fd, 10, 110), { steps: 6 }); await settle();
    const c = server.lastCommand();
    expect(c.cmd).toBe('set_automation'); expect(c.track).toBe('bass'); expect(c.target).toBe('volume');
    const d = lane()[0].value - -12;
    expect(d).toBeGreaterThan(0);
    expect(lane()).toEqual([{ time: 0, value: -12 + d, hold: false }, { time: 8, value: -3 + d, hold: true }, { time: 16, value: -6 + d, hold: false }]);
    expect(server.commands.some((x) => x.cmd === 'set_track')).toBe(false);
  });

  test('double-click, a typed value and the menu set the level here by moving the lane', async () => {
    await mount();
    const fd = strip('bass').querySelector<HTMLElement>('.fd')!;
    dbl(fd); await settle(); // 0 dB at the playhead: +12 everywhere
    expect(lane().map((p) => p.value)).toEqual([0, 9, 6]);
    contextMenu(fd, at(fd, 5, 50)); await settle();
    menuItem('Enter value…')!.click(); await answerModal('-6');
    expect(lane().map((p) => p.value)).toEqual([-6, 3, 0]);
    contextMenu(fd, at(fd, 5, 50)); await settle();
    menuItem('0 dB here (moves the lane)')!.click(); await settle();
    expect(lane().map((p) => p.value)).toEqual([0, 9, 6]);
    // the menu can still remove the lane, after which the fader is a plain fader again
    contextMenu(fd, at(fd, 5, 50)); await settle();
    menuItem('Delete automation')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'clear_automation', track: 'bass', target: 'volume' });
  });

  test('a lane pushed past the range is clamped, and an automated pan moves its lane too', async () => {
    await mount(() => {
      server.project.tracks.find((t) => t.id === 'vox')!.automation.push({ target: 'pan', points: [{ time: 0, value: -0.5 }, { time: 3840, value: 0.8 }] });
    });
    const pan = strip('vox').querySelector<HTMLElement>('.snd.pan')!;
    expect(pan.textContent).toContain('L50');
    expect(pan.title).toContain('moves the whole lane');
    contextMenu(pan, at(pan, 5, 5)); await settle();
    menuItem('Enter value…')!.click(); await answerModal('0.5'); // +1 everywhere: 0.8 + 1 is past R100
    expect(server.lastCommand()).toEqual({ cmd: 'set_automation', track: 'vox', target: 'pan', points: [{ time: 0, value: 0.5, hold: false }, { time: 4, value: 1, hold: false }] });
    contextMenu(pan, at(pan, 5, 5)); await settle();
    menuItem('Centre here (moves the lane)')!.click(); await settle();
    expect(server.lastCommand().points.map((p: { value: number }) => p.value)).toEqual([0, 1]);
  });
});

describe('pan', () => {
  test('drag, keys, double-click to centre, and its menu', async () => {
    await mount();
    const pan = strip('bass').querySelector<HTMLElement>('.snd.pan')!;
    expect(pan.textContent).toContain('L20');
    await drag(pan, at(pan, 40, 8), at(pan, 120, 8), { steps: 6 }); await settle();
    expect(server.lastCommand().pan).toBeGreaterThan(-0.2);
    pan.focus(); key('ArrowLeft', {}, pan); await tick(450); await settle();
    expect(server.lastCommand().cmd).toBe('set_track');
    dbl(pan); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'bass', pan: 0 });
    const n = server.commands.length;
    dbl(strip('vox').querySelector('.snd.pan')!); await settle(); // already centred
    expect(server.commands.length).toBe(n);
    // a small drag near the centre snaps to it
    const vp = strip('vox').querySelector<HTMLElement>('.snd.pan')!;
    await drag(vp, at(vp, 40, 8), at(vp, 44, 8), { steps: 3 }); await settle();
    expect(server.commands.length).toBe(n);
    contextMenu(pan, at(pan, 5, 5)); await settle();
    menuItem('Enter value…')!.click(); await answerModal('0.5');
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'bass', pan: 0.5 });
    contextMenu(pan, at(pan, 5, 5)); await settle();
    menuItem('Centre')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_track', track: 'bass', pan: 0 });
  });

  test('a track with a pan lane says so', async () => {
    await mount(() => { server.project.tracks.find((t) => t.id === 'vox')!.automation.push({ target: 'pan', points: [{ time: 0, value: 0.5 }] }); });
    expect(strip('vox').querySelector('.snd.pan')!.classList.contains('automated')).toBe(true);
  });

  test('an automated pan stays a slim slider next to the automation view (no style leaks between them)', async () => {
    await mount(() => { server.project.tracks.find((t) => t.id === 'vox')!.automation.push({ target: 'pan', points: [{ time: 0, value: 0.5 }] }); });
    // the automation view's stylesheet is loaded alongside the mixer, as in the app
    await renderUI(<Automation />);
    const pan = strip('vox').querySelector<HTMLElement>('.snd.pan')!, plain = strip('bass').querySelector<HTMLElement>('.snd.pan')!;
    expect(pan.getBoundingClientRect().height).toBe(plain.getBoundingClientRect().height);
    expect(getComputedStyle(pan).flexDirection).not.toBe('column');
  });
});

describe('sends', () => {
  test('drag sideways sets the level; all the way left turns it off', async () => {
    await mount();
    const s = slot('drums', 'space');
    expect(s.textContent).toContain('-12');
    await drag(s, at(s, 30, 8), at(s, 70, 8), { steps: 6 }); await settle();
    const c = server.lastCommand();
    expect(c.cmd).toBe('set_send'); expect(c.gain_db).toBeGreaterThan(-12);
    await drag(s, at(s, 60, 8), at(s, -400, 8), { steps: 6 }); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'remove_send', track: 'drums', target: 'space' });
    // a track with no send: dragging from off turns it on, dragging back to off sends nothing
    const v = slot('vox', 'space');
    expect(v.textContent).toContain('off');
    const n = server.commands.length;
    await drag(v, at(v, 5, 8), at(v, 4, 8), { steps: 1 });
    await drag(v, at(v, 5, 8), at(v, -100, 8), { steps: 5 }); await settle();
    expect(server.commands.length).toBe(n);
    await drag(v, at(v, 5, 8), at(v, 90, 8), { steps: 5 }); await settle();
    expect(server.lastCommand().cmd).toBe('set_send');
    // keys
    s.focus(); key('ArrowRight', {}, s); await tick(450); await settle();
    expect(server.lastCommand()).toMatchObject({ cmd: 'set_send', track: 'drums', target: 'space' });
  });

  test('double-click turns a send on and off', async () => {
    await mount();
    dbl(slot('drums', 'space')); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'remove_send', track: 'drums', target: 'space' });
    dbl(slot('vox', 'space')); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_send', track: 'vox', target: 'space', gain_db: -12 });
  });

  test('its menu', async () => {
    await mount();
    const s = slot('drums', 'space');
    contextMenu(s, at(s, 5, 5)); await settle();
    expect(menuItem('Open automation')!.hasAttribute('data-disabled')).toBe(true);
    menuItem('Enter value…')!.click(); await answerModal('-6');
    expect(server.lastCommand()).toEqual({ cmd: 'set_send', track: 'drums', target: 'space', gain_db: -6 });
    contextMenu(s, at(s, 5, 5)); await settle();
    menuItem('Set to 0 dB')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'set_send', track: 'drums', target: 'space', gain_db: 0 });
    contextMenu(s, at(s, 5, 5)); await settle();
    menuItem('Turn off')!.click(); await settle();
    expect(server.lastCommand()).toEqual({ cmd: 'remove_send', track: 'drums', target: 'space' });
    const v = slot('vox', 'space');
    contextMenu(v, at(v, 5, 5)); await settle();
    expect(menuItem('Turn off')!.hasAttribute('data-disabled')).toBe(true);
    menuItem('Enter value…')!.click(); await answerModal('-20');
    expect(server.lastCommand()).toEqual({ cmd: 'set_send', track: 'vox', target: 'space', gain_db: -20 });
  });

  test('a long press during a drag hands over to the menu', async () => {
    await mount();
    const s = slot('drums', 'space');
    pointer('pointerdown', at(s, 30, 8), { pointerType: 'touch', pointerId: 9 }, s);
    await tick(560);
    pointer('pointermove', at(s, 30, 8), { pointerType: 'touch', pointerId: 9 }, s);
    await settle();
    expect(document.querySelector('.ctx-menu')).toBeTruthy();
    const n = server.commands.length;
    pointer('pointerup', at(s, 60, 8), { pointerType: 'touch', pointerId: 9 }, s); await settle();
    expect(server.commands.length).toBe(n);
  });
});

describe('meters and parameter scales', () => {
  test('meters draw the levels the server streams', async () => {
    await mount();
    pushMeters({ vox: [0.5, 1.2], bass: [0.9, 0.001] }, performance.now() - 1000); stepMeters(); runFrame(performance.now());
    const cv = strip('vox').querySelector<HTMLCanvasElement>('.mwrap canvas')!;
    expect(cv.height).toBeGreaterThan(0);
    const px = cv.getContext('2d')!.getImageData(0, 0, cv.width, cv.height).data;
    expect(px.some((v, i) => i % 4 === 3 && v > 0)).toBe(true);
  });

  test('a meter that is not laid out yet waits', async () => {
    await renderUI(<div style={{ display: 'none' }}><Meter id="x" /></div>);
    pushMeters({ x: [1, 1] }, performance.now() - 1000); stepMeters(); runFrame(performance.now()); await frames(2);
    await renderUI(<Meter id="y" width={10} style={{ height: 40 }} />);
    await frames(2);
  });

  test('isLog: frequency-like ranges are logarithmic', () => {
    expect(isLog({ name: 'f', min: 20, max: 20000, default: 1000 })).toBe(true);
    expect(isLog({ name: 'g', min: -24, max: 24, default: 0 })).toBe(false);
    expect(isLog({ name: 'o', min: 1, max: 1000, default: 1, options: ['a'] })).toBe(false);
  });
});
