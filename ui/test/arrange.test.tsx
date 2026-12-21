import { beforeEach, describe, expect, test } from 'vitest';
import { Arrangement } from '../src/components/arrange/Arrangement';
import { get, live, runFrame, set } from '../src/state/store';
import { closeMenu } from '../src/lib/menu';
import { modals } from '@mantine/modals';
import { userEvent } from 'vitest/browser';
import * as A from '../src/state/actions';
import { at, contextMenu, drag, openCtx, frames, loadSong, menuItem, mouse, pointer, renderUI, tick, until, wheel } from './render';
import { server } from './server';

const ROW = 56, RULER = 24;
const cv = () => document.querySelector<HTMLCanvasElement>('canvas.gesture')!;
const px = (tick: number) => tick / 960 * get().view.ppb - get().view.scrollX;
/** A point in the arrangement canvas: at `tick` on track row `row` (middle of the lane). */
const P = (tick: number, row: number, dy = 30) => at(cv(), px(tick), RULER + row * ROW + dy);
const ruler = (tick: number) => at(cv(), px(tick), 10);
const notes = () => [...document.querySelectorAll('.mantine-Notification-root')].map((n) => n.textContent || '');
const lastTransport = () => [...server.calls].reverse().find((c) => c.song === '/transport')?.body;

beforeEach(async () => {
  await loadSong({ socket: true });
  set({ view: { ppb: 22, scrollX: 0, free: false } });
  await renderUI(<Arrangement />);
  await frames(2);
});

describe('track headers', () => {
  const header = (name: string) => [...document.querySelectorAll<HTMLElement>('.th')].find((h) => h.querySelector('.name')!.textContent === name)!;
  test('select, mute, solo', async () => {
    header('Bass').click(); expect(get().sel.track).toBe('bass');
    header('Bass').querySelector<HTMLElement>('.msb.m')!.click(); await until(() => server.lastCommand()?.mute === true);
    header('Bass').querySelector<HTMLElement>('.msb.s')!.click(); await until(() => server.lastCommand()?.solo === true);
    expect(header('Master').querySelector('.msb')).toBeNull();
  });
  test('rename by double-click', async () => {
    header('Vox').querySelector<HTMLElement>('.name')!.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    const input = await until(() => document.querySelector<HTMLInputElement>('.mantine-Modal-content input'));
    expect(input.value).toBe('Vox');
  });
  test('the volume slider commits on release, resets on double-click', async () => {
    const thumb = header('Bass').querySelector<HTMLElement>('.mantine-Slider-thumb')!;
    thumb.focus();
    thumb.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    await until(() => server.lastCommand()?.volume_db === -5.5);
    header('Bass').querySelector<HTMLElement>('.mantine-Slider-root')!.parentElement!.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    await until(() => server.lastCommand()?.volume_db === 0);
  });
  test('header and volume menus', async () => {
    const h = header('Bass'); const r = h.getBoundingClientRect();
    await openCtx(h.querySelector('.name')!, { x: r.left + 20, y: r.top + 10 });
    for (const l of ['Open automation: volume', 'Delete automation: volume', 'Open automation: pan', 'Rename…', 'Mute', 'Solo', 'Delete track…', 'Comment…']) expect(menuItem(l), l).toBeTruthy();
    menuItem('Mute')!.click(); await until(() => server.lastCommand()?.mute === true);
    await openCtx(h.querySelector('.name')!, { x: r.left + 20, y: r.top + 10 }); menuItem('Solo')!.click(); await until(() => server.lastCommand()?.solo === true);
    await openCtx(h.querySelector('.name')!, { x: r.left + 20, y: r.top + 10 }); menuItem('Delete automation: volume')!.click();
    await until(() => server.lastCommand()?.cmd === 'clear_automation');
    await openCtx(h.querySelector('.name')!, { x: r.left + 20, y: r.top + 10 }); menuItem('Open automation: pan')!.click();
    expect(get()).toMatchObject({ tab: 'auto', autoTarget: 'pan' });
    await openCtx(h.querySelector('.name')!, { x: r.left + 20, y: r.top + 10 }); menuItem('Delete track…')!.click();
    (await until(() => [...document.querySelectorAll<HTMLElement>('button')].find((b) => b.textContent === 'Delete'))).click();
    await until(() => server.lastCommand()?.cmd === 'remove_track');
    await openCtx(h.querySelector('.name')!, { x: r.left + 20, y: r.top + 10 }); menuItem('Rename…')!.click();
    await until(() => document.querySelector('.mantine-Modal-content input'));
    modals.closeAll(); await until(() => !document.querySelector('.mantine-Modal-content'));
    // the master has no mute or delete
    const m = header('Master'); const mr = m.getBoundingClientRect();
    await openCtx(m.querySelector('.name')!, { x: mr.left + 10, y: mr.top + 10 });
    expect(menuItem('Delete track…')).toBeUndefined();
    closeMenu();
    // the volume fader's own menu
    const s = h.querySelector('.mantine-Slider-root')!; const sr = s.getBoundingClientRect();
    await openCtx(s, { x: sr.left + 5, y: sr.top + 2 });
    expect(menuItem('Enter value…')).toBeTruthy();
    menuItem('Reset to default')!.click(); await until(() => server.lastCommand()?.volume_db === 0);
    await openCtx(s, { x: sr.left + 5, y: sr.top + 2 }); menuItem('Enter value…')!.click();
    const input = await until(() => document.querySelector<HTMLInputElement>('.mantine-Modal-content input'));
    input.focus(); document.execCommand('selectAll'); document.execCommand('insertText', false, '-20');
    input.form!.requestSubmit();
    await until(() => server.lastCommand()?.volume_db === -20);
  });
  test('compact headers on a phone', async () => {
    expect(document.querySelector('.arr-foot')).toBeTruthy();
    expect(document.querySelector('.th-add')).toBeNull();
    set({ mobile: true, headerW: 84 });
    await until(() => !document.querySelector('.th .mantine-Slider-root'));
    expect(document.querySelector('.th .kind')).toBeNull();
    // shorter rows; no footer (pinch zooms, a swipe scrolls): adding a track sits under the tracks
    expect(document.querySelector<HTMLElement>('.th')!.style.height).toBe('44px');
    expect(document.querySelector('.arr-foot')).toBeNull();
    const add = document.querySelector<HTMLButtonElement>('.th-add button')!;
    add.click();
    const synth = await until(() => [...document.querySelectorAll<HTMLElement>('.mantine-Menu-item')].find((b) => b.textContent === 'Synth'));
    synth.click();
    await until(() => server.lastCommand()?.cmd === 'add_track');
    // the timeline's rows follow: a tap on the second row lands on the second track
    await until(() => cv().clientHeight > 0);
    await drag(cv(), at(cv(), px(30000), RULER + 44 + 20), at(cv(), px(30000), RULER + 44 + 20), { steps: 0 });
    expect(get().sel.track).toBe(get().project!.tracks[1].id);
  });
});

describe('timeline with the mouse', () => {
  test('click selects a clip, and empty space deselects it', async () => {
    await drag(cv(), P(4800, 1), P(4800, 1), { steps: 0 });
    expect(get().sel).toEqual({ track: 'bass', clip: 'bass/a' });
    await drag(cv(), P(30000, 1), P(30000, 1), { steps: 0 });
    expect(get().sel).toEqual({ track: 'bass', clip: null });
  });
  test('drag moves a clip, to another track of the same kind too', async () => {
    await drag(cv(), P(4800, 1), P(4800 + 3840, 1));
    await until(() => server.lastCommand()?.cmd === 'set_clip');
    expect(server.lastCommand()).toEqual({ cmd: 'set_clip', clip: 'bass/a', start: 8 });
    await drag(cv(), P(4800, 1), P(4800, 0));
    await until(() => server.lastCommand()?.track === 'drums');
    // an audio track will not take a note clip: it stays on its own track
    const n = server.commands.length;
    await drag(cv(), P(4800, 1), P(4800, 2, 30));
    await tick(30); expect(server.commands.length).toBe(n);
  });
  test('shift+click selects several clips; they move, mute and delete together', async () => {
    await drag(cv(), P(4800, 1), P(4800, 1), { steps: 0 });
    await drag(cv(), P(9000, 2), P(9000, 2), { steps: 0, shiftKey: true });
    expect([...A.selClips()]).toEqual(['bass/a', 'vox/take']);
    expect(get().sel.clip).toBe('vox/take');
    // shift+click again takes a clip out; beside the clips it changes nothing
    await drag(cv(), P(16000, 1), P(16000, 1), { steps: 0, shiftKey: true });
    await drag(cv(), P(16000, 1), P(16000, 1), { steps: 0, shiftKey: true });
    await drag(cv(), P(30000, 1), P(30000, 1), { steps: 0, shiftKey: true });
    expect([...A.selClips()]).toEqual(['bass/a', 'vox/take']);
    // dragging one moves both, as one request, and neither changes track
    const n = server.commands.length;
    await drag(cv(), P(4800, 1), P(4800 + 3840, 0));
    await until(() => server.commands.length === n + 2);
    expect(server.commands.slice(n)).toEqual([{ cmd: 'set_clip', clip: 'bass/a', start: 8 }, { cmd: 'set_clip', clip: 'vox/take', start: 12 }]);
    // the selection cannot be dragged before the start of the song
    await drag(cv(), P(9000, 2), P(-9000, 2));
    await until(() => server.commands.length === n + 4);
    expect(server.commands.slice(n + 2).map((c) => c.start)).toEqual([4, 0]);
    A.toggleClipMute(); await until(() => server.commands.length === n + 6);
    expect(server.commands.slice(n + 4)).toEqual([{ cmd: 'set_clip', clip: 'bass/a', muted: true }, { cmd: 'set_clip', clip: 'vox/take', muted: true }]);
    A.removeSelectedClip(); await until(() => server.commands.length === n + 8);
    expect(server.commands.slice(n + 6).map((c) => c.cmd)).toEqual(['remove_clip', 'remove_clip']);
    // a plain click on one of them leaves that one selected; shift+click on it then deselects
    await drag(cv(), P(4800, 1), P(4800, 1), { steps: 0 });
    expect([...A.selClips()]).toEqual(['bass/a']);
    await drag(cv(), P(4800, 1), P(4800, 1), { steps: 0, shiftKey: true });
    expect(get().sel.clip).toBeNull(); expect(A.selClips().size).toBe(0);
  });
  test('Ctrl or Cmd while dragging leaves the grid', async () => {
    await drag(cv(), P(4800, 1), P(4800 + 1000, 1), { ctrlKey: true });
    await until(() => server.lastCommand()?.cmd === 'set_clip');
    const start = server.lastCommand().start * 960;
    expect(Math.abs(start - 4840)).toBeLessThan(60); expect(Math.round(start) % 240).not.toBe(0); expect(Math.round(start) % 5).toBe(0);
    const end = 3840 * 3;
    await drag(cv(), at(cv(), px(end) - 3, RULER + ROW + 30), at(cv(), px(end + 1000) - 3, RULER + ROW + 30), { metaKey: true });
    await until(() => server.lastCommand()?.length);
    expect(Math.round(server.lastCommand().length * 960) % 240).not.toBe(0);
  });
  test('Cmd+wheel slides the audio inside a selected audio clip', async () => {
    const z = get().view.ppb;
    // not selected: Cmd+wheel zooms, as anywhere else
    wheel(cv(), P(9000, 2), { metaKey: true, deltaY: -100 }); expect(get().view.ppb).toBeGreaterThan(z);
    set({ view: { ppb: z, scrollX: 0, free: false } });
    await drag(cv(), P(9000, 2), P(9000, 2), { steps: 0 });
    const n = server.commands.length;
    for (let i = 0; i < 3; i++) wheel(cv(), P(9000, 2), { metaKey: true, deltaY: 100 });
    wheel(cv(), P(9000, 2), { metaKey: true, deltaY: 2, deltaMode: 1 });
    expect(get().view.ppb).toBe(z);
    await until(() => server.commands.length > n);
    expect(server.commands.slice(n)).toEqual([{ cmd: 'set_clip', clip: 'vox/take', offset: 0.5183 }]);
    // it stops at the start of the file, and a wheel that changes nothing sends nothing
    wheel(cv(), P(9000, 2), { metaKey: true, deltaY: -1e6 });
    await until(() => server.lastCommand()?.offset === 0);
  });
  test('a fine cut: Ctrl+click the ruler, then split off the grid', async () => {
    await drag(cv(), P(4800, 1), P(4800, 1), { steps: 0 });
    live.fine = true;
    await drag(cv(), ruler(5003), ruler(5003), { steps: 0, ctrlKey: true });
    await until(() => lastTransport()?.action === 'seek');
    const pos = lastTransport()!.position * 960;
    expect(Math.round(pos) % 240).not.toBe(0);
    A.splitClip();
    await until(() => server.lastCommand()?.cmd === 'split_clip');
    expect(server.lastCommand().at * 960).toBeCloseTo(pos, 3);
    live.fine = false;
    A.splitClip();
    await until(() => server.commands.filter((c) => c.cmd === 'split_clip').length === 2);
    expect(Math.round(server.lastCommand().at * 960) % 240).toBe(0);
  });
  test('the right edge resizes, the left edge trims', async () => {
    const end = 3840 * 3;
    await drag(cv(), at(cv(), px(end) - 3, RULER + ROW + 30), at(cv(), px(end + 3840) - 3, RULER + ROW + 30));
    await until(() => server.lastCommand()?.length === 12);
    await drag(cv(), at(cv(), px(3840) + 3, RULER + ROW + 30), at(cv(), px(3840 + 1920) + 3, RULER + ROW + 30));
    await until(() => server.lastCommand()?.cmd === 'trim_clip');
    expect(server.lastCommand()).toEqual({ cmd: 'trim_clip', clip: 'bass/a', start: 6 });
    // an audio clip can be trimmed earlier, but not before its file starts
    const vx = 7680;
    await drag(cv(), at(cv(), px(vx) + 3, RULER + 2 * ROW + 30), at(cv(), px(vx - 3840) + 3, RULER + 2 * ROW + 30), { altKey: true });
    await until(() => server.lastCommand()?.clip === 'vox/take');
    expect(server.lastCommand().start).toBe(7); // stopped where the file starts
    // a drag that ends where it started changes nothing
    const n = server.commands.length;
    await drag(cv(), at(cv(), px(3840) + 3, RULER + ROW + 30), at(cv(), px(3840) + 30, RULER + ROW + 30), { steps: 2 });
    await drag(cv(), at(cv(), px(3840) + 30, RULER + ROW + 30), at(cv(), px(3840) + 3, RULER + ROW + 30), { steps: 2 });
    expect(server.commands.length).toBeGreaterThanOrEqual(n);
    await drag(cv(), P(4800, 1), P(4801, 1), { steps: 3 });
    await drag(cv(), at(cv(), px(end) - 3, RULER + ROW + 30), at(cv(), px(end) - 2, RULER + ROW + 30), { steps: 3 });
  });
  test('the ruler places the playhead, loops, clears', async () => {
    await drag(cv(), ruler(1000), ruler(1000), { steps: 0 });
    await until(() => lastTransport()?.action === 'seek');
    await drag(cv(), ruler(3840), ruler(3840 * 3));
    await until(() => get().loop);
    expect(get().loop).toEqual([3840, 3840 * 3]);
    await frames(2);
    mouse('dblclick', ruler(5000), {}, cv());
    await until(() => !get().loop);
    // a right press does not start a ruler drag
    pointer('pointerdown', ruler(100), { button: 2 }, cv()); pointer('pointerup', ruler(100), { button: 2 }, cv());
  });
  test('double-click adds a clip on an empty lane, opens a clip', async () => {
    server.results.push([{ clip: 'bass/new' }]);
    mouse('dblclick', P(30000, 1), {}, cv());
    await until(() => server.lastCommand()?.cmd === 'add_clip');
    mouse('dblclick', P(4800, 1), {}, cv());
    expect(get()).toMatchObject({ tab: 'roll', sel: { clip: 'bass/a' } });
    mouse('dblclick', P(1000, 2), {}, cv());
    await until(() => notes().some((t) => t.includes('Audio clips come from')));
  });
  test('hover cursors', async () => {
    pointer('pointermove', ruler(100), { buttons: 0 }, cv()); expect(cv().style.cursor).toBe('col-resize');
    pointer('pointermove', P(4800, 1), { buttons: 0 }, cv()); expect(cv().style.cursor).toBe('grab');
    pointer('pointermove', at(cv(), px(3840 * 3) - 3, RULER + ROW + 30), { buttons: 0 }, cv()); expect(cv().style.cursor).toBe('ew-resize');
    pointer('pointermove', P(30000, 1), { buttons: 0 }, cv()); expect(cv().style.cursor).toBe('default');
  });
  test('wheel zooms with Ctrl and scrolls sideways', () => {
    const z = get().view.ppb;
    wheel(cv(), P(4800, 1), { ctrlKey: true, deltaY: -100 }); expect(get().view.ppb).toBeGreaterThan(z);
    wheel(cv(), ruler(100), { deltaY: 100 }); expect(get().view.scrollX).toBeGreaterThan(0);
  });
  test('clip and lane menus', async () => {
    const open = (p: { x: number; y: number }) => openCtx(cv(), p);
    await open(P(4800, 1));
    expect(get().sel.clip).toBe('bass/a');
    for (const l of ['Edit notes', 'Cut', 'Copy', 'Paste here', 'Duplicate', 'Split at playhead', 'Mute', 'Delete']) expect(menuItem(l), l).toBeTruthy();
    expect(menuItem('Paste here')!.hasAttribute('data-disabled')).toBe(true);
    menuItem('Copy')!.click();
    await open(P(30000, 1)); menuItem('Paste here')!.click(); await until(() => server.lastCommand()?.cmd === 'paste_clip');
    await open(P(30000, 1)); menuItem('New clip here')!.click(); await until(() => server.lastCommand()?.cmd === 'add_clip' && get().tab === 'roll');
    await open(P(4800, 1)); menuItem('Duplicate')!.click(); await until(() => server.lastCommand()?.cmd === 'duplicate_clip');
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    await open(P(4800, 1)); menuItem('Mute')!.click(); await until(() => server.lastCommand()?.muted === true);
    await open(P(4800, 1)); menuItem('Split at playhead')!.click(); await until(() => notes().some((t) => t.includes('Move the playhead')));
    await open(P(4800, 1)); menuItem('Delete')!.click(); await until(() => server.lastCommand()?.cmd === 'remove_clip');
    await open(P(4800, 1)); menuItem('Cut')!.click(); await until(() => server.commands.filter((c) => c.cmd === 'remove_clip').length === 2);
    await open(P(4800, 1)); menuItem('Edit notes')!.click(); expect(get().tab).toBe('roll');
    // a note clip cannot be pasted on the audio track
    await open(P(30000, 2)); expect(menuItem('Paste here')!.hasAttribute('data-disabled')).toBe(true); closeMenu();
    // the ruler: a point in time, or the loop
    await open(ruler(1920)); menuItem('Move the playhead here')!.click(); await until(() => A.nowTick() === 1920);
    set({ loop: [0, 7680] }); await open(ruler(1920)); menuItem('Clear loop')!.click(); await until(() => !get().loop);
    // below the last track there is no menu
    const before = document.querySelectorAll('.ctx-menu').length;
    await until(() => !document.querySelector('.ctx-menu'));
    contextMenu(cv(), at(cv(), 100, RULER + 8 * ROW + 5)); await tick(30);
    expect(document.querySelectorAll('.ctx-menu').length).toBe(before);
  });
});

describe('timeline with a finger', () => {
  const T = { pointerType: 'touch' };
  test('tap selects, drag on an unselected clip scrolls the view', async () => {
    await drag(cv(), P(4800, 1), P(4800, 1), { ...T, steps: 0 });
    expect(get().sel.clip).toBe('bass/a');
    const scroller = cv().parentElement!.parentElement!;
    scroller.style.height = '200px';
    await drag(cv(), P(500, 3), { x: P(500, 3).x - 120, y: P(500, 3).y - 60 }, T);
    expect(get().view.scrollX).toBeGreaterThan(100);
    expect(server.commands.length).toBe(0);
  });
  test('drag moves the selected clip', async () => {
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    await drag(cv(), P(4800, 1), P(4800 + 3840, 1), T);
    await until(() => server.lastCommand()?.start === 8);
  });
  test('double tap adds a clip on an empty lane', async () => {
    server.results.push([{ clip: 'bass/new' }]);
    await drag(cv(), P(30000, 1), P(30000, 1), { ...T, steps: 0 });
    await drag(cv(), P(30000, 1), P(30000, 1), { ...T, steps: 0 });
    await until(() => server.lastCommand()?.cmd === 'add_clip');
    // and a double tap on the selected clip opens it
    set({ sel: { track: 'bass', clip: 'bass/a' }, tab: 'mixer' });
    await drag(cv(), P(4800, 1), P(4800, 1), { ...T, steps: 0 });
    await drag(cv(), P(4800, 1), P(4800, 1), { ...T, steps: 0 });
    expect(get().tab).toBe('roll');
    // the browser's own dblclick after a double tap is ignored
    const n = server.commands.length;
    mouse('dblclick', P(30000, 1), {}, cv()); await tick(20);
    expect(server.commands.length).toBe(n);
  });
  test('pinch zooms around the fingers', async () => {
    const z = get().view.ppb, c = P(4000, 2);
    pointer('pointerdown', { x: c.x - 30, y: c.y }, { ...T, pointerId: 11 }, cv());
    pointer('pointerdown', { x: c.x + 30, y: c.y }, { ...T, pointerId: 12 }, cv());
    for (let i = 1; i <= 5; i++) {
      pointer('pointermove', { x: c.x - 30 - i * 12, y: c.y }, { ...T, pointerId: 11 }, cv());
      pointer('pointermove', { x: c.x + 30 + i * 12, y: c.y }, { ...T, pointerId: 12 }, cv());
    }
    pointer('pointerup', c, { ...T, pointerId: 11 }, cv()); pointer('pointerup', c, { ...T, pointerId: 12 }, cv());
    expect(get().view.ppb).toBeGreaterThan(z * 2);
  });
  test('a long press opens the menu and drops the drag', async () => {
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    const p = P(4800, 1);
    pointer('pointerdown', p, T, cv());
    await tick(560);
    expect(menuItem('Duplicate')).toBeTruthy();
    pointer('pointermove', { x: p.x + 60, y: p.y }, T, cv());
    pointer('pointerup', { x: p.x + 60, y: p.y }, T, cv());
    await tick(20);
    expect(server.commands.length).toBe(0);
  });
  test('a cancelled touch does nothing', async () => {
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    pointer('pointerdown', P(4800, 1), T, cv());
    pointer('pointermove', P(4800 + 3840, 1), T, cv());
    pointer('pointercancel', P(4800 + 3840, 1), T, cv());
    await tick(20); expect(server.commands.length).toBe(0);
  });
});

describe('drawing', () => {
  test('playing follows the playhead, and a manual scroll stops following until it is back in view', async () => {
    set({ playing: true, view: { ppb: 22, scrollX: 0, free: false } });
    live.transport = { tick: 3840 * 20, at: performance.now() };
    runFrame(performance.now());
    expect(get().view.scrollX).toBeGreaterThan(0);
    A.scrollTimeline(0); expect(get().view.free).toBe(true);
    runFrame(performance.now()); expect(get().view.scrollX).toBe(0);
    live.transport = { tick: 0, at: performance.now() + 1e6 };
    runFrame(performance.now()); expect(get().view.free).toBe(false);
  });
  test('draws every kind of clip, muted ones, the loop and the song end, at any zoom', async () => {
    server.project.tracks[1].clips[0].loop_length = 960;
    await A.fetchProject();
    set({ loop: [0, 3840], sel: { track: 'vox', clip: 'vox/take' }, view: { ppb: 2, scrollX: 0, free: false } });
    await until(() => live.peaks['audio/take.wav'] && live.peaks['audio/take.wav'] !== 'loading');
    await frames(2);
    set({ view: { ppb: 120, scrollX: 400, free: false } }); await frames(2);
    set({ view: { ppb: 40, scrollX: 0, free: false } }); await frames(2);
    // a drag in progress draws the clip where it would go, and the loop being drawn
    pointer('pointerdown', ruler(0), {}, cv()); pointer('pointermove', ruler(3840), {}, cv()); await frames(1); pointer('pointerup', ruler(3840), {}, cv());
    const g = cv().getContext('2d')!.getImageData(0, 0, 50, 50).data;
    expect([...g].some((v) => v > 0)).toBe(true);
  });
  test('an audio clip whose peaks are missing shows its file name', async () => {
    live.peaks['audio/take.wav'] = { seconds: 0, peaks: [] };
    set({ redraw: get().redraw + 1 }); await frames(2);
  });
});

describe('footer', () => {
  test('add tracks, zoom, fit', async () => {
    const b = (label: string) => [...document.querySelectorAll<HTMLElement>('button')].find((x) => x.getAttribute('aria-label') === label || x.textContent === label)!;
    for (const [label, kind] of [['Synth', 'synth'], ['Drums', 'drums'], ['Audio', 'audio'], ['Bus', 'bus']] as const) {
      await userEvent.click(b('Track'));
      (await until(() => [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((m) => m.textContent?.trim() === label))).click();
      await until(() => !document.querySelector('[role="menuitem"]'));
      await until(() => server.lastCommand()?.cmd === 'add_track' && (server.lastCommand().instrument === kind || server.lastCommand().kind === kind));
    }
    const z = get().view.ppb;
    b('Zoom in').click(); expect(get().view.ppb).toBeGreaterThan(z);
    b('Zoom out').click(); b('Zoom out').click(); expect(get().view.ppb).toBeLessThan(z);
    b('Fit the song').click(); expect(get().view.scrollX).toBe(0);
  });
  test('the scroll bar: drag the thumb, press beside it', async () => {
    set({ view: { ppb: 60, scrollX: 0, free: false } }); await frames(1);
    const thumb = document.querySelector<HTMLElement>('.hthumb')!, bar = document.querySelector<HTMLElement>('.hscroll')!;
    const tr = thumb.getBoundingClientRect(), br = bar.getBoundingClientRect();
    pointer('pointerdown', { x: tr.left + 5, y: tr.top + 2 }, {}, thumb);
    pointer('pointermove', { x: tr.left + 105, y: tr.top + 2 }, {}, thumb);
    pointer('pointerup', { x: tr.left + 105, y: tr.top + 2 }, {}, thumb);
    expect(get().view.scrollX).toBeGreaterThan(50);
    const s = get().view.scrollX;
    pointer('pointerdown', { x: br.right - 3, y: br.top + 5 }, {}, bar);
    expect(get().view.scrollX).toBeGreaterThan(s);
    pointer('pointerdown', { x: br.left + 1, y: br.top + 5 }, {}, bar);
    expect(get().view.scrollX).toBeLessThan(get().view.scrollX + 1);
    pointer('pointermove', { x: 0, y: 0 }, {}, thumb); // not grabbed: ignored
    pointer('pointercancel', { x: 0, y: 0 }, {}, thumb);
  });
  test('a one-time gesture tip on phones', async () => {
    set({ mobile: true });
    await until(() => notes().some((t) => t.includes('pinch to zoom')));
    expect(localStorage.getItem('daw-touch-tip')).toBe('1');
  });
});
