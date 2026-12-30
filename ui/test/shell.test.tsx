import { modals } from '@mantine/modals';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { userEvent } from 'vitest/browser';
import { spotlight } from '@mantine/spotlight';
import { Header } from '../src/components/Header';
import { History } from '../src/components/History';
import { Agents } from '../src/components/Agents';
import { CommentsDrawer, CommentsSide } from '../src/components/Comments';
import { CommentModal } from '../src/components/CommentModal';
import { MobileNav, Panels } from '../src/components/Panels';
import { Palette } from '../src/components/Palette';
import { openHelp } from '../src/components/Help';
import { useShortcuts } from '../src/shortcuts';
import * as A from '../src/state/actions';
import { get, live, runFrame, set } from '../src/state/store';
import { drag, key, loadSong, renderUI, tick, until } from './render';
import { PID, server, SONG } from './server';
import { FakeWorker } from './setup';

const btn = (label: string | RegExp, root: ParentNode = document) => until(() => [...root.querySelectorAll<HTMLElement>('button, [role="button"], [role="tab"], [role="option"]')]
  .find((b) => (typeof label === 'string' ? (b.getAttribute('aria-label') === label || b.textContent?.trim() === label) : label.test(b.getAttribute('aria-label') || b.textContent || ''))));
const notes = () => [...document.querySelectorAll('.mantine-Notification-root')].map((n) => n.textContent || '');
const lastTransport = () => [...server.calls].reverse().find((c) => c.song === '/transport')?.body;
function Shortcuts() { useShortcuts(); return null; }

describe('header', () => {
  beforeEach(async () => { await loadSong({ socket: true }); });

  test('transport buttons', async () => {
    await renderUI(<Header mobile={false} />);
    (await btn('Play')).click(); await until(() => lastTransport()?.action === 'play');
    (await btn('Stop')).click(); await until(() => lastTransport()?.action === 'stop');
    set({ playing: true, view: { ppb: 22, scrollX: 300, free: true } });
    (await btn('Pause')).click(); await until(() => lastTransport()?.action === 'stop');
    // no back-to-start button: Home does it
    expect(document.querySelector('[aria-label="Back to the start"]')).toBeNull();
    (await btn('Loop')).click(); await until(() => get().loop);
    set({ sel: { track: null, clip: null } });
    (await btn('Record')).click(); await until(() => notes().some((t) => t.includes('Select a track to record onto')));
    // editing and tools live in the "More" menu
    const more = async (item: string) => { (await btn('More')).click(); (await btn(new RegExp('^' + item))).click(); };
    await more('Undo'); await until(() => server.calls.some((c) => c.song === '/undo'));
    set({ canRedo: true }); await more('Redo'); await until(() => server.calls.some((c) => c.song === '/redo'));
    // exported here: rendered by the engine in a worker, not on the server
    await more('Export to WAV'); await until(() => FakeWorker.all.length === 1);
    await more('Gestures & shortcuts'); await until(() => document.body.textContent!.includes('Press & hold'));
    modals.closeAll(); await until(() => !document.querySelector('.mantine-Modal-content'));
    // live audio is a switch in the headphones popover
    await until(() => get().audioOn); // Play turned live audio on
    (await btn('Listening')).click();
    const sw = await until(() => document.querySelector<HTMLInputElement>('input[type="checkbox"][role="switch"], .mantine-Switch-input'));
    expect(sw.checked).toBe(true);
    sw.click(); await until(() => !get().audioOn);
    sw.click(); await until(() => get().audioOn);
    expect(document.querySelector('.monitor')).not.toBeNull();
  });

  test('the display follows the playhead and edits tempo and length', async () => {
    await renderUI(<Header mobile={false} />);
    live.transport = { tick: 960 * 4 * 2 + 960 + 240, at: performance.now() };
    runFrame(performance.now()); // the app's frame loop runs only under <App/>
    expect(document.querySelector('.lcd-big')!.textContent).toBe('3.2.2');
    expect(document.querySelector('.lcd-small')!.textContent).toBe('00:04.6');
    // click BPM, type, Enter
    // the cells are re-created when they switch to a field and back: look them up each time
    const cell = (i: number) => document.querySelectorAll<HTMLElement>('.lcd-btn')[i];
    await drag(cell(0), { x: 10, y: 10 }, { x: 10, y: 10 }, { steps: 0 });
    const input = await until(() => document.querySelector<HTMLInputElement>('.lcd-input'));
    await userEvent.fill(input, '96'); key('Enter', {}, input);
    await until(() => server.lastCommand()?.tempo === 96);
    // Escape cancels
    await drag(cell(0), { x: 10, y: 10 }, { x: 10, y: 10 }, { steps: 0 });
    const i2 = await until(() => document.querySelector<HTMLInputElement>('.lcd-input'));
    await userEvent.fill(i2, '50'); key('Escape', {}, i2);
    await until(() => !document.querySelector('.lcd-input'));
    // dragging up raises the length
    const r = cell(1).getBoundingClientRect();
    await drag(cell(1), { x: r.left + 5, y: r.top + 20 }, { x: r.left + 5, y: r.top - 20 });
    await until(() => server.lastCommand()?.length === '18b');
    // a value outside the range is clamped; an unchanged one sends nothing
    await drag(cell(0), { x: 10, y: 10 }, { x: 10, y: 10 }, { steps: 0 });
    const i3 = await until(() => document.querySelector<HTMLInputElement>('.lcd-input'));
    await userEvent.fill(i3, '9999'); i3.blur();
    await until(() => server.lastCommand()?.tempo === 400);
    const n = server.commands.length;
    await drag(cell(0), { x: 10, y: 10 }, { x: 10, y: 10 }, { steps: 0 });
    const i4 = await until(() => document.querySelector<HTMLInputElement>('.lcd-input'));
    await userEvent.fill(i4, '120'); i4.blur(); await tick(50);
    expect(server.commands.length).toBe(n);
    await drag(cell(0), { x: 10, y: 10 }, { x: 10, y: 12 }, { steps: 1 }); // too small to count as a drag: opens the field
    await until(() => document.querySelector('.lcd-input'));
  });

  test('the actions button opens the palette', async () => {
    await renderUI(<><Header mobile={false} /><Palette /></>);
    (await btn('More')).click(); (await btn(/^All actions/)).click();
    await until(() => document.querySelector('.mantine-Spotlight-content'));
  });

  test('phone header and its menu', async () => {
    server.comments.push({ id: 'c1', text: 'x', author: 'human', time: 1 });
    await A.fetchComments();
    await renderUI(<><Header mobile /><Palette /></>);
    expect(document.querySelector('.hdr-m')).not.toBeNull();
    (await btn('Menu')).click();
    await btn('Redo');
    (await btn(/Audio off/)).click(); await until(() => get().audioOn);
    (await btn(/Audio on/)).click(); await until(() => !get().audioOn);
    (await btn(/Comments/)).click(); await until(() => get().commentsOpen);
    (await btn('Menu')).click(); (await btn('All actions')).click(); await until(() => document.querySelector('.mantine-Spotlight-content')); spotlight.close();
    (await btn('Menu')).click(); (await btn('Export to WAV')).click(); await until(() => FakeWorker.all.length === 1);
    (await btn('Menu')).click(); (await btn(/Gestures/)).click(); await until(() => document.body.textContent!.includes('Press & hold'));
  });

  test('disconnected status', async () => {
    await renderUI(<Header mobile={false} />);
    set({ connected: false });
    await until(() => !document.querySelector('.conn.ok'));
  });
});

describe('panels', () => {
  beforeEach(async () => { await loadSong(); });
  test('desktop tabs switch views; Automation opens on the overview', async () => {
    await renderUI(<Panels />);
    for (const t of ['Devices', 'Clip', 'History', 'Agents', 'Mixer']) { (await btn(t)).click(); await tick(30); }
    set({ autoView: 'edit' });
    (await btn('Automation')).click();
    expect(get()).toMatchObject({ tab: 'auto', autoView: 'all' });
  });
  test('phone navigation', async () => {
    set({ mobile: true });
    await renderUI(<><Panels /><MobileNav /></>);
    (await btn('Mixer')).click(); expect(get()).toMatchObject({ tab: 'mixer', mobileView: 'panel' });
    (await btn('Devices')).click(); (await btn('Clip')).click();
    set({ autoView: 'edit' }); (await btn('Automation')).click(); expect(get().autoView).toBe('all');
    (await btn('More')).click(); (await until(() => [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((m) => m.textContent === 'History'))).click();
    expect(get().tab).toBe('history');
    (await btn('More')).click(); (await until(() => [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((m) => m.textContent === 'Agents'))).click();
    expect(get().tab).toBe('agents');
    (await btn('Arrange')).click(); expect(get().mobileView).toBe('arrange');
  });
});

describe('history and agents', () => {
  beforeEach(async () => { await loadSong(); });
  test('history lists changes and undoes them', async () => {
    await renderUI(<History />);
    await until(() => document.body.textContent!.includes('Set tempo'));
    expect(document.body.textContent).toContain('#7');
    (await btn('Undo my last change')).click(); await until(() => server.calls.filter((c) => c.song === '/undo').length === 1);
    (await btn('Undo latest change by anyone')).click(); await until(() => server.calls.filter((c) => c.song === '/undo').length === 2);
    expect(server.calls.filter((c) => c.song === '/undo')[1].body.all).toBe(true);
  });
  test('an empty history, and one that fails to load', async () => {
    server.history = []; server.canUndo = false; server.canRedo = true;
    const r = await renderUI(<History />);
    await until(() => document.body.textContent!.includes('No changes yet'));
    (await btn('Redo')).click(); await until(() => server.calls.some((c) => c.song === '/redo'));
    await r.unmount();
    server.failures[SONG + '/history'] = [500, 'history unavailable'];
    await renderUI(<History />);
    await until(() => document.body.textContent!.includes('history unavailable'));
  });
  test('agents page shows how to connect with the project token, its URLs and the API reference', async () => {
    await renderUI(<Agents />);
    await until(() => document.body.textContent!.includes('Authorization: Bearer agent-token-1'));
    expect(document.body.textContent).toContain(`/mcp/${PID}?actor=claude`);
    expect(document.body.textContent).toContain(`daw mcp --url ${location.origin} --project ${PID}`);
    expect(document.body.textContent).toContain(`${SONG}/tool/apply`);
    const ref = [...document.querySelectorAll('a')].find((x) => x.textContent === 'API reference')!;
    expect(ref.getAttribute('href')).toBe('/docs/api/'); expect(ref.target).toBe('_blank');
    expect(document.querySelectorAll('pre').length).toBe(3);
    const copy = document.querySelector<HTMLElement>('[aria-label="Copy"]')!;
    const write = vi.fn(async () => {}); Object.defineProperty(navigator, 'clipboard', { value: { writeText: write }, configurable: true });
    copy.click(); await until(() => write.mock.calls.length === 1);
  });
});

describe('comments', () => {
  beforeEach(async () => {
    server.comments = [
      { id: 'c1', text: 'too loud', author: 'human', time: Date.now() / 1000, revision: 3, target: { kind: 'clip', label: 'Clip “bass a”', track: 'bass', clip: 'bass/a' }, reaction: null },
      { id: 'c2', text: 'fixed', author: 'claude', time: 1_600_000_000, target: undefined, reaction: { reaction: 'cleared', by: 'claude', time: 1_600_000_100 }, reply: { text: 'Lowered the bass by 3 dB.', by: 'claude', time: 1_600_000_100 }, checkpoint: true, revision: 1 },
      { id: 'c3', text: 'looking', author: 'human', time: 1_600_000_000, reaction: { reaction: 'eyes', by: 'claude', time: 1_600_000_050 } },
      { id: 'c4', text: 'new vocal', author: 'human', time: 1_600_000_000, reaction: { reaction: 'eyes', by: 'pi', time: 1_600_000_051 }, reply: { by: 'pi', text: 'Which take?', time: 1_600_000_051 } },
    ];
    await loadSong(); await A.fetchComments();
  });
  test('the side column folds, lists comments with reactions, and links back', async () => {
    await renderUI(<CommentsSide />);
    (await btn(/Comments/)).click();
    await until(() => document.body.textContent!.includes('too loud'));
    expect(document.body.textContent).toContain('👀 claude');
    expect(document.body.textContent).toContain('Which take?');
    expect(document.body.textContent).toContain('Replied');
    expect(document.body.textContent).toContain('✓ claude');
    expect(document.body.textContent).toContain('sent');
    (await btn(/Clip “bass a”/)).click();
    await until(() => get().sel.clip === 'bass/a');
    (await btn(/Show where it was made/)).click();
    (await btn('Comment on the selection')).click();
    expect(get().composing).not.toBeNull();
    (await btn(/Comments/)).click(); expect(get().commentsOpen).toBe(false);
  });
  test('a reply is shown under its comment, and Revert puts the song back after asking', async () => {
    set({ commentsOpen: true });
    await renderUI(<CommentsSide />);
    await until(() => document.querySelector('.comment-reply'));
    const replies = [...document.querySelectorAll('.comment-reply')].map((el) => el.textContent);
    expect(replies).toEqual([expect.stringContaining('Which take?'), expect.stringContaining('Lowered the bass by 3 dB.')]);
    // only a comment with a checkpoint can be reverted
    expect([...document.querySelectorAll('button')].filter((b) => b.textContent === 'Revert').length).toBe(1);
    const dialogButton = (label: string) => until(() => [...document.querySelectorAll<HTMLElement>('.mantine-Modal-content button')].find((b) => b.textContent === label));
    (await btn('Revert')).click();
    (await dialogButton('Cancel')).click();
    await until(() => !document.querySelector('.mantine-Modal-content'));
    expect(server.songCalls('/comments/c2/revert').length).toBe(0);
    (await btn('Revert')).click();
    expect((await until(() => document.querySelector('.mantine-Modal-content')))!.textContent).toContain('taken back');
    const revision = get().project!.revision;
    (await dialogButton('Revert')).click();
    await until(() => server.songCalls('/comments/c2/revert').length === 1 && get().project!.revision > revision);
    await until(() => document.body.textContent!.includes('Reverted by human'));
    expect(await btn('Revert again')).toBeTruthy();
    // a comment that cannot be reverted says why
    server.comments[1].checkpoint = false;
    (await btn('Revert again')).click(); (await dialogButton('Revert')).click();
    await until(() => document.body.textContent!.includes('no checkpoint'));
  });
  test('an empty list', async () => {
    set({ comments: [], commentsOpen: true });
    await renderUI(<CommentsSide />);
    await until(() => document.body.textContent!.includes('No comments yet'));
  });
  test('the phone drawer closes after following a link', async () => {
    set({ commentsOpen: true });
    await renderUI(<CommentsDrawer />);
    (await btn(/Clip “bass a”/)).click();
    await until(() => !get().commentsOpen);
    set({ commentsOpen: true });
    (await btn('Comment on the selection')).click();
    await until(() => !get().commentsOpen && get().composing);
  });
});

describe('comment dialog', () => {
  beforeEach(async () => { await loadSong(); });
  const open = () => A.openComment({ kind: 'track', label: 'Track “Bass”', track: 'bass' });
  test('sends to the webhook already set', async () => {
    await renderUI(<CommentModal />);
    open();
    const ta = await until(() => document.querySelector<HTMLTextAreaElement>('.mantine-Modal-content textarea'));
    await until(() => document.body.textContent!.includes('hooks.example.com'));
    await userEvent.fill(ta, 'needs more cowbell');
    key('Enter', { ctrlKey: true }, ta);
    await until(() => server.comments.length === 1);
    expect(server.comments[0]).toMatchObject({ text: 'needs more cowbell', target: { kind: 'track', track: 'bass' } });
    await until(() => !get().composing);
  });
  test('asks for a webhook when none is set, and keeps the text on failure', async () => {
    server.webhook = null;
    await renderUI(<CommentModal />);
    open();
    const ta = await until(() => document.querySelector<HTMLTextAreaElement>('.mantine-Modal-content textarea'));
    await until(() => document.body.textContent!.includes('No webhook is set yet'));
    await userEvent.fill(ta, 'hello');
    (await btn('Send')).click();
    await until(() => document.body.textContent!.includes('Enter the webhook address'));
    await userEvent.fill(document.querySelector<HTMLInputElement>('.mantine-Modal-content input[type="url"]')!, 'https://hook.test/x');
    server.failures[SONG + '/comments'] = [502, 'webhook unreachable'];
    (await btn('Send')).click();
    await until(() => document.body.textContent!.includes('webhook unreachable'));
    expect(server.webhook).toBe('https://hook.test/x');
    expect(ta.value).toBe('hello');
    (await btn('Change…')).click();
    (await btn('Send')).click();
    await until(() => server.comments.length === 1);
  });
  test('cancel, and a webhook that cannot be read', async () => {
    server.failures[SONG + '/webhook'] = [500, 'cannot read hook'];
    await renderUI(<CommentModal />);
    open();
    await until(() => document.body.textContent!.includes('cannot read hook'));
    (await btn('Cancel')).click();
    await until(() => !get().composing);
    set({ mobile: true }); open();
    await until(() => document.querySelector('.mantine-Modal-content'));
  });
});

describe('palette', () => {
  beforeEach(async () => { await loadSong(); });
  const run = async (q: string) => {
    spotlight.open();
    const input = await until(() => document.querySelector<HTMLInputElement>('.mantine-Spotlight-content input'));
    await userEvent.fill(input, q); await tick(30);
    key('Enter', {}, input); await tick(30);
  };
  test('runs actions by name', async () => {
    await renderUI(<Palette />);
    await run('toggle loop'); await until(() => get().loop);
    await run('add drum track'); await until(() => server.lastCommand()?.instrument === 'drums');
    await run('synth track saw bass'); await until(() => server.lastCommand()?.preset === 'saw_bass');
    set({ sel: { track: 'bass', clip: null } });
    await run('add eq to bass'); await until(() => server.lastCommand()?.cmd === 'add_device');
    expect(get().tab).toBe('devices');
    await run('show mixer'); expect(get().tab).toBe('mixer');
    await run('show all automation'); expect(get()).toMatchObject({ tab: 'auto', autoView: 'all' });
    await run('show comments'); expect(get().commentsOpen).toBe(true);
    await run('hide comments'); expect(get().commentsOpen).toBe(false);
    await run('panic'); await until(() => lastTransport()?.action === 'panic');
    await run('zoom to fit');
    await run('play / stop'); await until(() => lastTransport()?.action === 'play');
  });
  test('clip actions appear with a selected clip', async () => {
    await renderUI(<Palette />);
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    await run('loop selected clip content'); await until(() => server.lastCommand()?.loop === '1b');
    await run('transpose +12'); await until(() => server.lastCommand()?.transpose === 12);
    await run('transpose -12'); await until(() => server.lastCommand()?.transpose === -12);
    await run('quantize'); await until(() => server.lastCommand()?.quantize === '1/16');
    await run('mute selected clip'); await until(() => server.lastCommand()?.muted === true);
    await run('copy selected clip'); expect(get().clipboard).not.toBeNull();
    await run('paste clip'); await until(() => server.lastCommand()?.cmd === 'paste_clip');
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    await run('delete selected clip'); await until(() => server.lastCommand()?.cmd === 'remove_clip');
  });
  test('a JSON command is applied as one step; bad JSON is reported', async () => {
    await renderUI(<Palette />);
    await run('{"cmd":"set_project","tempo":90}'); await until(() => server.lastCommand()?.tempo === 90);
    await run('[{"cmd":"a"},{"cmd":"b"}]'); await until(() => server.lastCommand()?.cmd === 'b');
    await run('{nope'); await until(() => notes().some((t) => t.includes('Not valid JSON')));
  });
  test('looped clip, recording, and no match', async () => {
    await renderUI(<Palette />);
    server.project.tracks[1].clips[0].loop_length = 960; await A.fetchProject();
    set({ sel: { track: 'bass', clip: 'bass/a' }, recording: true, playing: true, commentsOpen: true });
    await run('stop looping'); await until(() => server.lastCommand()?.loop === null);
    spotlight.open();
    const input = await until(() => document.querySelector<HTMLInputElement>('.mantine-Spotlight-content input'));
    await userEvent.fill(input, 'zzzz nothing');
    await until(() => document.body.textContent!.includes('No matching action'));
    spotlight.close();
  });
});

describe('help and shortcuts', () => {
  beforeEach(async () => { await loadSong({ socket: true }); });
  test('help lists the sections', async () => {
    await renderUI(<div />);
    openHelp();
    await until(() => document.body.textContent!.includes('Piano roll'));
    for (const s of ['Transport', 'Editing', 'Arrangement', 'Controls', 'Touch']) expect(document.body.textContent).toContain(s);
  });
  test('keyboard shortcuts', async () => {
    await renderUI(<Shortcuts />);
    key(' '); await until(() => lastTransport()?.action === 'play');
    key('z', { ctrlKey: true }); await until(() => server.calls.some((c) => c.song === '/undo'));
    key('z', { ctrlKey: true, shiftKey: true }); await until(() => server.calls.some((c) => c.song === '/redo'));
    key('y', { metaKey: true }); await until(() => server.calls.filter((c) => c.song === '/redo').length === 2);
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    key('d', { ctrlKey: true }); await until(() => server.lastCommand()?.cmd === 'duplicate_clip');
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    key('c', { ctrlKey: true }); expect(get().clipboard!.clip.id).toBe('bass/a');
    key('v', { ctrlKey: true }); await until(() => server.lastCommand()?.cmd === 'paste_clip');
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    key('x', { ctrlKey: true }); await until(() => server.lastCommand()?.cmd === 'remove_clip');
    key('k', { ctrlKey: true }); // left to the palette
    set({ sel: { track: 'bass', clip: 'bass/a' } });
    key('0'); await until(() => server.lastCommand()?.cmd === 'set_clip');
    live.transport = { tick: 5000, at: 0 };
    key('s'); await until(() => server.lastCommand()?.cmd === 'split_clip');
    key('Delete'); await until(() => server.lastCommand()?.cmd === 'remove_clip' && server.commands.filter((c) => c.cmd === 'remove_clip').length === 2);
    set({ view: { ppb: 22, scrollX: 500, free: true } });
    key('Home'); expect(get().view.scrollX).toBe(0);
    set({ sel: { track: null, clip: null } });
    key('r'); await until(() => notes().some((t) => t.includes('Select a track to record onto')));
    key('?'); await until(() => document.body.textContent!.includes('Gestures & shortcuts'));
    // with a dialog open, keys are left alone
    const n = server.calls.length; key(' '); await tick(30);
    expect(server.calls.length).toBe(n);
  });
  test('typing in a field is not a shortcut; Shift is tracked; Delete defers to the piano roll', async () => {
    await renderUI(<><Shortcuts /><input id="f" /></>);
    const f = document.getElementById('f')!; f.focus();
    const n = server.calls.length; key(' ', {}, f); await tick(20); expect(server.calls.length).toBe(n);
    f.blur();
    window.dispatchEvent(new KeyboardEvent('keyup', { key: 'Shift', shiftKey: false })); expect(live.shift).toBe(false);
    key('Shift', { shiftKey: true }); expect(live.shift).toBe(true);
    window.dispatchEvent(new Event('blur')); expect(live.shift).toBe(false);
    set({ sel: { track: 'bass', clip: 'bass/a' }, tab: 'roll' }); live.roll.sel = new Set(['x']);
    const c = server.commands.length; key('Delete'); await tick(30); expect(server.commands.length).toBe(c);
    const ce = document.createElement('div'); ce.contentEditable = 'true'; document.body.appendChild(ce); ce.focus();
    key(' ', {}, ce); await tick(20); ce.remove();
  });
});
