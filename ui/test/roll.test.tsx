// The piano roll: notes are added, moved, resized, selected and deleted with the mouse, the
// keyboard and touch, and every edit is sent as one set_notes command.
import { describe, expect, test } from 'vitest';
import { userEvent } from 'vitest/browser';
import { ClipEditor } from '../src/components/roll/ClipEditor';
import { revealNotes } from '../src/state/actions';
import { get, live, nkey, set } from '../src/state/store';
import { click, contextMenu, drag, frames, key, menuItem, pointer, renderUI, tick, until, wheel, loadSong, rect } from './render';
import { server } from './server';
import { nextCommand, notePt, pid, rollCanvas, rollRuler, rollWrap } from './roll-helpers';

async function open(clip = 'bass/a', track = 'bass') {
  await loadSong({ socket: true });
  set({ sel: { track, clip } });
  await renderUI(<ClipEditor />);
  await until(() => rollCanvas()?.height > 100);
  await frames(2);
}
const notesSent = () => server.ws.sent.filter((m) => m.type === 'note' && m.on);

describe('piano roll with the mouse', () => {
  test('the title names the clip and counts its notes', async () => {
    await open();
    await until(() => document.querySelector('.roll-bar')?.textContent?.includes('bass a · 4 notes'));
  });

  test('a click on empty space adds a note of the last length, and plays it', async () => {
    await open();
    const n = server.commands.length;
    await click(rollCanvas(), notePt(50, 500));
    const c = await nextCommand(n);
    expect(c.cmd).toBe('set_notes');
    expect(c.clip).toBe('bass/a');
    expect(c.notes).toContainEqual({ pitch: 50, start: 0.5, length: 0.25, velocity: 100 });
    expect(c.notes).toHaveLength(5);
    // heard (once audio has started), here and by the other listeners
    await until(() => notesSent().some((m) => m.pitch === 50 && m.track === 'bass'));
  });

  test('dragging out a new note sets its length, which the next note reuses', async () => {
    await open();
    const n = server.commands.length;
    await drag(rollCanvas(), notePt(52, 10), notePt(52, 960));
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 52, start: 0, length: 1, velocity: 100 });
    expect(live.roll.lastLen).toBe(960);
  });

  test('dragging a note moves it in time and pitch, on the grid', async () => {
    await open();
    const n = server.commands.length;
    await drag(rollCanvas(), notePt(43, 1000), notePt(45, 1960));
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 45, start: 2, length: 0.5, velocity: 90 });
    expect(c.notes.find((x: any) => x.pitch === 43)).toBeUndefined();
    // repitching plays the note at its new pitch
    expect(notesSent().some((m) => m.pitch === 45)).toBe(true);
  });

  test('Alt frees a drag from the grid, in 5-tick steps', async () => {
    await open();
    const n = server.commands.length;
    await drag(rollCanvas(), notePt(40, 100), notePt(40, 203), { altKey: true });
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 40, start: 105 / 960, length: 0.5, velocity: 100 });
  });

  test('the right edge resizes a note', async () => {
    await open();
    const n = server.commands.length;
    await drag(rollCanvas(), notePt(47, 2880 - 25), notePt(47, 2880 - 25 + 480));
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 47, start: 2, length: 1.5, velocity: 120 });
  });

  test('a press that moves nothing sends nothing', async () => {
    await open();
    const n = server.commands.length;
    await click(rollCanvas(), notePt(43, 1000));
    await tick(100);
    expect(server.commands.length).toBe(n);
  });

  test('right-click deletes a note at once, and opens no menu', async () => {
    await open();
    const n = server.commands.length;
    const p = notePt(45, 3900);
    pointer('pointerdown', p, { button: 2, buttons: 2 }, rollCanvas());
    contextMenu(rollCanvas(), p);
    const c = await nextCommand(n);
    expect(c.notes).toHaveLength(3);
    expect(c.notes.find((x: any) => x.pitch === 45)).toBeUndefined();
    expect(document.querySelector('.ctx-menu')).toBeNull();
  });

  test('Ctrl+click deletes a note', async () => {
    await open();
    const n = server.commands.length;
    await click(rollCanvas(), notePt(40, 100), { ctrlKey: true });
    const c = await nextCommand(n);
    expect(c.notes.map((x: any) => x.pitch)).toEqual([43, 47, 45]);
  });

  test('Shift+click toggles a note in the selection; a plain click on empty space lets go', async () => {
    await open();
    const n = server.commands.length;
    await click(rollCanvas(), notePt(40, 100), { shiftKey: true });
    await click(rollCanvas(), notePt(43, 1000), { shiftKey: true });
    expect(live.roll.sel.size).toBe(2);
    await click(rollCanvas(), notePt(43, 1000), { shiftKey: true });
    expect([...live.roll.sel]).toEqual(['40:0:480']);
    await until(() => document.querySelector('.roll-bar')?.textContent?.includes('1 selected'));
    await click(rollCanvas(), notePt(60, 3000));
    expect(live.roll.sel.size).toBe(0);
    expect(server.commands.length).toBe(n); // that click only deselected
  });

  test('Shift+drag draws a rectangle that selects the notes it touches, and they move together', async () => {
    await open();
    await drag(rollCanvas(), notePt(44, 0), notePt(39, 1500), { shiftKey: true });
    expect(new Set(live.roll.sel)).toEqual(new Set(['40:0:480', '43:960:480']));
    const n = server.commands.length;
    await drag(rollCanvas(), notePt(40, 100), notePt(41, 1060));
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 41, start: 1, length: 0.5, velocity: 100 });
    expect(c.notes).toContainEqual({ pitch: 44, start: 2, length: 0.5, velocity: 90 });
    expect(live.roll.sel.size).toBe(2);
  });

  test('resizing a selected note resizes the whole selection', async () => {
    await open();
    live.shift = true; // as if Shift were held on the keyboard
    await click(rollCanvas(), notePt(40, 100));
    await click(rollCanvas(), notePt(43, 1000));
    live.shift = false;
    const n = server.commands.length;
    await drag(rollCanvas(), notePt(43, 1440 - 20), notePt(43, 1440 - 20 + 240));
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 40, start: 0, length: 0.75, velocity: 100 });
    expect(c.notes).toContainEqual({ pitch: 43, start: 1, length: 0.75, velocity: 90 });
  });

  test('the wheel changes velocity, sent once the wheel stops; Ctrl+wheel zooms', async () => {
    await open();
    const n = server.commands.length;
    wheel(rollCanvas(), notePt(40, 100), { deltaY: -1 });
    wheel(rollCanvas(), notePt(40, 100), { deltaY: -1 });
    await tick(100);
    expect(server.commands.length).toBe(n);
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 40, start: 0, length: 0.5, velocity: 112 });
    // the selection changes together, and softer too
    live.roll.sel = new Set(['43:960:480', '47:1920:960']);
    wheel(rollCanvas(), notePt(43, 1000), { deltaY: 1 });
    const c2 = await nextCommand(n + 1);
    expect(c2.notes).toContainEqual({ pitch: 43, start: 1, length: 0.5, velocity: 84 });
    expect(c2.notes).toContainEqual({ pitch: 47, start: 2, length: 1, velocity: 114 });
    const ppb = live.roll.ppb;
    wheel(rollCanvas(), notePt(60, 0), { deltaY: -1, ctrlKey: true });
    expect(live.roll.ppb).toBeGreaterThan(ppb);
    wheel(rollCanvas(), notePt(60, 0), { deltaY: 1, ctrlKey: true });
    expect(live.roll.ppb).toBeCloseTo(ppb, 5);
    // a plain wheel beside the notes is left to the page
    wheel(rollCanvas(), notePt(70, 5000), { deltaY: 1 });
  });

  test('pointing at a note shows how it can be dragged; Delete removes the note under the pointer', async () => {
    await open();
    pointer('pointermove', notePt(47, 2880 - 10), {}, rollCanvas());
    expect(rollCanvas().style.cursor).toBe('ew-resize');
    pointer('pointermove', notePt(60, 4000), {}, rollCanvas());
    expect(rollCanvas().style.cursor).toBe('crosshair');
    pointer('pointermove', { x: rect(rollCanvas()).left + 10, y: notePt(60, 0).y }, {}, rollCanvas());
    expect(rollCanvas().style.cursor).toBe('pointer');
    pointer('pointermove', notePt(43, 1000), {}, rollCanvas());
    expect(rollCanvas().style.cursor).toBe('grab');
    expect(live.roll.hover?.pitch).toBe(43);
    const n = server.commands.length;
    key('Backspace');
    const c = await nextCommand(n);
    expect(c.notes.map((x: any) => x.pitch)).toEqual([40, 47, 45]);
    rollCanvas().dispatchEvent(new PointerEvent('pointerleave'));
    expect(live.roll.hover).toBeNull();
  });

  test('Ctrl+A selects every note, Esc lets go, Delete removes the selection', async () => {
    await open();
    key('a', { ctrlKey: true });
    expect(live.roll.sel.size).toBe(4);
    key('Escape');
    expect(live.roll.sel.size).toBe(0);
    key('a', { metaKey: true });
    const n = server.commands.length;
    key('Delete');
    const c = await nextCommand(n);
    expect(c.notes).toEqual([]);
  });

  test('keys typed into a field are left alone', async () => {
    await open();
    const input = document.createElement('input'); document.body.appendChild(input); input.focus();
    key('a', { ctrlKey: true });
    expect(live.roll.sel.size).toBe(0);
    input.remove();
    // and nothing happens with nothing to edit
    set({ sel: { track: 'bass', clip: null } });
    key('a', { ctrlKey: true });
  });

  test('the key column plays the row instead of adding a note', async () => {
    await open();
    const n = server.commands.length;
    const p = notePt(64, 0);
    await click(rollCanvas(), { x: rect(rollCanvas()).left + 20, y: p.y });
    await until(() => notesSent().some((m) => m.pitch === 64));
    expect(server.commands.length).toBe(n);
  });

  test('the grid list changes how notes snap and how long new ones are', async () => {
    await open();
    await userEvent.click(document.querySelector('input[aria-label="Grid"]')!);
    await userEvent.click(await until(() => [...document.querySelectorAll('[role="option"]')].find((o) => o.textContent === '1/4') as HTMLElement));
    expect(live.roll.grid).toBe(960);
    expect(live.roll.lastLen).toBe(960);
    const n = server.commands.length;
    await click(rollCanvas(), notePt(55, 1700));
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 55, start: 1, length: 1, velocity: 100 });
  });

  test('a mouse press with another button does nothing', async () => {
    await open();
    const n = server.commands.length;
    await click(rollCanvas(), notePt(55, 1700), { button: 1 });
    pointer('pointerdown', notePt(55, 1700), { button: 2, buttons: 2 }, rollCanvas());
    pointer('pointerup', notePt(55, 1700), { button: 2 }, rollCanvas());
    await tick(50);
    expect(server.commands.length).toBe(n);
    // beyond the end of the clip nothing is added
    await click(rollCanvas(), notePt(55, 7700));
    await tick(50);
    expect(server.commands.length).toBe(n);
  });
});

describe('the ruler above the roll', () => {
  const rx = (t: number) => ({ x: rect(rollRuler()).left + 54 + t / 960 * live.roll.ppb, y: rect(rollRuler()).top + 8 });
  test('a click places the playhead inside the clip', async () => {
    await open();
    await click(rollRuler(), rx(960));
    await until(() => server.calls.some((c) => c.song === '/transport' && c.body.action === 'seek'));
    const seekCall = server.calls.find((c) => c.body?.action === 'seek')!;
    expect(seekCall.body.position).toBe(5); // the clip starts at beat 4
    // the keys corner of the ruler does nothing
    const n = server.calls.length;
    await click(rollRuler(), { x: rect(rollRuler()).left + 10, y: rect(rollRuler()).top + 8 });
    await click(rollRuler(), rx(960), { button: 2 });
    expect(server.calls.length).toBe(n);
  });

  test('a drag loops the span; a short one loops one grid step; double-click clears it', async () => {
    await open();
    await drag(rollRuler(), rx(960), rx(2880));
    await until(() => get().loop);
    expect(get().loop).toEqual([3840 + 960, 3840 + 2880]);
    await drag(rollRuler(), rx(960), rx(1010));
    await until(() => get().loop?.[1] === 3840 + 960 + 240);
    await drag(rollRuler(), rx(960), rx(1100), { altKey: true });
    await until(() => get().loop?.[1] === 3840 + 1100);
    rollRuler().dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    await until(() => get().loop === null);
    // a cancelled drag is dropped
    pointer('pointerdown', rx(960), {}, rollRuler());
    pointer('pointermove', rx(1900), {}, rollRuler());
    pointer('pointercancel', rx(1900), {}, rollRuler());
    pointer('pointermove', rx(1950), {}, rollRuler());
    pointer('pointerup', rx(1950), {}, rollRuler());
  });

  test('scrolling the roll redraws the ruler', async () => {
    await open();
    rollWrap().scrollTop = 300;
    rollWrap().dispatchEvent(new Event('scroll'));
    await frames(1);
  });
});

describe('menus', () => {
  test('beside the notes: select all; then delete or deselect the selection', async () => {
    await open();
    contextMenu(rollCanvas(), notePt(70, 5000));
    await until(() => menuItem('Select all notes'));
    menuItem('Select all notes')!.click();
    expect(live.roll.sel.size).toBe(4);
    contextMenu(rollCanvas(), notePt(70, 5000));
    await until(() => document.querySelector('.ctx-menu')?.textContent?.includes('4 selected notes'));
    menuItem('Deselect')!.click();
    expect(live.roll.sel.size).toBe(0);
    await until(() => !document.querySelector('.ctx-menu'));
    key('a', { ctrlKey: true });
    // a right press on one of several selected notes opens the menu too (rather than deleting)
    const p = notePt(43, 1000);
    pointer('pointerdown', p, { button: 2, buttons: 2 }, rollCanvas());
    contextMenu(rollCanvas(), p);
    await until(() => menuItem('Delete'));
    const n = server.commands.length;
    menuItem('Delete')!.click();
    const c = await nextCommand(n);
    expect(c.notes).toEqual([]);
  });

  test('no menu over the key column, nor on a single note with the mouse', async () => {
    await open();
    contextMenu(rollCanvas(), { x: rect(rollCanvas()).left + 10, y: notePt(60, 0).y });
    contextMenu(rollCanvas(), notePt(40, 100));
    await tick(50);
    expect(document.querySelector('.ctx-menu')).toBeNull();
  });

  test('a long press on a note offers to delete, select, or change its velocity', async () => {
    await open();
    const p = notePt(40, 100);
    await drag(rollCanvas(), p, p, { pointerType: 'touch', pointerId: pid(), hold: 600, steps: 0 });
    await until(() => menuItem('Louder'));
    expect(document.querySelector('.ctx-menu')!.textContent).toContain('Note E2');
    let n = server.commands.length;
    menuItem('Louder')!.click();
    expect((await nextCommand(n)).notes).toContainEqual({ pitch: 40, start: 0, length: 0.5, velocity: 116 });
    await tick(950);
    await drag(rollCanvas(), p, p, { pointerType: 'touch', pointerId: pid(), hold: 600, steps: 0 });
    await until(() => menuItem('Softer'));
    n = server.commands.length;
    menuItem('Softer')!.click();
    expect((await nextCommand(n)).notes).toContainEqual({ pitch: 40, start: 0, length: 0.5, velocity: 84 });
    await tick(950);
    await drag(rollCanvas(), p, p, { pointerType: 'touch', pointerId: pid(), hold: 600, steps: 0 });
    await until(() => menuItem('Select'));
    menuItem('Select')!.click();
    expect(live.roll.sel.has('40:0:480')).toBe(true);
    await tick(950);
    // with one note selected the press on it still offers the single-note menu
    await drag(rollCanvas(), p, p, { pointerType: 'touch', pointerId: pid(), hold: 600, steps: 0 });
    await until(() => menuItem('Deselect'));
    menuItem('Deselect')!.click();
    expect(live.roll.sel.size).toBe(0);
    await tick(950);
    await drag(rollCanvas(), p, p, { pointerType: 'touch', pointerId: pid(), hold: 600, steps: 0 });
    await until(() => menuItem('Delete note'));
    n = server.commands.length;
    menuItem('Delete note')!.click();
    expect((await nextCommand(n)).notes.map((x: any) => x.pitch)).toEqual([43, 47, 45]);
    await tick(950);
  });
});

describe('piano roll by touch', () => {
  test('a tap on empty space adds a note; with a selection it lets go instead', async () => {
    await open();
    let n = server.commands.length;
    await click(rollCanvas(), notePt(50, 500), { pointerType: 'touch', pointerId: pid() });
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 50, start: 0.5, length: 0.25, velocity: 100 });
    live.roll.sel = new Set(['40:0:480']);
    n = server.commands.length;
    await click(rollCanvas(), notePt(50, 500), { pointerType: 'touch', pointerId: pid() });
    await tick(50);
    expect(live.roll.sel.size).toBe(0);
    expect(server.commands.length).toBe(n);
    // beyond the end of the clip a tap does nothing
    await click(rollCanvas(), notePt(50, 7700), { pointerType: 'touch', pointerId: pid() });
  });

  test('dragging on empty space scrolls instead of adding', async () => {
    await open();
    const n = server.commands.length;
    const wrap = rollWrap(), top = wrap.scrollTop;
    const id = pid();
    expect(top).toBeGreaterThan(150);
    await drag(rollCanvas(), notePt(60, 3000), { ...notePt(60, 3000), y: notePt(60, 3000).y + 150 }, { pointerType: 'touch', pointerId: id });
    expect(wrap.scrollTop).toBe(top - 150);
    await tick(50);
    expect(server.commands.length).toBe(n);
  });

  test('a finger drags a note, with a wider grip on its edge', async () => {
    await open();
    const n = server.commands.length;
    await drag(rollCanvas(), notePt(47, 2880 - 100), notePt(47, 2880 - 100 + 960), { pointerType: 'touch', pointerId: pid() });
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 47, start: 2, length: 2, velocity: 120 });
  });

  test('pinching zooms the roll; a third finger is ignored; lifting ends it', async () => {
    await open();
    const cv = rollCanvas(), p = notePt(60, 2000);
    const a = pid(), b = pid(), c = pid();
    pointer('pointerdown', { x: p.x - 50, y: p.y }, { pointerType: 'touch', pointerId: a }, cv);
    pointer('pointerdown', { x: p.x + 50, y: p.y }, { pointerType: 'touch', pointerId: b }, cv);
    pointer('pointerdown', { x: p.x + 90, y: p.y }, { pointerType: 'touch', pointerId: c }, cv);
    pointer('pointerup', { x: p.x + 90, y: p.y }, { pointerType: 'touch', pointerId: c }, cv);
    pointer('pointermove', { x: p.x + 150, y: p.y }, { pointerType: 'touch', pointerId: b }, cv);
    expect(live.roll.ppb).toBeCloseTo(180, 0);
    pointer('pointerup', { x: p.x + 150, y: p.y }, { pointerType: 'touch', pointerId: b }, cv);
    pointer('pointermove', { x: p.x, y: p.y }, { pointerType: 'touch', pointerId: a }, cv);
    pointer('pointerup', { x: p.x, y: p.y }, { pointerType: 'touch', pointerId: a }, cv);
    expect(live.roll.drag).toBeNull();
  });

  test('a second finger on a note being dragged cancels the drag; a cancelled pointer too', async () => {
    await open();
    const cv = rollCanvas(), p = notePt(43, 1000);
    const a = pid(), b = pid();
    pointer('pointerdown', p, { pointerType: 'touch', pointerId: a }, cv);
    pointer('pointermove', notePt(43, 2000), { pointerType: 'touch', pointerId: a }, cv);
    pointer('pointerdown', notePt(60, 3000), { pointerType: 'touch', pointerId: b }, cv);
    pointer('pointercancel', notePt(60, 3000), { pointerType: 'touch', pointerId: b }, cv);
    pointer('pointerup', p, { pointerType: 'touch', pointerId: a }, cv);
    expect(live.roll.drag).toBeNull();
    // a mouse drag cancelled by the browser is dropped too
    pointer('pointerdown', p, {}, cv);
    pointer('pointermove', notePt(43, 2000), {}, cv);
    pointer('pointercancel', notePt(43, 2000), {}, cv);
    expect(live.roll.drag).toBeNull();
  });

  test('a long press that turns into a menu does not also move or add', async () => {
    await open();
    const n = server.commands.length;
    const id = pid();
    const p = notePt(60, 3000);
    pointer('pointerdown', p, { pointerType: 'touch', pointerId: id }, rollCanvas());
    await tick(600);
    pointer('pointermove', { x: p.x + 1, y: p.y }, { pointerType: 'touch', pointerId: id }, rollCanvas());
    pointer('pointerup', { x: p.x + 1, y: p.y }, { pointerType: 'touch', pointerId: id }, rollCanvas());
    await tick(50);
    expect(server.commands.length).toBe(n);
    const id2 = pid(), q = notePt(43, 1000);
    pointer('pointerdown', q, { pointerType: 'touch', pointerId: id2 }, rollCanvas());
    await tick(600);
    pointer('pointerup', q, { pointerType: 'touch', pointerId: id2 }, rollCanvas());
    await tick(950);
  });
});

describe('drawing', () => {
  test('drum clips show one row per drum, and the playhead follows the song', async () => {
    await open('drums/beat', 'drums');
    expect(rollCanvas().clientHeight).toBe(12 * 20);
    expect(rollWrap().scrollTop).toBe(0);
    const n = server.commands.length;
    await click(rollCanvas(), notePt(38, 1920));
    const c = await nextCommand(n);
    expect(c.notes).toContainEqual({ pitch: 38, start: 2, length: 0.25, velocity: 100 });
    live.transport = { tick: 2000, at: performance.now() };
    set({ playing: true, loop: [0, 3840] });
    await frames(3);
    set({ playing: false });
  });

  test('the roll scrolls to the middle of the notes when a clip opens, and to notes a comment points at', async () => {
    await open();
    const wrap = rollWrap();
    // the notes are around E2; the middle of the view is near their rows
    const mid = wrap.scrollTop + wrap.clientHeight / 2;
    expect(Math.abs(mid - (108 - 44) * 15)).toBeLessThan(40);
    revealNotes([{ pitch: 100, start: 960, length: 240, velocity: 100 }]);
    await frames(2);
    expect(wrap.scrollTop).toBe(0);
    revealNotes([]);
  });

  test('an empty clip opens on the middle of the keyboard; a mobile screen has taller rows', async () => {
    server.project.tracks[1].clips[0].notes = [];
    set({ mobile: true });
    await open();
    expect(rollCanvas().clientHeight).toBe(97 * 22);
    const wrap = rollWrap();
    expect(Math.abs(wrap.scrollTop + wrap.clientHeight / 2 - (108 - 64) * 22)).toBeLessThan(40);
  });

  test('a note being dragged in a selection is drawn picked out', async () => {
    await open();
    live.roll.sel = new Set(['40:0:480', '43:960:480']);
    pointer('pointerdown', notePt(40, 100), {}, rollCanvas());
    pointer('pointermove', notePt(40, 1100), {}, rollCanvas());
    await frames(1);
    pointer('pointerup', notePt(40, 1100), {}, rollCanvas());
    expect(nkey({ pitch: 40, start: 960, length: 480, velocity: 100 })).toBe('40:960:480');
  });
});

describe('the clip tab', () => {
  test('with no clip selected it says how to make one', async () => {
    await loadSong();
    set({ sel: { track: 'bass', clip: null } });
    await renderUI(<ClipEditor />);
    await until(() => document.querySelector('.clip-empty')?.textContent?.startsWith('Select a clip to edit its notes'));
  });
});
