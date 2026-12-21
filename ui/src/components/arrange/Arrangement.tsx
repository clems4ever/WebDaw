import { memo, useEffect, useRef, useState } from 'react';
import { ActionIcon, Box, Button, Group, Menu, Slider, Text, Tooltip } from '@mantine/core';
import { IconArrowMerge, IconArrowsHorizontal, IconDisc, IconMicrophone, IconMinus, IconPlus, IconWaveSine } from '@tabler/icons-react';
import type { Track } from '../../lib/types';
import { PPQ, fmt, songEnd, trackKind } from '../../lib/util';
import { useCtx } from '../../lib/menu';
import { autoItems } from '../../lib/menuItems';
import { askValue, toast } from '../../lib/ui';
import { get, useDaw } from '../../state/store';
import { addTrack, removeTrack, renameTrack, scrollTimeline, selectTrack, setTrack, T, zoomTimeline, zoomToFit } from '../../state/actions';
import { Meter } from '../Meter';
import { RULER, rowHeight, Timeline } from './Timeline';

/** Volume fader in a track header: follows the project, except while it is being dragged. */
function VolumeSlider({ t }: { t: Track }) {
  const [v, setV] = useState(t.volume_db);
  const dragging = useRef(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => { if (!dragging.current) setV(t.volume_db); }, [t.volume_db]);
  useCtx(ref, () => ({
    title: `${t.name} · volume`, value: fmt(t.volume_db) + ' dB',
    target: { kind: 'param', label: `${t.name} · volume, ${fmt(t.volume_db)} dB`, track: t.id, params: { volume: t.volume_db } },
    items: [
      ...autoItems(t.id, 'volume'), null,
      { label: 'Enter value…', run: async () => { const n = await askValue('Volume', t.volume_db, -60, 6, 'dB'); if (n !== null && n !== t.volume_db) setTrack(t, { volume_db: n }); } },
      { label: 'Reset to default', hint: '0 dB', disabled: t.volume_db === 0, run: () => setTrack(t, { volume_db: 0 }) },
    ],
  }));
  return (
    <Group gap={6} wrap="nowrap" ref={ref} style={{ flex: 1, minWidth: 0 }} onClick={(e) => e.stopPropagation()} onDoubleClick={() => setTrack(t, { volume_db: 0 })}
      title="Volume · double-click to reset · right-click for automation and more">
      <Slider size={3} thumbSize={10} color="var(--tc)" style={{ flex: 1 }} min={-60} max={6} step={0.5} value={v} label={null} styles={{ track: { '--slider-track-bg': 'var(--line)' } as React.CSSProperties }}
        onChange={(n) => { dragging.current = true; setV(n); }}
        onChangeEnd={(n) => { dragging.current = false; if (n !== t.volume_db) setTrack(t, { volume_db: n }); }} />
      <Text size="10px" c="dimmed" className="num" w={34} ta="right">{fmt(v)}</Text>
    </Group>
  );
}

const TrackHeader = memo(function TrackHeader({ t, sel, compact }: { t: Track; sel: boolean; compact: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const kind = trackKind(t);
  useCtx(ref, () => ({
    title: t.name, value: kind, target: T.track(t), items: [
      ...autoItems(t.id, 'volume', ': volume'), ...autoItems(t.id, 'pan', ': pan'), null,
      { label: 'Rename…', run: () => renameTrack(t) },
      ...(t.kind !== 'master' ? [
        { label: t.mute ? 'Unmute' : 'Mute', run: () => setTrack(t, { mute: !t.mute }) },
        { label: t.solo ? 'Unsolo' : 'Solo', run: () => setTrack(t, { solo: !t.solo }) }, null,
        { label: 'Delete track…', danger: true, run: () => removeTrack(t) },
      ] : []),
    ],
  }));
  const ms = t.kind !== 'master' && (
    <div className="ms" onClick={(e) => e.stopPropagation()}>
      <button className={'msb m' + (t.mute ? ' on' : '')} title="Mute" aria-pressed={t.mute} onClick={() => setTrack(t, { mute: !t.mute })}>M</button>
      <button className={'msb s' + (t.solo ? ' on' : '')} title="Solo" aria-pressed={t.solo} onClick={() => setTrack(t, { solo: !t.solo })}>S</button>
    </div>
  );
  const row = rowHeight(compact);
  return (
    <div ref={ref} className={'th' + (sel ? ' sel' : '') + (t.mute ? ' muted' : '')} style={{ height: row, ['--tc' as string]: t.color || '#6b717c' }} onClick={() => selectTrack(t.id)}>
      <div className="stripe" />
      <div className="body">
        <div className="top">
          <span className="name" title={`${t.name} · ${kind} — double-click to rename`} onDoubleClick={() => renameTrack(t)}>{t.name}</span>
          {!compact && !kind.startsWith('clap:') && <span className="kind">{kind}</span>}
        </div>
        <div className="bottom">{ms}{!compact && <VolumeSlider t={t} />}</div>
      </div>
      <Meter id={t.id} width={compact ? 4 : 8} style={{ height: row - (compact ? 12 : 16) }} />
    </div>
  );
});

/** "+ Track": add a synth, drum, audio or bus track. */
function AddTrack({ full }: { full?: boolean }) {
  return (
    <Menu position="top-start" withinPortal>
      <Menu.Target><Button size="compact-xs" variant="subtle" color="gray" fullWidth={full} justify={full ? 'flex-start' : undefined} leftSection={<IconPlus size={13} />}>Track</Button></Menu.Target>
      <Menu.Dropdown>
        <Menu.Item leftSection={<IconWaveSine size={15} />} onClick={() => addTrack('synth')}>Synth</Menu.Item>
        <Menu.Item leftSection={<IconDisc size={15} />} onClick={() => addTrack('drums')}>Drums</Menu.Item>
        <Menu.Item leftSection={<IconMicrophone size={15} />} onClick={() => addTrack('audio')}>Audio</Menu.Item>
        <Menu.Item leftSection={<IconArrowMerge size={15} />} onClick={() => addTrack('bus')}>Bus</Menu.Item>
      </Menu.Dropdown>
    </Menu>
  );
}

function TrackHeaders() {
  const tracks = useDaw((s) => s.project!.tracks), sel = useDaw((s) => s.sel.track), w = useDaw((s) => s.headerW), compact = useDaw((s) => s.mobile);
  return (
    <Box style={{ width: w, flex: 'none', paddingTop: RULER, background: 'var(--bg2)', borderRight: '1px solid var(--line)', minHeight: 'min-content' }}>
      {tracks.map((t) => <TrackHeader key={t.id} t={t} sel={t.id === sel} compact={compact} />)}
      {/* a phone has no footer (pinch zooms, a swipe scrolls): adding a track is here instead */}
      {compact && <div className="th-add"><AddTrack full /></div>}
    </Box>
  );
}

/** Scroll bar under the arrangement: drag the thumb, or press beside it to move a screen at a time. */
function HScroll({ width }: { width: () => number }) {
  const bar = useRef<HTMLDivElement>(null), thumb = useRef<HTMLDivElement>(null);
  const metrics = () => {
    const s = get(), w = width(); const p = s.project!;
    // the scrollable width covers the song, whatever is in view now, and room to grow
    const total = Math.max(songEnd(p) / PPQ * s.view.ppb + w * 0.5, s.view.scrollX + w);
    return { w, total, left: s.view.scrollX / total * w, width: Math.max(28, w / total * w) };
  };
  // the pointer listeners are added once; they read the latest metrics (the header's width
  // changes between the phone and desktop layouts)
  const latest = useRef(metrics); latest.current = metrics;
  useEffect(() => {
    const update = () => {
      const t = thumb.current; if (!t) return; const m = metrics();
      t.style.width = m.width + 'px'; t.style.transform = `translateX(${Math.min(m.left, m.w - m.width)}px)`;
      t.classList.toggle('full', m.width >= m.w - 1);
    };
    update();
    return useDaw.subscribe(update);
  });
  useEffect(() => {
    const b = bar.current!, th = thumb.current!; let grab: { x: number; scroll: number; total: number; w: number } | null = null;
    const down = (e: PointerEvent) => {
      const m = latest.current(); const x = e.clientX - b.getBoundingClientRect().left;
      if (e.target !== th) { scrollTimeline(get().view.scrollX + (x < m.left ? -1 : 1) * m.w * 0.85); return; }
      grab = { x: e.clientX, scroll: get().view.scrollX, total: m.total, w: m.w }; th.setPointerCapture(e.pointerId); th.classList.add('drag');
    };
    const move = (e: PointerEvent) => { if (grab) scrollTimeline(grab.scroll + (e.clientX - grab.x) / grab.w * grab.total); };
    const up = () => { grab = null; th.classList.remove('drag'); };
    b.addEventListener('pointerdown', down); th.addEventListener('pointermove', move); th.addEventListener('pointerup', up); th.addEventListener('pointercancel', up);
    return () => { b.removeEventListener('pointerdown', down); th.removeEventListener('pointermove', move); th.removeEventListener('pointerup', up); th.removeEventListener('pointercancel', up); };
  }, []);
  return <div ref={bar} className="hscroll" title="Drag to scroll through the song · Shift+wheel, or the wheel over the ruler, does the same · Home goes to the start"><div ref={thumb} className="hthumb" /></div>;
}

export function Arrangement() {
  const scroller = useRef<HTMLDivElement>(null);
  const headerW = useDaw((s) => s.headerW), mobile = useDaw((s) => s.mobile);
  const width = () => Math.max(100, (scroller.current?.clientWidth || 800) - headerW);
  // on a phone, say once how the gestures work
  useEffect(() => {
    if (!mobile || localStorage.getItem('daw-touch-tip')) return;
    localStorage.setItem('daw-touch-tip', '1');
    toast('Tap to select · drag to move · pinch to zoom · hold for more', '', 6000);
  }, [mobile]);
  return (
    <Box style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column' }}>
      <Box ref={scroller} style={{ flex: 1, minHeight: 0, display: 'flex', overflowY: 'auto', overflowX: 'hidden', overscrollBehavior: 'contain' }}>
        <TrackHeaders />
        <Timeline scroller={scroller} />
      </Box>
      {!mobile && (
        <div className="arr-foot">
          <div className="arr-foot-left" style={{ width: headerW }}>
            <AddTrack />
            <Group gap={0} wrap="nowrap">
              <Tooltip label="Zoom out (Ctrl + wheel)"><ActionIcon size={22} onClick={() => zoomTimeline(1 / 1.4, width() / 2)} aria-label="Zoom out"><IconMinus size={13} /></ActionIcon></Tooltip>
              <Tooltip label="Fit the song"><ActionIcon size={22} onClick={() => zoomToFit(width())} aria-label="Fit the song"><IconArrowsHorizontal size={13} /></ActionIcon></Tooltip>
              <Tooltip label="Zoom in (Ctrl + wheel)"><ActionIcon size={22} onClick={() => zoomTimeline(1.4, width() / 2)} aria-label="Zoom in"><IconPlus size={13} /></ActionIcon></Tooltip>
            </Group>
          </div>
          <Box style={{ flex: 1, minWidth: 0, display: 'flex', alignItems: 'center' }}><HScroll width={width} /></Box>
        </div>
      )}
    </Box>
  );
}
