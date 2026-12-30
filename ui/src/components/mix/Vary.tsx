import { useEffect, useRef, useState } from 'react';
import { useStore } from 'zustand';
import { ActionIcon, Button, Checkbox, Group, Text, Textarea } from '@mantine/core';
import { IconX } from '@tabler/icons-react';
import { errMsg } from '../../lib/ui';
import type { Clip, Track } from '../../lib/types';
import { C, PPQ, trackKind } from '../../lib/util';
import { useDaw } from '../../state/store';
import { setWebhook } from '../../state/actions';
import type { MixSession, Range } from '../../state/mix';
import type { Sources } from '../../state/monitor';

function hasNote(c: Clip, [a, b]: Range) {
  const len = c.loop_length || c.length;
  return c.notes.some(n => {
    if (n.start >= len) return false;
    const first = c.start + n.start;
    const t = first + Math.max(0, Math.ceil((a - first) / len)) * len;
    return t < c.start + c.length && Math.min(c.start + c.length, t + n.length) <= b;
  });
}

function Source({ track, levels, selected, toggle }: { track: Track; levels?: number[]; selected: boolean; toggle: () => void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    if (!levels) return;
    const ctx = canvas.current!.getContext('2d')!;
    ctx.clearRect(0, 0, levels.length, 72);
    ctx.fillStyle = track.color || C.cyan;
    for (const [i, level] of levels.entries()) {
      const h = Math.sqrt(level / 255) * 36;
      if (h) ctx.fillRect(i, 36 - h, 1, 2 * h);
    }
  }, [levels, track.color]);
  return <button className="mix-source" aria-pressed={selected} disabled={!levels} onClick={toggle}
    aria-label={`Solo ${track.name}`} style={{ borderLeftColor: track.color || 'var(--cyan)' }}>
    <span><b>{track.name}</b><small>{trackKind(track)}</small></span>
    <span className="mix-source-wave"><canvas ref={canvas} aria-hidden width={levels?.length || 1} height={72} /></span>
    <span>{levels ? selected ? 'Soloed' : 'Solo' : track.mute ? 'Muted' : 'Silent'}</span>
  </button>;
}

export function Vary({ mix, slice }: { mix: MixSession; slice: Range }) {
  const p = useDaw(s => s.project!);
  const solo = useStore(mix.state, s => s.solo), connected = useStore(mix.state, s => s.agent);
  const [agent, setAgent] = useState(connected), [text, setText] = useState('');
  const [localTone, setLocalTone] = useState(true), [agentTone, setAgentTone] = useState(false);
  const [melody, setMelody] = useState(false), [count, setCount] = useState(4);
  const tone = agent ? agentTone : localTone;
  const comment = agent ? text.trim() : '';
  const [maps, setMaps] = useState<Sources>(), [error, setError] = useState(''), [busy, setBusy] = useState(false);
  const panel = useRef<HTMLElement>(null);
  useEffect(() => { setAgent(connected); }, [connected]);
  useEffect(() => {
    const ctrl = new AbortController();
    setMaps(undefined); setError('');
    mix.sources(slice, ctrl.signal).then(result => {
      if (ctrl.signal.aborted) return;
      setMaps(result);
      const current = mix.state.getState().solo;
      const keep = current.filter(id => Object.hasOwn(result, id));
      if (keep.length !== current.length) mix.solo(keep);
    }).catch(e => { if (!ctrl.signal.aborted) setError(errMsg(e)); });
    return () => ctrl.abort();
  }, [mix, slice, p.revision]);
  useEffect(() => { if (maps) panel.current?.scrollIntoView({ block: 'nearest' }); }, [maps]);

  const all = p.tracks.filter(t => t.kind === 'instrument' || t.kind === 'audio');
  const active = all.filter(t => maps && Object.hasOwn(maps, t.id)), quiet = all.filter(t => !active.includes(t));
  const selected = active.filter(t => solo.includes(t.id) && t.clips.some(c => !c.muted && c.start < slice[1] && c.start + c.length > slice[0]));
  const pitched = selected.filter(t => t.instrument && t.instrument.kind !== 'drums' && t.clips.some(c => !c.muted && hasNote(c, slice)));
  const changeNotes = melody && pitched.length > 0;
  // A comment can target audio, including a mixed audio + MIDI selection.
  const tracks = (comment || tone ? selected : pitched).map(t => t.id);
  const missing = !maps ? 'Finding active instruments…' : !active.length ? 'No active instruments here. Try a different slice.'
    : !solo.length ? 'Click waveforms to solo one or more instruments together. Clear to hear the full mix.'
    : !selected.length ? 'Only tails are audible. Include a clip to vary it.'
    : !comment && !tone && !changeNotes ? (agent ? 'Write a comment or choose Tone or Melody.' : 'Choose Tone, Melody or both.')
    : tone && slice[1] - slice[0] < 3 ? 'Select at least three ticks to vary tone.'
    : agent && !connected ? 'Connect an agent webhook first.' : '';
  const generate = async () => {
    setBusy(true);
    await mix.generate({ revision: p.revision, from: slice[0] / PPQ, to: slice[1] / PPQ, tracks, tone,
      melody: changeNotes, count, agent, text: comment });
    setBusy(false);
  };
  return <section ref={panel} aria-label="Vary slice" className="mix-panel">
    <Group gap="xs" mb="xs">
      <b>Instruments</b><Text size="xs" c="dimmed">{maps && `${active.length} active`}</Text>
      <Text size="sm" ml="auto" role="status">{solo.length ? `${solo.length} soloed` : 'Full mix'}</Text>
      <Button size="compact-xs" variant="subtle" disabled={!active.length} onClick={() => mix.solo(active.map(t => t.id).sort())}>Select active</Button>
      <Button size="compact-xs" variant="subtle" disabled={!solo.length} onClick={() => mix.solo([])}>Clear</Button>
      <ActionIcon aria-label="Close Vary" onClick={() => mix.select(slice)}><IconX size={15} /></ActionIcon>
    </Group>
    {maps && <div className="mix-sources" role="group" aria-label="Solo instruments to vary">
      {active.map(t => <Source key={t.id} track={t} levels={maps[t.id]} selected={solo.includes(t.id)}
        toggle={() => mix.solo(solo.includes(t.id) ? solo.filter(id => id !== t.id) : [...solo, t.id].sort())} />)}
      {quiet.length > 0 && <div className="mix-divider">Inactive in this slice · {quiet.length}</div>}
      {quiet.map(t => <Source key={t.id} track={t} selected={false} toggle={() => {}} />)}
    </div>}
    <Group mt="sm" gap="sm">
      <label>Generate with <select value={agent ? 'agent' : 'local'} onChange={e => setAgent(e.target.value === 'agent')}>
        <option value="agent">Agent · webhook</option><option value="local">Local</option>
      </select></label>
      {agent && <Text size="xs" c="dimmed">Describe the change. Tone and Melody are optional.</Text>}
      {!connected && <Button variant="subtle" size="compact-xs" onClick={async () => { await setWebhook(); await mix.refresh(); }}>Connect agent…</Button>}
    </Group>
    {agent && <Textarea mt="xs" size="sm" label="Comment" placeholder="What should change in these takes?" autosize minRows={2} maxRows={6}
      maxLength={2000} value={text} onChange={e => setText(e.currentTarget.value)} />}
    <Group mt="sm" gap="md">
      <Checkbox size="sm" label="Tone" checked={tone} onChange={e => (agent ? setAgentTone : setLocalTone)(e.currentTarget.checked)} />
      <Checkbox size="sm" label="Melody" disabled={!pitched.length} checked={changeNotes} onChange={e => setMelody(e.currentTarget.checked)} />
      <label>Variations <select value={count} onChange={e => setCount(+e.target.value)}>
        {Array.from({ length: 8 }, (_, i) => <option key={i}>{i + 1}</option>)}
      </select></label>
      <Button ml="auto" size="sm" disabled={!!missing || busy} onClick={generate}>{agent ? 'Ask agent' : 'Generate locally'}</Button>
    </Group>
    <Text size="xs" c={error ? 'red' : 'dimmed'} mt="xs">{error || missing || (comment ? 'The agent proposes takes. Nothing changes until you apply one.' : 'Tone shapes the sound with EQ. Melody changes complete pitched notes, not recorded audio.')}</Text>
  </section>;
}
