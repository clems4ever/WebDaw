// Mixer tab: one channel strip per track, each with a send slot for every bus, its output, pan,
// fader and meter, so the whole routing is visible at once. Gestures become the same commands
// agents use (set_track, set_send, remove_send); one gesture is one undo step.
import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { Button, NativeSelect, Text, UnstyledButton } from '@mantine/core';
import { IconPlus } from '@tabler/icons-react';
import type { AutoPoint, Track } from '../../lib/types';
import { clamp, PPQ, trackKind } from '../../lib/util';
import { useCtx } from '../../lib/menu';
import { autoItems } from '../../lib/menuItems';
import { askValue } from '../../lib/ui';
import { get, onFrame, useDaw } from '../../state/store';
import { addTrack, cmd, nowTick, selectTrack } from '../../state/actions';
import { engineTrack } from '../../state/engine';
import { laneValue } from '../auto/targets';
import { Meter } from '../Meter';
import { useDragControl } from './useDragControl';
import './mixer.css';

const LO = -60, HI = 6; // range of the faders and send slots, dB
const SEND_DEFAULT = -12;
const trim = (v: number, d: number) => String(+v.toFixed(d));
const dbText = (v: number) => (v > 0 ? '+' : '') + trim(v, 1);
const toNorm = (db: number) => clamp((db - LO) / (HI - LO), 0, 1);
const toDb = (n: number, fine: boolean) => { const s = fine ? 0.1 : 0.5; return clamp(Math.round((LO + n * (HI - LO)) / s) * s, LO, HI); };
const panText = (v: number) => (Math.abs(v) < 0.005 ? 'C' : (v < 0 ? 'L' : 'R') + Math.round(Math.abs(v) * 100));

// Automated volume and pan. A track's automation lane, when it has one, sets the control during
// playback, so the fader or pan slot shows the lane's value under the playhead and moves with
// it. Grabbing it still works: the change moves the whole lane up or down by the same amount,
// so a fade keeps its shape and the track simply gets louder or quieter.
const LANE_RANGE = { volume: [-70, 12], pan: [-1, 1] } as const;

/** The lane's value under the playhead, followed every frame (a re-render only when it moves by
 *  `step`); undefined when the control has no lane. */
function useAutomated(t: Track, target: 'volume' | 'pan', step: number): number | undefined {
  const pts = t.automation.find((l) => l.target === target)?.points;
  const read = (p: AutoPoint[]) => Math.round(laneValue(p, nowTick()) / step) * step;
  const [v, setV] = useState(() => (pts?.length ? read(pts) : 0));
  useEffect(() => {
    if (!pts?.length) return;
    const update = () => { const x = read(pts); setV((old) => (old === x ? old : x)); };
    update();
    return onFrame(update);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pts, step]);
  return pts?.length ? v : undefined;
}

/** Hear a fader or pan while it is dragged, before the change is saved: the engine adds these
 *  offsets to what the project's current revision sets (its value, or its lane's), so an
 *  automated track keeps its shape. The commit makes a new revision, which ends the preview. */
function preview(t: Track, volumeDb: number, pan: number) {
  const revision = get().project?.revision;
  if (revision !== undefined) engineTrack(t.id, revision, volumeDb, pan);
}

/** Commit a gesture, or take its preview back if the server refuses it. */
async function commitOrUndo(t: Track, commit: Promise<unknown> | undefined) {
  if (commit && !(await commit)) preview(t, 0, 0);
}

/** Move a whole lane by `delta` (clamped to the control's range). */
function shiftLane(t: Track, target: 'volume' | 'pan', delta: number) {
  const pts = t.automation.find((l) => l.target === target)?.points;
  if (!pts?.length || !delta) return;
  const [lo, hi] = LANE_RANGE[target];
  return cmd({ cmd: 'set_automation', track: t.id, target, points: pts.map((p) => ({ time: p.time / PPQ, value: +clamp(p.value + delta, lo, hi).toFixed(3), hold: !!p.hold })) });
}

// ------------------------------------------------------------------- routing
/** Would routing `from` into `to` loop back? True when `to` already feeds `from` (as the server checks). */
function wouldCycle(tracks: Track[], from: string, to: string) {
  const stack = [to], seen = new Set<string>();
  while (stack.length) {
    const id = stack.pop()!;
    if (id === from) return true;
    if (seen.has(id)) continue;
    seen.add(id);
    const t = tracks.find((x) => x.id === id); if (!t) continue;
    if (t.output) stack.push(t.output);
    for (const s of t.sends) stack.push(s.target);
  }
  return false;
}
/** What a bus or the master receives: tracks routed into it, and tracks sending to it. */
function feeders(tracks: Track[], t: Track) {
  const isBus = (id: string) => tracks.some((x) => x.id === id && x.kind === 'bus');
  const outs = tracks.filter((x) => x.kind !== 'master' && x.id !== t.id && (t.kind === 'master' ? !x.output || !isBus(x.output) : x.output === t.id));
  const sends: [Track, number][] = t.kind === 'master' ? [] : tracks.flatMap((x) => x.sends.filter((s) => s.target === t.id).map((s) => [x, s.gain_db] as [Track, number]));
  return { outs, sends };
}
type Feed = ReturnType<typeof feeders>;
function feedText(f: Feed) {
  const n = (k: number, w: string) => `${k} ${w}${k === 1 ? '' : 's'}`;
  return [f.outs.length ? n(f.outs.length, 'track') : '', f.sends.length ? n(f.sends.length, 'send') : ''].filter(Boolean).join(' · ') || 'nothing';
}
function feedTitle(t: Track, f: Feed) {
  const lines = [...f.outs.map((x) => `${x.name} (output)`), ...f.sends.map(([x, db]) => `${x.name} (send ${dbText(db)} dB)`)];
  return lines.length ? `${t.name} receives:\n${lines.join('\n')}` : `Nothing is routed into ${t.name} yet.`;
}

// ------------------------------------------------------------------ controls
/** A send slot: a bar in the bus's colour. Off at the far left; double-click turns it on or off. */
function SendSlot({ t, bus, hl }: { t: Track; bus: Track; hl: boolean }) {
  const cur = t.sends.find((s) => s.target === bus.id);
  const saved = cur ? cur.gain_db : null;
  const [local, setLocal] = useState<number | null | undefined>(undefined); // undefined: show the saved value
  const v = local === undefined ? saved : local;
  const ref = useRef<HTMLDivElement>(null);
  const ctl = useDragControl({
    axis: 'x', span: () => ref.current?.clientWidth || 100,
    get: () => (v === null ? 0 : toNorm(v)),
    set: (n, fine) => { const db = toDb(n, fine); setLocal(db <= LO ? null : db); },
    end: async () => {
      try {
        if (v === null) { if (cur) await cmd({ cmd: 'remove_send', track: t.id, target: bus.id }); }
        else if (!cur || cur.gain_db !== v) await cmd({ cmd: 'set_send', track: t.id, target: bus.id, gain_db: v });
      } finally { setLocal(undefined); }
    },
    reset: () => cmd(cur ? { cmd: 'remove_send', track: t.id, target: bus.id } : { cmd: 'set_send', track: t.id, target: bus.id, gain_db: SEND_DEFAULT }),
  });
  useCtx(ref, () => ({
    title: `Send ${t.name} → ${bus.name}`, value: v === null ? 'off' : dbText(v) + ' dB',
    target: { kind: 'param', label: `${t.name} · send to ${bus.name}, ${v === null ? 'off' : dbText(v) + ' dB'}`, track: t.id },
    items: [
      { label: 'Open automation', disabled: true, hint: 'n/a', title: 'Send levels are not automated; automate the volume of the bus instead', run: () => {} }, null,
      { label: 'Enter value…', run: async () => { const n = await askValue(`Send to ${bus.name}`, v ?? SEND_DEFAULT, LO, HI, 'dB'); if (n !== null) cmd({ cmd: 'set_send', track: t.id, target: bus.id, gain_db: n }); } },
      { label: 'Set to 0 dB', disabled: cur?.gain_db === 0, run: () => cmd({ cmd: 'set_send', track: t.id, target: bus.id, gain_db: 0 }) },
      { label: 'Turn off', disabled: !cur, run: () => cmd({ cmd: 'remove_send', track: t.id, target: bus.id }) },
    ],
  }));
  return (
    <div ref={ref} {...ctl} className={'snd' + (v !== null ? ' on' : '') + (hl && v !== null ? ' hl' : '')} data-bus={bus.id} data-c={'send:' + bus.id}
      style={{ '--bc': bus.color || 'var(--cyan)' } as CSSProperties} aria-label={`Send to ${bus.name}`} aria-valuetext={v === null ? 'off' : dbText(v) + ' dB'}
      title={`Send ${t.name} → ${bus.name} (after the fader)\nDrag sideways to set the level · all the way left turns it off · double-click turns it on or off · Shift for fine steps`}>
      <i style={{ width: (v === null ? 0 : toNorm(v) * 100).toFixed(1) + '%' }} /><b>{bus.name}</b><span>{v === null ? 'off' : dbText(v)}</span>
    </div>
  );
}

function PanSlot({ t }: { t: Track }) {
  const [local, setLocal] = useState<number | undefined>(undefined);
  const automated = useAutomated(t, 'pan', 0.01);
  const auto = automated !== undefined;
  const base = automated ?? (t.pan || 0);
  const v = local ?? base;
  const ref = useRef<HTMLDivElement>(null);
  const commit = (n: number, from = base) => (auto ? shiftLane(t, 'pan', n - from) : n !== (t.pan || 0) ? cmd({ cmd: 'set_track', track: t.id, pan: n }) : undefined);
  // where the gesture started: previews and the commit are both relative to it
  const start = useRef<number | undefined>(undefined);
  const ctl = useDragControl({
    axis: 'x', span: () => ref.current?.clientWidth || 100,
    get: () => (v + 1) / 2,
    set: (n) => {
      let p = Math.round((n * 2 - 1) * 100) / 100; if (Math.abs(p) < 0.03) p = 0;
      start.current ??= base;
      setLocal(p); preview(t, 0, p - start.current);
    },
    end: async () => {
      const from = start.current ?? base; start.current = undefined;
      try { if (v !== from) await commitOrUndo(t, commit(v, from)); } finally { setLocal(undefined); }
    },
    reset: () => { if (base) commit(0); },
    keyStep: 0.01,
  });
  useCtx(ref, () => ({
    title: `${t.name} · pan`, value: panText(v),
    target: { kind: 'param', label: `${t.name} · pan, ${panText(v)}`, track: t.id, params: { pan: v } },
    items: [...autoItems(t.id, 'pan'), null,
      { label: 'Enter value…', run: async () => { const n = await askValue('Pan', v, -1, 1); if (n !== null && n !== v) commit(n); } },
      { label: auto ? 'Centre here (moves the lane)' : 'Centre', disabled: !base, run: () => commit(0) }],
  }));
  return (
    <div ref={ref} {...ctl} className={'snd pan on' + (auto ? ' automated' : '')} data-c="pan" aria-label="Pan" aria-valuetext={panText(v)}
      title={'Pan · drag sideways · double-click to centre · Shift for fine steps' + (auto ? '\nAutomated: this follows the pan lane, and moving it moves the whole lane.' : '')}>
      <i style={{ left: (50 + Math.min(0, v) * 50).toFixed(1) + '%', width: (Math.abs(v) * 50).toFixed(1) + '%' }} /><b>Pan</b><span>{panText(v)}</span>
    </div>
  );
}

function Fader({ t, onValue }: { t: Track; onValue: (db: number) => void }) {
  const [local, setLocal] = useState<number | undefined>(undefined);
  const automated = useAutomated(t, 'volume', 0.1);
  const auto = automated !== undefined;
  const base = automated ?? t.volume_db;
  const v = local ?? base;
  const ref = useRef<HTMLDivElement>(null), rail = useRef<HTMLDivElement>(null);
  useEffect(() => { onValue(v); });
  const commit = (n: number, from = base) => (auto ? shiftLane(t, 'volume', n - from) : n !== t.volume_db ? cmd({ cmd: 'set_track', track: t.id, volume_db: n }) : undefined);
  // where the gesture started: previews and the commit are both relative to it
  const start = useRef<number | undefined>(undefined);
  const ctl = useDragControl({
    axis: 'y', span: () => rail.current?.clientHeight || 100,
    get: () => toNorm(v),
    set: (n, fine) => {
      const db = toDb(n, fine);
      start.current ??= base;
      setLocal(db); preview(t, db - start.current, 0);
    },
    end: async () => {
      const from = start.current ?? base; start.current = undefined;
      try { if (v !== from) await commitOrUndo(t, commit(v, from)); } finally { setLocal(undefined); }
    },
    reset: () => { if (base !== 0) commit(0); },
  });
  useCtx(ref, () => ({
    title: `${t.name} · volume`, value: dbText(v) + ' dB',
    target: { kind: 'param', label: `${t.name} · volume, ${dbText(v)} dB`, track: t.id, params: { volume: v } },
    items: [...autoItems(t.id, 'volume'), null,
      { label: 'Enter value…', run: async () => { const n = await askValue('Volume', v, LO, HI, 'dB'); if (n !== null && n !== v) commit(n); } },
      { label: auto ? '0 dB here (moves the lane)' : 'Reset to default', hint: '0 dB', disabled: base === 0, run: () => commit(0) }],
  }));
  return (
    <div ref={ref} {...ctl} className={'fd' + (auto ? ' automated' : '')} data-c="fader" aria-label="Volume" aria-valuetext={dbText(v) + ' dB'}
      title={'Volume · drag up or down · double-click for 0 dB · Shift for fine steps' + (auto ? '\nAutomated: the fader follows the volume lane, and moving it moves the whole lane up or down.' : '')}>
      <div className="rail" ref={rail}>
        <div className="zero" style={{ bottom: (toNorm(0) * 100).toFixed(1) + '%' }} />
        <div className="cap" style={{ bottom: (toNorm(v) * 100).toFixed(1) + '%' }} />
      </div>
    </div>
  );
}

// -------------------------------------------------------------------- strips
function Strip({ t, tracks, buses, sel, bus, onHover, sendsRef }: {
  t: Track; tracks: Track[]; buses: Track[]; sel: boolean; bus: string | null;
  onHover: (id: string | null) => void; sendsRef: (el: HTMLDivElement | null) => void;
}) {
  const master = t.kind === 'master';
  const kind = trackKind(t);
  const auto = t.automation.some((l) => l.target === 'volume');
  const [db, setDb] = useState(t.volume_db);
  const ref = useRef<HTMLDivElement>(null);
  const targets = buses.filter((b) => b.id !== t.id && !wouldCycle(tracks, t.id, b.id));
  const out = targets.some((b) => b.id === t.output) ? t.output! : '';
  const self = (b?: Track) => {
    const f = feeders(tracks, t);
    return (
      <div key={b?.id || 'master'} className={'snd self' + (bus && b && b.id === bus ? ' hl' : '')} data-bus={b?.id}
        style={b ? ({ '--bc': b.color || 'var(--cyan)' } as CSSProperties) : undefined} title={feedTitle(t, f)}>
        <b>◂ {feedText(f)}</b>
      </div>
    );
  };
  return (
    <div ref={ref} className={`strip k-${t.kind}` + (sel ? ' sel' : '')} data-track={t.id} style={{ '--tc': t.color || 'var(--faint)' } as CSSProperties}
      onClick={() => selectTrack(t.id)}
      onPointerEnter={t.kind === 'bus' ? () => onHover(t.id) : undefined}
      onPointerLeave={t.kind === 'bus' ? () => onHover(null) : undefined}>
      <div className="s-head"><div className="s-name" title={t.id}>{t.name}</div><div className="s-kind">{kind}</div></div>
      {/* one row per bus, in the same order on every strip, so a bus reads across the mixer as a row */}
      <div className="s-sends" ref={sendsRef}>
        {master ? self() : buses.map((b) => (b.id === t.id ? self(b)
          : wouldCycle(tracks, t.id, b.id)
            ? <div key={b.id} className="snd na" data-bus={b.id} title={`${b.name} already feeds ${t.name}; sending back would create a feedback loop.`}><b>{b.name}</b><span>–</span></div>
            : <SendSlot key={b.id} t={t} bus={b} hl={!!bus && b.id === bus} />))}
      </div>
      {master
        ? <div className="s-out fixed">Main out</div>
        : <NativeSelect size="xs" className={'s-out' + (bus && out === bus ? ' hl' : '')} title="Output: where this track goes after its fader"
            value={out} onClick={(e) => e.stopPropagation()}
            onChange={(e) => cmd({ cmd: 'set_track', track: t.id, output: e.currentTarget.value || null })}
            data={[{ value: '', label: '→ Master' }, ...targets.map((b) => ({ value: b.id, label: '→ ' + b.name }))]} />}
      <PanSlot t={t} />
      <div className="s-fader">
        <Fader t={t} onValue={setDb} />
        <div className="mwrap"><Meter id={t.id} style={{ position: 'absolute', inset: 0, height: '100%' }} /></div>
      </div>
      <div className="s-foot">
        <span className="s-db">{dbText(db)} dB{auto ? ' ●' : ''}</span>
        {!master && <>
          <UnstyledButton className={'mini m' + (t.mute ? ' on' : '')} title="Mute" onClick={(e) => { e.stopPropagation(); cmd({ cmd: 'set_track', track: t.id, mute: !t.mute }); }}>M</UnstyledButton>
          <UnstyledButton className={'mini s' + (t.solo ? ' on' : '')} title="Solo" onClick={(e) => { e.stopPropagation(); cmd({ cmd: 'set_track', track: t.id, solo: !t.solo }); }}>S</UnstyledButton>
        </>}
      </div>
    </div>
  );
}

export function Mixer() {
  const project = useDaw((s) => s.project);
  const selTrack = useDaw((s) => s.sel.track);
  const mobile = useDaw((s) => s.mobile);
  const [hoverBus, setHoverBus] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const sends = useRef(new Map<string, HTMLDivElement>());
  const sendScroll = useRef(0);
  const shown = useRef<string | null>(null);

  // a track picked in the arrangement comes into view here too
  useEffect(() => {
    if (!selTrack || shown.current === selTrack || !box.current) return;
    const s = box.current.querySelector<HTMLElement>(`.strip[data-track="${CSS.escape(selTrack)}"]`); if (!s) return;
    shown.current = selTrack;
    const r = s.getBoundingClientRect(), b = box.current.getBoundingClientRect();
    if (r.left < b.left) box.current.scrollLeft -= b.left - r.left + 10; else if (r.right > b.right) box.current.scrollLeft += r.right - b.right + 10;
  });
  // the send rows scroll together, so a bus stays on one line across the mixer
  useEffect(() => {
    const els = [...sends.current.values()];
    for (const el of els) if (el.scrollTop !== sendScroll.current) el.scrollTop = sendScroll.current;
    const handlers = els.map((el) => {
      const h = () => { if (el.scrollTop === sendScroll.current) return; sendScroll.current = el.scrollTop; for (const o of sends.current.values()) if (o !== el) o.scrollTop = sendScroll.current; };
      el.addEventListener('scroll', h, { passive: true }); return () => el.removeEventListener('scroll', h);
    });
    return () => handlers.forEach((f) => f());
  });

  if (!project) return null;
  const tracks = project.tracks, buses = tracks.filter((t) => t.kind === 'bus');
  const selT = tracks.find((t) => t.id === selTrack);
  const bus = hoverBus || (selT && selT.kind === 'bus' ? selT.id : null);
  return (
    <div ref={box} className={'mixer' + (mobile ? ' compact' : '')} style={{ '--rows': Math.max(1, buses.length) } as CSSProperties}>
      {tracks.map((t) => (
        <Strip key={t.id} t={t} tracks={tracks} buses={buses} sel={t.id === selTrack} bus={bus} onHover={setHoverBus}
          sendsRef={(el) => { if (el) sends.current.set(t.id, el); else sends.current.delete(t.id); }} />
      ))}
      <div className="strip add">
        <Button size="xs" variant="default" leftSection={<IconPlus size={14} />} onClick={() => addTrack('bus')}>Bus</Button>
        <Text size="xs" c="dimmed">
          {buses.length ? '' : 'Add a bus (a reverb or delay return, a drum group) and every track gets a send to it. '}
          Each strip has one send slot per bus: drag it sideways to set the level, double-click to turn it on or off. A bus shows what it receives in its own row; point at a bus to light up everything feeding it.
        </Text>
      </div>
    </div>
  );
}
