import { beforeEach, expect, test } from 'vitest';
import { Editor } from '../src/components/editor/Editor';
import { audioOn, fetchProject, showComment, setMonitorVolume } from '../src/state/actions';
import { get, live, runFrame } from '../src/state/store';
import { PPQ } from '../src/lib/util';
import { PID, server, SONG } from './server';
import { FakeAudioContext, FakeWorker } from './setup';
import { at, drag, key, pointer, rect, renderUI, tick, until } from './render';

// Keep real AudioBuffers, but drive the scheduling clock ourselves.
class Clock extends FakeAudioContext {
  createBufferSource() { return { connect() {}, start() {}, stop() {} }; }
  createGain() {
    const gain = super.createGain();
    Object.assign(gain, { context: this });
    Object.assign(gain.gain, { setValueAtTime() {}, linearRampToValueAtTime() {}, cancelScheduledValues() {} });
    return gain;
  }
}
const button = (label: string) => until(() => [...document.querySelectorAll('button')].find(el =>
  el.getAttribute('aria-label') === label || el.textContent?.trim() === label));
const press = async (label: string) => { (await button(label)).click(); await tick(); };
const mix = () => get().mix!;
const state = () => mix().state.getState();
const wave = () => document.querySelector<HTMLCanvasElement>('.mix-wave')!;
const atBeat = (beat: number) => at(wave(), beat / 32 * rect(wave()).width, 75);
const select = async (a: number, b: number) => drag(wave(), atBeat(a), atBeat(b));
const previews = (mode: string) => FakeWorker.monitorRequests().filter((r) => r?.mode === mode).map((body) => ({ body }));
const takes = () => [...document.querySelectorAll<HTMLButtonElement>('.mix-take')];
const change = (el: HTMLSelectElement, value: string) => { el.value = value; el.dispatchEvent(new Event('change', { bubbles: true })); };

beforeEach(async () => {
  (globalThis as any).AudioContext = Clock;
  await renderUI(<Editor pid={PID} />);
  await press('Full mix');
  await until(() => wave() && state().progress === null && state().agent);
  change(document.querySelector('.full-mix select')!, 'beat');
  await tick();
});

test('the waveform lets vertical swipes scroll without losing the horizontal touch selection', async () => {
  expect(getComputedStyle(wave()).touchAction).toBe('pan-y');
  const touch = { pointerType: 'touch' };
  await drag(wave(), atBeat(4), atBeat(8), touch);
  expect(state().slice).toEqual([4 * PPQ, 8 * PPQ]);
  // When the browser takes over a vertical pan it cancels the tentative drag.
  const start = atBeat(12), end = { x: start.x + 5, y: start.y - 20 };
  pointer('pointerdown', start, touch, wave());
  pointer('pointermove', end, touch, wave());
  pointer('pointercancel', end, touch, wave());
  await tick();
  expect(state().slice).toEqual([4 * PPQ, 8 * PPQ]);
});

test('drag, resize, zoom, exact slice comment and private playback survive a revision', async () => {
  const shared = { ...live.transport };
  pointer('pointermove', atBeat(2), {}, wave());
  pointer('pointerdown', atBeat(3), {}, wave());
  pointer('pointercancel', atBeat(3), {}, wave());
  await select(4, 9); await select(9, 8);
  expect(state().slice).toEqual([4 * PPQ, 8 * PPQ]);
  await press('Zoom to slice');
  expect(state().view).toEqual(state().slice);
  await press('Comment…');
  const composition = get().composing!;
  expect(composition.target).toMatchObject({ kind: 'range', from: 4, to: 8 });
  expect(composition.context).toMatchObject({ tab: 'mix', selection: { loop: [4, 8] } });
  expect(server.branches).toHaveLength(0);
  await press('Cancel');
  server.emit({ type: 'comment', comment: { ...composition, text: 'Change the decay', id: 'c1' } });
  await press('Clear selection'); await press('Slice comment: Change the decay');
  expect(state().slice).toEqual([4 * PPQ, 8 * PPQ]);
  await press('Zoom to slice'); await press('Loop'); await press('Play');
  await until(() => previews('pcm').length);
  await tick(30); // the worker's first block reaches the player
  FakeAudioContext.last!.currentTime += 1;
  runFrame(performance.now());
  expect(mix().position()).toBeGreaterThan(4 * PPQ);
  server.project.revision++; await fetchProject();
  expect(state().view).toEqual(state().slice);
  expect(state().playing && state().loop).toBe(true);
  expect(previews('peaks')).toHaveLength(1);
  await press('Pause'); await press('Fit song'); await press('Refresh waveform');
  expect(previews('peaks')).toHaveLength(2);
  await press('Arrangement'); expect(get().mix).toBeNull();
  await showComment({ ...composition, text: 'Change the decay', id: 'c1', author: 'A', time: 1 });
  expect(state().slice).toEqual([4 * PPQ, 8 * PPQ]);
  expect(server.songCalls('/transport')).toHaveLength(0);
  expect(live.transport).toEqual(shared);
});

test('Vary auto-loops; solo, multi-solo and local comparisons are private and cached', async () => {
  await audioOn(); expect(live.audio!.gain!.gain.value).toBe(0);
  await select(4, 8); await press('Vary…');
  await until(() => document.querySelector('.mix-source'));
  expect(state().playing && state().loop).toBe(true);
  expect([...document.querySelectorAll('.mix-source:enabled')].map(b => b.getAttribute('aria-label'))).toEqual(['Solo Drums', 'Solo Bass']);
  expect(document.querySelector('.mix-source:disabled')).toBeTruthy();
  await press('Solo Bass'); await press('Solo Drums'); runFrame(1);
  expect(previews('pcm').map(c => c.body.solo)).toEqual([[], ['bass'], ['bass', 'drums']]);
  await press('Clear'); expect(state().solo).toEqual([]);
  await press('Select active'); await press('Close Vary');
  expect(state().solo).toEqual([]); expect(state().playing).toBe(true);
  await press('Vary…'); await press('Solo Bass');
  change(document.querySelector('.mix-panel select')!, 'local');
  (document.querySelectorAll<HTMLInputElement>('.mix-panel input[type=checkbox]')[1]).click();
  await press('Generate locally');
  await until(() => takes().length === 4 && mix().wave(server.branches[0], 3));
  expect(server.branches[0].spec).toMatchObject({ tone: true, melody: true, count: 4, tracks: ['bass'], agent: false });
  const n = previews('pcm').length;
  takes()[0].click(); await until(() => state().heard);
  key('0'); await tick(); expect(state().picked).toBe(-1);
  key('3'); await until(() => state().heard);
  expect(previews('pcm')).toHaveLength(n);
  expect(server.commands).toHaveLength(0);
  await press('Apply variation 3'); await until(() => get().project!.revision === 8);
  const apply = server.calls.find(c => c.song?.endsWith('/apply'))!;
  expect(apply.body).toEqual({ take: 3, expected_revision: 7 });
  expect(server.branches).toHaveLength(0);
  expect(state().slice).toEqual([4 * PPQ, 8 * PPQ]);
  expect(previews('peaks')).toHaveLength(1);
  key('z', { ctrlKey: true }); await until(() => server.songCalls('/undo').length);
  setMonitorVolume(50); expect(live.audio!.gain!.gain.value).toBe(0);
  await press('Arrangement'); expect(live.audio!.gain!.gain.value).toBe(0.25);
  expect(server.songCalls('/transport')).toHaveLength(0);
  expect(server.songCalls('/render')).toHaveLength(0);
});

test('agent jobs finish out of order without moving an unrelated selection', async () => {
  for (const a of [0, 4]) {
    await select(a, a + 3); await press('Vary…'); await press('Solo Drums');
    const tone = document.querySelector<HTMLInputElement>('.mix-panel input[type=checkbox]')!;
    expect(tone.checked).toBe(false);
    expect((await button('Ask agent')).disabled).toBe(true);
    if (a === 0) {
      const field = document.querySelector<HTMLTextAreaElement>('.mix-panel textarea')!;
      expect(field.labels![0].textContent).toBe('Comment');
      const input = (value: string) => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, value);
        field.dispatchEvent(new Event('input', { bubbles: true }));
      };
      input('   '); await tick(); expect((await button('Ask agent')).disabled).toBe(true);
      input('Replace the kick with a new drum recording');
    } else tone.click();
    await tick(); await press('Ask agent');
  }
  await select(12, 14);
  expect(server.branches).toHaveLength(2);
  const [first, second] = server.branches;
  expect(first.spec).toMatchObject({ tone: false, melody: false, tracks: ['drums'], text: 'Replace the kick with a new drum recording', agent: true, count: 4 });
  expect(second.spec).toMatchObject({ tone: true, melody: false, text: '', agent: true });
  second.status = 'ready'; second.takes = [{ name: 'Glass', command: { variant: 1 } }];
  server.emit({ type: 'branches' }); await until(() => takes().length === 1);
  expect(state().slice).toEqual([12 * PPQ, 14 * PPQ]);
  first.status = 'failed'; first.error = 'Webhook unavailable';
  server.emit({ type: 'branches' }); await until(() => state().groups[0].error);
  document.querySelector<HTMLButtonElement>('.mix-fork-label')!.click();
  await press('Discard group'); await until(() => state().groups.length === 1);
  expect(server.branches[0].id).toBe(second.id);
  await press('Audition 1 · Glass'); await until(() => state().heard);
  server.failures[`${SONG}/branches/${second.id}/apply`] = [409, 'changed'];
  await press('Apply variation 1');
  expect(get().project!.revision).toBe(7);
  expect(state().groups).toHaveLength(1);
});

test('whole song streams on seek, stops on Home and does not change shared playback', async () => {
  server.emit({ type: 'transport', playing: true, tick: 20, meters: {} });
  await select(30, 30); key(' '); await until(() => previews('live').length);
  expect(previews('live')[0].body.from).toBe(30);
  key('l'); await tick(); key('Home'); await tick();
  expect(state().playing).toBe(false);
  await select(5, 9); key('Escape'); await tick();
  expect(state().slice).toBeNull();
  expect(get().playing).toBe(true);
  expect(server.songCalls('/transport')).toHaveLength(0);
});
