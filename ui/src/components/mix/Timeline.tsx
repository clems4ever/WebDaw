import { useEffect, useRef, useState, type CSSProperties, type PointerEvent } from 'react';
import { useStore } from 'zustand';
import { useElementSize } from '@mantine/hooks';
import { useRedraw } from '../../lib/canvas';
import type { Project } from '../../lib/types';
import { C, clamp, meter, MONO, posText, PPQ } from '../../lib/util';
import { toast } from '../../lib/ui';
import { showComment } from '../../state/actions';
import { onFrame, useDaw } from '../../state/store';
import { rangeOf, seconds, type Branch, type MixSession, type Range } from '../../state/mix';
import type { Wave } from '../../state/monitor';

export const clock = (s: number) => {
  const cs = Math.round(s * 100);
  return `${Math.floor(cs / 6000)}:${((cs % 6000) / 100).toFixed(2).padStart(5, '0')}`;
};
const tones = ['Warm', 'Bright', 'Presence', 'Hollow', 'Radio', 'Round', 'Air', 'Velvet'];
const melodies = ['Lift', 'Fall', 'Arch', 'Dip', 'Leap', 'Return', 'Cascade', 'Climb'];
export const groupName = (p: Project, g: Branch) => g.spec.tracks.map(id => p.tracks.find(t => t.id === id)?.name || id).join(', ');
// Describe the returned material, not just what was requested.
export function groupMethod(g: Branch) {
  const methods = new Set<string>();
  for (const { command } of g.takes) {
    const idea = command.idea as { eq?: number[]; steps?: number[]; clips?: { path?: string }[] } | undefined;
    if (idea?.clips?.length) methods.add(idea.clips.some(c => c.path) ? 'New audio' : 'Clip edit');
    if (idea?.eq || command.tone) methods.add('EQ');
    if (idea?.steps || command.melody) methods.add('Melody');
  }
  return [...methods].join(' + ');
}
export const takeName = (g: Branch, i: number) => g.takes[i].name || [g.spec.tone && tones[i], g.spec.melody && melodies[i]].filter(Boolean).join(' · ');
const fraction = (t: number, [a, b]: Range) => (t - a) / (b - a);

function paint(el: HTMLCanvasElement, wave: Wave, max: number, [a, b]: Range, selected: Range | null, pad = 2) {
  const w = el.clientWidth, h = el.clientHeight, d = devicePixelRatio || 1;
  el.width = Math.round(w * d); el.height = Math.round(h * d);
  const g = el.getContext('2d')!; g.scale(d, d);
  const top = (h / 2 - pad) / Math.max(0.08, max, wave.max);
  const data = wave.peaks, first = a * data.length, step = (b - a) * data.length / w;
  if (selected) { g.fillStyle = C.loopTop; g.fillRect(selected[0], 0, selected[1] - selected[0], h); }
  for (let x = 0; x < w; x++) {
    let peak = 0, sum = 0;
    const i0 = Math.floor(first + x * step), i1 = Math.min(data.length, Math.ceil(first + (x + 1) * step));
    for (let j = i0; j < i1; j++) { peak = Math.max(peak, data[j]); sum += data[j]; }
    const sel = selected && x >= selected[0] && x < selected[1];
    const height = Math.max(0.5, peak * top), core = Math.max(0.5, sum / Math.max(1, i1 - i0) * top * 0.8);
    g.fillStyle = (sel ? C.pink : C.cyan) + '88'; g.fillRect(x, h / 2 - height, 1, height * 2);
    g.fillStyle = sel ? C.accentHi : C.cyan; g.fillRect(x, h / 2 - core, 1, core * 2);
  }
  return g;
}

function Thumbnail({ mix, group, index, active }: { mix: MixSession; group: Branch; index: number; active: boolean }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  useRedraw(() => {
    const wave = mix.wave(group, index);
    if (wave && canvas.current) paint(canvas.current, wave, mix.full.max, [0, 1], active ? [0, canvas.current.clientWidth] : null);
  }, canvas);
  return <canvas aria-hidden ref={canvas} />;
}

// Keep both ends of a fork in waveform coordinates. Only overlapping labels
// or slices require another lane; a narrow slice still gets a useful hit box.
function Forks({ mix, width, p }: { mix: MixSession; width: number; p: Project }) {
  const { groups, view, focus, picked, playing } = useStore(mix.state);
  const lanes: { left: number; right: number; bottom: number }[] = [];
  let height = 0;
  const forks = [...groups].sort((a, b) => a.spec.from - b.spec.from).map((g, i) => {
    const range = rangeOf(g), current = focus === g.id;
    const [l, r] = range.map(t => clamp(fraction(t, view), 0, 1) * width);
    if (r <= l) return null;
    const span = r - l, box = Math.min(width, Math.max(175, span)), left = clamp((l + r - box) / 2, 0, width - box);
    let y = 0;
    for (const lane of lanes) if (lane.right + 6 > left && lane.left - 6 < left + box) y = Math.max(y, lane.bottom);
    const bottom = y + 42 + g.takes.length * 43;
    lanes.push({ left, right: left + box, bottom }); height = Math.max(height, bottom);
    const ink = current ? 'var(--accent)' : ['var(--ok)', 'var(--cyan)', 'var(--warn)', 'var(--accent)'][i % 4];
    const name = groupName(p, g), method = groupMethod(g);
    const status = g.status === 'ready' ? `${g.takes.length} ready` : g.status === 'pending' ? 'Agent working…' : 'Failed';
    const tw = Math.min(width, Math.max(40, span - 18));
    const path = `M${l},0 V${y + 16} H${r} V0 ` + g.takes.map((_, j) => {
      const at = y + 56 + j * 43, dx = Math.min(14, span / 2);
      return `M${l},${y + 16} V${at - 14} q0,14 ${dx},14 H${r - dx} q${dx},0 ${dx},-14 V${y + 16}`;
    }).join(' ');
    const select = () => {
      if (range[0] < view[0] || range[1] > view[1]) mix.fit();
      mix.select(range, g);
    };
    return <div key={g.id} className="mix-fork" style={{ '--ink': ink } as CSSProperties}>
      <svg aria-hidden><path d={path} /><path d={`M${l},0 H${r}`} strokeWidth={5} /></svg>
      <button className="mix-fork-label" style={{ left, top: y + 6, width: box }} onClick={select}
        title={`${posText(p, range[0])} – ${posText(p, range[1])} · ${name} · ${g.spec.text || status}`}>
        <span>{method ? `${method} · ` : ''}{name}</span> <b>{status}</b>
      </button>
      {g.takes.map((_, j) => {
        const title = takeName(g, j), active = current && picked === j;
        return <button key={j} className="mix-take" aria-pressed={active} title={title} aria-label={`Audition ${j + 1} · ${title}`}
          style={{ left: clamp((l + r - tw) / 2, 0, width - tw), top: y + 38 + j * 43, width: tw }}
          onClick={() => { if (!current) select(); mix.play(j); }}>
          <Thumbnail mix={mix} group={g} index={j} active={active} />
          <span>{playing && active ? '❚❚' : '▶'} {j + 1}{tw >= 144 && ` · ${title}`}</span>
        </button>;
      })}
    </div>;
  });
  return <div className="mix-forks" aria-label="Timeline branches" style={{ height }}>{forks}</div>;
}

interface Drag { anchor: number; edge: number; tick: number; x: number }
export function Timeline({ mix, snap }: { mix: MixSession; snap: string }) {
  const p = useDaw(s => s.project!), comments = useDaw(s => s.comments);
  const { view, slice, applying } = useStore(mix.state);
  const { ref, width } = useElementSize();
  const canvas = useRef<HTMLCanvasElement>(null), head = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);
  const [preview, setPreview] = useState<Range | null>(null);
  const selection = preview || slice;
  useEffect(() => onFrame(() => {
    const el = head.current; if (!el) return;
    const x = fraction(mix.position(), view);
    el.hidden = x < 0 || x > 1; el.style.left = `${x * 100}%`;
  }), [view, mix]);
  useRedraw(() => {
    const el = canvas.current; if (!el || !el.clientWidth) return;
    const w = el.clientWidth, h = el.clientHeight, span = view[1] - view[0];
    const x = (t: number) => fraction(t, view) * w;
    const sel: Range | null = selection && [x(selection[0]), x(selection[1])];
    const g = paint(el, mix.full, mix.full.max, [view[0] / mix.end, view[1] / mix.end], sel, 30);
    const { beat, bar } = meter(p);
    let interval = bar;
    while (w * interval / span < 84) interval *= 2;
    if (w * beat / span > 84) interval = beat;
    g.font = `11px ${MONO}`;
    for (let t = Math.ceil(view[0] / interval) * interval; t < view[1]; t += interval) {
      const at = Math.round(x(t));
      g.fillStyle = C.strong + '80'; g.fillRect(at, 0, 1, h);
      g.fillStyle = C.dim; g.fillText(posText(p, t), at + 7, 17);
      if (at + 70 < w) g.fillText(clock(seconds(p, t)), at + 7, h - 9);
    }
    if (sel) for (const [i, at] of sel.entries()) {
      g.fillStyle = C.accentHi; g.fillRect(at - 1, 0, 2, h);
      for (const y of [0, h - 22]) g.fillRect(at - (i ? 7 : 0), y, 7, 22);
    }
  }, canvas);
  function point(e: PointerEvent<HTMLCanvasElement>) {
    const rect = e.currentTarget.getBoundingClientRect();
    const unit = e.altKey || snap === 'free' ? 1 : meter(p)[snap === 'beat' ? 'beat' : 'bar'];
    const t = view[0] + (e.clientX - rect.left) / rect.width * (view[1] - view[0]);
    const edge = slice?.findIndex(v => Math.abs(v - t) * rect.width / (view[1] - view[0]) < 8) ?? -1;
    return { tick: clamp(Math.round(t / unit) * unit, ...view), edge };
  }
  return <div className="mix-timeline" ref={ref}>
    <canvas ref={canvas} className="gesture mix-wave" aria-label="Mix overview. Click to seek or drag to select a slice."
      onPointerDown={e => {
        if (applying || drag.current || !e.isPrimary || e.button !== 0) return;
        const { tick, edge } = point(e);
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { anchor: edge < 0 ? tick : slice![1 - edge], edge, tick, x: e.clientX };
      }}
      onPointerMove={e => {
        if (!e.isPrimary) return;
        const { tick, edge } = point(e), d = drag.current;
        if (!d) { e.currentTarget.style.cursor = edge >= 0 ? 'ew-resize' : 'crosshair'; return; }
        if (preview || Math.abs(e.clientX - d.x) >= 3) setPreview([Math.min(tick, d.anchor), Math.max(tick, d.anchor)]);
      }}
      onPointerCancel={() => { drag.current = null; setPreview(null); }}
      onPointerUp={e => {
        const d = drag.current; if (!d || !e.isPrimary) return;
        drag.current = null; setPreview(null);
        if (preview && preview[1] > preview[0]) mix.select(preview);
        else if (d.edge < 0) mix.seek(d.tick);
      }} />
    {comments.map(c => {
      if (c.context?.tab !== 'mix' || c.target?.kind !== 'range' || c.target.from == null) return null;
      const x = fraction(c.target.from * PPQ, view); if (!(x >= 0 && x < 1)) return null;
      return <button key={c.id} className="mix-note" style={{ left: `min(${x * 100}%, calc(100% - 25px))` }}
        title={c.reply ? `${c.text}\n${c.reply.by}: ${c.reply.text}` : c.text} aria-label={`Slice comment: ${c.text}`}
        onClick={() => { showComment(c); toast(c.reply ? `${c.reply.by}: ${c.reply.text}` : c.text); }}>
        {c.reaction?.reaction === 'cleared' ? '✓' : c.reply ? '↩' : '…'}
      </button>;
    })}
    <Forks mix={mix} p={p} width={width} />
    <div className="mix-head" ref={head} />
  </div>;
}
