import { useEffect, useRef, useState } from 'react';
import { useStore } from 'zustand';
import { ActionIcon, Button, Group, Text } from '@mantine/core';
import { IconRefresh, IconX, IconZoomIn } from '@tabler/icons-react';
import { onFrame, useDaw } from '../../state/store';
import { openComment, selectionTarget, toggleMix } from '../../state/actions';
import { seconds, type MixSession } from '../../state/mix';
import { clamp, posText } from '../../lib/util';
import { Timeline, clock, groupMethod, groupName, takeName } from './Timeline';
import { Vary } from './Vary';
import './mix.css';

export function FullMix({ mix }: { mix: MixSession }) {
  const p = useDaw(s => s.project!), mobile = useDaw(s => s.mobile);
  const { slice, view, playing, varying, solo, picked, progress, error, heard, applying } = useStore(mix.state);
  const group = mix.focused;
  const [snap, setSnap] = useState('free');
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => onFrame(() => {
    if (!panel.current || !slice || !varying) return;
    const x = clamp((mix.position() - slice[0]) / (slice[1] - slice[0]), 0, 1);
    panel.current.style.setProperty('--playhead', `${100 * x}%`);
  }), [slice, varying, mix]);
  const audible = playing && picked < 0;
  return (
    <main className="full-mix" aria-label="Full mix editor" ref={panel}>
      <Group gap="xs" justify="space-between" mb="md">
        <div>
          <div className="mix-kicker">Full mix · Private preview</div>
          <h1>{p.name}</h1>
          <Text size="xs" c="dimmed" className="num">{clock(seconds(p, mix.end))} · {p.tempo} BPM · {p.time_sig.join('/')}</Text>
        </div>
        <Group gap={6}>
          {mobile && <Button size="xs" variant="default" onClick={toggleMix}>Arrangement</Button>}
          <label>Snap <select value={snap} onChange={e => setSnap(e.target.value)} title="Hold Alt for free selection">
            <option value="free">Free</option><option value="beat">Beat</option><option value="bar">Bar</option>
          </select></label>
          <Button size="xs" variant="default" leftSection={<IconZoomIn size={14} />} onClick={() => mix.zoom()}
            disabled={!slice || (slice[0] === view[0] && slice[1] === view[1])}>Zoom to slice</Button>
          <Button size="xs" variant="default" onClick={() => mix.fit()} disabled={view[0] === 0 && view[1] === mix.end}>Fit song</Button>
          <ActionIcon size={30} variant="default" aria-label="Refresh waveform" title="Refresh waveform" onClick={() => mix.mapSong()}><IconRefresh size={16} /></ActionIcon>
        </Group>
      </Group>
      {progress !== null && <progress aria-label="Mapping waveform" value={progress} max={1} />}
      {error && <Text size="sm" c="red" role="alert">{error}</Text>}
      <Timeline mix={mix} snap={snap} />
      {!slice ? <div className="mix-help">Drag a slice to vary or comment · Click to seek · Space to play · L to loop</div> : <>
        <Group className="mix-row" gap="xs">
          <div className="mix-span num">
            <b>{posText(p, slice[0])} – {posText(p, slice[1])}</b>
            <span>{clock(seconds(p, slice[0]))} – {clock(seconds(p, slice[1]))} · {seconds(p, slice[1] - slice[0]).toFixed(2)} s</span>
          </div>
          <Button size="xs" variant={audible ? 'light' : 'default'} onClick={() => mix.play(-1)}>{audible ? 'Pause' : 'Play'} {group ? 'original' : solo.length ? 'solo' : 'slice'}</Button>
          <Button size="xs" variant="default" onClick={() => openComment(selectionTarget())}>Comment…</Button>
          {!varying && <Button size="xs" onClick={() => mix.vary()}>Vary…</Button>}
          <ActionIcon size={30} aria-label="Clear selection" title="Clear selection (Esc)" onClick={() => mix.select(null)}><IconX size={15} /></ActionIcon>
        </Group>
        {varying && <Vary mix={mix} slice={slice} />}
        {group && <Group className="mix-panel" gap="xs" aria-label="Mixed variations">
          <div style={{ marginRight: 'auto', minWidth: 0 }}>
            <b>{[groupMethod(group), picked < 0 ? groupName(p, group) : takeName(group, picked)].filter(Boolean).join(' · ')}</b>
            {group.spec.text && <Text size="sm" style={{ overflowWrap: 'anywhere' }}>Comment: {group.spec.text}</Text>}
            <Text size="xs" c={group.error ? 'red' : 'dimmed'} role="status">{group.error || (group.status === 'pending' ? 'Agent working…' : `0 Original · 1–${group.takes.length} Takes · L Loop`)}</Text>
          </div>
          <Button size="xs" variant="default" disabled={applying} onClick={() => mix.discard()}>Discard group</Button>
          <Button size="xs" disabled={!heard || applying} onClick={() => mix.apply()}>Apply variation{picked < 0 ? '' : ` ${picked + 1}`}</Button>
        </Group>}
      </>}
    </main>
  );
}
