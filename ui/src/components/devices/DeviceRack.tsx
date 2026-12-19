// Devices tab: the selected track's instrument and effects, each in a card with an interface
// made for it, then a card to add effects and set sends. While the tab is showing, the server
// measures every device on it (probes) and the displays follow the sound.
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react';
import { ActionIcon, Button, Group, NativeSelect, Slider, Switch, Text, Tooltip } from '@mantine/core';
import { IconChevronLeft, IconChevronRight, IconX } from '@tabler/icons-react';
import type { DeviceSpec, ProbeReading, Track } from '../../lib/types';
import { useCtx } from '../../lib/menu';
import { noAuto } from '../../lib/menuItems';
import { clamp, trim } from '../../lib/util';
import { live, onFrame, onProbe, useDaw } from '../../state/store';
import { cmd, selectTrack } from '../../state/actions';
import { engineProbes } from '../../state/engine';
import { CardModel, DC, FFT_KINDS, TITLES, useCard } from './model';
import { GenericPanel, PANELS } from './panels';
import './devices.css';

// probe frames waiting until the audio they describe is heard
const queue: { at: number; devices: ProbeReading[] }[] = [];
let probeKey = '';

function DeviceCard({ card, t, index, count, spec }: { card: CardModel; t: Track; index: number; count: number; spec: DeviceSpec }) {
  useCard(card);
  const ref = useRef<HTMLDivElement>(null);
  const project = useDaw((s) => s.project);
  const mobile = useDaw((s) => s.mobile);
  const d = card.d, inst = !!spec.instrument;
  const title = TITLES[d.kind] || (d.kind.startsWith('clap:') ? d.kind.slice(5) : d.kind);
  const others = (project?.tracks || []).filter((x) => x.id !== t.id && x.kind !== 'master');
  const presets = spec.presets || [];
  const bypass = () => cmd({ cmd: 'set_device', device: d.id, bypass: !card.d.bypass });
  const move = (dir: number) => cmd({ cmd: 'set_device', device: d.id, index: index + dir });
  const remove = () => cmd({ cmd: 'remove_device', device: d.id });
  // right-click (or long-press) anywhere on an effect that is not one of its controls
  useCtx(ref, () => (inst ? null : {
    title, value: d.id, target: { kind: 'device', label: `${title} on ${t.name}`, track: t.id, device: d.id, type: d.kind },
    items: [
      { label: card.d.bypass ? 'Turn on' : 'Turn off', run: bypass },
      { label: 'Move earlier in the chain', disabled: index === 0, run: () => move(-1) },
      { label: 'Move later in the chain', disabled: index === count - 1, run: () => move(1) },
      null, { label: 'Remove device', danger: true, run: remove },
    ],
  }));
  const Panel = PANELS[d.kind] || GenericPanel;
  const size = mobile ? 'md' : 'sm';
  return (
    <div ref={ref} className={`dev fx k-${d.kind.replace(/[^a-z0-9]/gi, '-')}` + (d.bypass ? ' bypassed' : '')} data-device={d.id}>
      <div className="dev-h">
        <Tooltip label={spec.desc || d.kind} multiline w={260} disabled={!spec.desc}><span className="title">{title}</span></Tooltip>
        <span className="id">{d.id}</span>
        {presets.length > 0 && (
          <NativeSelect size="xs" title="Load a preset" value="" className="hsel"
            onChange={(e) => { const v = e.currentTarget.value; if (v) cmd({ cmd: 'set_device', device: d.id, preset: v }); }}
            data={[{ value: '', label: 'Preset…' }, ...presets.map((p) => ({ value: String(p[0]), label: String(p[0]) }))]} />
        )}
        {d.kind === 'compressor' && (
          <NativeSelect size="xs" title="Duck this track from another track's signal" className="hsel" value={d.sidechain || ''}
            onChange={(e) => cmd({ cmd: 'set_device', device: d.id, sidechain: e.currentTarget.value || null })}
            data={[{ value: '', label: 'Sidechain: none' }, ...others.map((x) => ({ value: x.id, label: 'Key: ' + x.name }))]} />
        )}
        {!inst && (
          <Group gap={4} wrap="nowrap">
            <ActionIcon size={size} title="Move earlier in the chain" disabled={index === 0} onClick={() => move(-1)}><IconChevronLeft size={14} /></ActionIcon>
            <ActionIcon size={size} title="Move later in the chain" disabled={index === count - 1} onClick={() => move(1)}><IconChevronRight size={14} /></ActionIcon>
            <Switch size={mobile ? 'md' : 'sm'} color="cyan" checked={!d.bypass} onChange={bypass} title="Turn this device on or off" aria-label="On" />
            <ActionIcon size={size} color="red" variant="subtle" title="Remove this device" onClick={remove}><IconX size={14} /></ActionIcon>
          </Group>
        )}
      </div>
      <div className="lvl" title="Output level of this device"><i ref={(el) => { card.lvl = el; card.lpct = undefined; }} /></div>
      <div className="body"><Panel card={card} /></div>
    </div>
  );
}

function SendRow({ t, bus }: { t: Track; bus: Track }) {
  const cur = t.sends.find((s) => s.target === bus.id);
  const [v, setV] = useState<number | null>(null);
  const shown = v ?? (cur ? cur.gain_db : -60);
  const ref = useRef<HTMLDivElement>(null);
  useCtx(ref, () => ({
    title: `Send to ${bus.name}`, value: cur ? trim(cur.gain_db, 1) + ' dB' : 'off',
    items: [
      noAuto('Send levels are not automated; automate the volume of the bus instead'), null,
      { label: 'Set to 0 dB', disabled: cur?.gain_db === 0, run: () => cmd({ cmd: 'set_send', track: t.id, target: bus.id, gain_db: 0 }) },
      { label: 'Turn off', disabled: !cur, run: () => cmd({ cmd: 'remove_send', track: t.id, target: bus.id }) },
    ],
  }));
  return (
    <div ref={ref} className="sendrow">
      <Text size="xs" c="dimmed" truncate className="sname">{bus.name}</Text>
      <Slider size="sm" color="cyan" min={-60} max={6} step={1} value={shown} label={null} style={{ flex: 1 }}
        onChange={setV}
        onChangeEnd={async (x) => {
          try {
            if (x <= -60) { if (cur) await cmd({ cmd: 'remove_send', track: t.id, target: bus.id }); }
            else await cmd({ cmd: 'set_send', track: t.id, target: bus.id, gain_db: x });
          } finally { setV(null); }
        }} />
      <span className="val">{shown <= -60 ? 'off' : shown + ' dB'}</span>
    </div>
  );
}

function AddCard({ t }: { t: Track }) {
  const registry = useDaw((s) => s.registry);
  const project = useDaw((s) => s.project);
  const mobile = useDaw((s) => s.mobile);
  const buses = (project?.tracks || []).filter((x) => x.kind === 'bus' && x.id !== t.id);
  return (
    <div className="dev add">
      <div className="dev-h"><span className="title">Add effect</span></div>
      <div className="addgrid">
        {(registry?.devices || []).filter((s) => !s.instrument).map((s) => (
          <Button key={s.kind} size={mobile ? 'sm' : 'compact-sm'} variant="default" title={s.desc} onClick={() => cmd({ cmd: 'add_device', track: t.id, kind: s.kind })}>
            + {s.kind.startsWith('clap:') ? s.kind.slice(5) : s.kind}
          </Button>
        ))}
      </div>
      {(t.sends.length > 0 || buses.length > 0) && <>
        <div className="dev-h" style={{ marginTop: 8 }}><span className="title">Sends</span></div>
        {buses.map((b) => <SendRow key={b.id} t={t} bus={b} />)}
      </>}
    </div>
  );
}

export function DeviceRack() {
  const project = useDaw((s) => s.project);
  const registry = useDaw((s) => s.registry);
  const selTrack = useDaw((s) => s.sel.track);
  const mobile = useDaw((s) => s.mobile);
  const cards = useRef(new Map<string, CardModel>());
  const t = project?.tracks.find((x) => x.id === selTrack);
  const devs = t ? [...(t.instrument ? [t.instrument] : []), ...t.effects] : [];

  // one model per device, kept across project updates so a gesture survives other people's edits
  const shown: { card: CardModel; spec: DeviceSpec }[] = [];
  if (t && registry) {
    for (const d of devs) {
      const spec = registry.devices.find((s) => s.kind === d.kind); if (!spec) continue;
      let card = cards.current.get(d.id);
      if (!card || card.spec !== spec || card.t.id !== t.id) { card = new CardModel(t, d, spec); cards.current.set(d.id, card); }
      shown.push({ card, spec });
    }
  }
  const ids = new Set(shown.map((s) => s.card.id));
  // take the saved values into the models after render (it notifies their controls)
  useLayoutEffect(() => {
    for (const id of [...cards.current.keys()]) if (!ids.has(id)) cards.current.delete(id);
    if (t) for (const d of devs) { const c = cards.current.get(d.id); if (c) { c.t = t; c.update(d); } }
  });

  // tell the engine which devices are on screen so it measures them (none when the tab goes away);
  // again whenever the engine (re)starts
  const list = shown.map(({ card }) => ({ id: card.id, fft: FFT_KINDS.includes(card.d.kind) }));
  const listKey = JSON.stringify(list);
  const listRef = useRef(list); listRef.current = list;
  const audio = useDaw((s) => s.audioOn);
  useEffect(() => {
    const k = JSON.stringify(listRef.current);
    if (k !== probeKey || audio) { if (engineProbes(listRef.current)) probeKey = k; }
  }, [listKey, audio]);
  useEffect(() => () => { engineProbes([]); probeKey = ''; queue.length = 0; }, []);

  // measurements, held back until the matching audio plays; then the displays every frame
  useEffect(() => {
    const unProbe = onProbe((ev) => {
      // shown when the audio they describe reaches the ears
      const lag = live.audio ? ((live.audio.ctx.outputLatency || 0) + (live.audio.ctx.baseLatency || 0)) * 1000 : 0;
      queue.push({ at: performance.now() + lag, devices: ev.devices });
      if (queue.length > 60) queue.shift();
    });
    const unFrame = onFrame(() => {
      const now = performance.now();
      while (queue.length && queue[0].at <= now) {
        for (const f of queue.shift()!.devices) {
          const card = cards.current.get(f.id); if (!card) continue;
          card.meter = { in: f.in ?? -120, out: f.out ?? -120, gr: f.gr || 0, corr: f.corr, side: f.side };
          if (f.post) card.tg = { post: f.post, pre: f.pre || null };
          card.hist.push({ in: f.in ?? -120, out: f.out ?? -120, gr: f.gr || 0 }); if (card.hist.length > 260) card.hist.shift();
          card.lastProbe = now; card.faded = false;
        }
      }
      for (const card of cards.current.values()) {
        const age = now - card.lastProbe;
        if (card.meter && age > 300 && !card.faded) {
          // the engine went quiet: let the displays fall back instead of freezing on the last frame
          card.faded = true; card.meter = { ...card.meter, in: -120, out: -120, gr: 0 };
          if (card.tg) card.tg = { post: card.tg.post.map(() => -120), pre: card.tg.pre && card.tg.pre.map(() => -120) };
        }
        const isLive = age < 2500;
        for (const hr of card.heroes) if (card.dirty || hr.anim || (hr.live && isLive)) hr.draw();
        card.dirty = false;
        const out = card.meter ? card.meter.out : -120;
        card.lsm = Math.max(out, (card.lsm ?? -120) - 1.5);
        const pct = clamp((card.lsm + 60) / 66, 0, 1) * 100;
        if (card.lvl && pct !== card.lpct) { card.lpct = pct; card.lvl.style.width = pct.toFixed(1) + '%'; card.lvl.style.background = card.lsm > 0 ? DC.err : card.lsm > -6 ? DC.warn : DC.ok; }
      }
    });
    return () => { unProbe(); unFrame(); };
  }, []);

  if (!project) return null;
  const effects = t?.effects.length || 0;
  return (
    <div className={'rack' + (mobile ? ' stacked' : '')}>
      <div className="rack-bar">
        <Text size="xs" c="dimmed">Devices on</Text>
        <NativeSelect size="xs" value={selTrack || ''} onChange={(e) => selectTrack(e.currentTarget.value)} aria-label="Track"
          data={project.tracks.map((x) => ({ value: x.id, label: x.name }))} style={{ minWidth: 140 }}
          leftSection={t ? <span style={{ width: 8, height: 8, borderRadius: 4, background: t.color || 'var(--faint)', display: 'block' } as CSSProperties} /> : undefined} />
      </div>
      <div className="rack-cards">
        {!t ? <Text c="dimmed" size="sm" p="md">Select a track.</Text> : <>
          {shown.map(({ card, spec }) => {
            const index = spec.instrument ? -1 : t.effects.findIndex((d) => d.id === card.id);
            return <DeviceCard key={card.id} card={card} t={t} index={index} count={effects} spec={spec} />;
          })}
          <AddCard t={t} />
        </>}
      </div>
    </div>
  );
}
