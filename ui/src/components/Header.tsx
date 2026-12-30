import { useEffect, useMemo, useRef, useState } from 'react';
import { MidiButton, MidiPanel } from './Midi';
import { ActionIcon, Avatar, Badge, Box, Button, Divider, Drawer, Group, Indicator, Menu, Popover, Stack, Switch, Text, TextInput, Tooltip, UnstyledButton } from '@mantine/core';
import { useLocation } from 'wouter';
import { useStore } from 'zustand';
import type { MixSession } from '../state/mix';
import { spotlight } from '@mantine/spotlight';
import {
  IconArrowBackUp, IconArrowForwardUp, IconBooks, IconDots, IconUserPlus, IconDownload, IconLayoutGrid, IconUsers, IconHeadphones, IconHeadphonesOff, IconHelp, IconMenu2, IconMessages,
  IconPlayerPauseFilled, IconPlayerPlayFilled, IconPlayerStopFilled, IconRepeat, IconSearch, IconWaveSine, IconLayoutRows,
} from '@tabler/icons-react';
import { get, onFrame, set, useDaw } from '../state/store';
import { audioOff, audioOn, cmd, doRender, nowTick, redo, setCommentsOpen, stop, toggleLoop, toggleMix, togglePlay, toggleRecord, undo } from '../state/actions';
import { PPQ, meter } from '../lib/util';
import { openHelp } from './Help';
import { MonitorVolume } from './MonitorVolume';
import { UserMenu, initials } from './account/UserMenu';
import { HomeMark } from './account/TopBar';
import { ProjectCover } from './ProjectCover';
import { renameProject } from '../state/session';
import { errMsg, toast } from '../lib/ui';
import './header.css';

/** bar.beat.sixteenth and minutes:seconds of a tick. */
function readout(tick: number) {
  const p = get().project!; const m = meter(p);
  const bar = Math.floor(tick / m.bar), beat = Math.floor((tick - bar * m.bar) / m.beat), six = Math.floor((tick - bar * m.bar - beat * m.beat) / (PPQ / 4));
  const sec = tick / PPQ * 60 / p.tempo, mm = Math.floor(sec / 60), ss = sec - mm * 60;
  return { pos: `${bar + 1}.${beat + 1}.${six + 1}`, time: `${String(mm).padStart(2, '0')}:${ss.toFixed(1).padStart(4, '0')}` };
}

/** Position and time of the playhead, updated every frame without re-rendering. */
function Position({ compact }: { compact?: boolean }) {
  const pos = useRef<HTMLDivElement>(null), time = useRef<HTMLDivElement>(null);
  useEffect(() => onFrame(() => {
    if (!get().project) return;
    const r = readout(get().mix?.position() ?? nowTick());
    if (pos.current && pos.current.textContent !== r.pos) pos.current.textContent = r.pos;
    if (time.current && time.current.textContent !== r.time) time.current.textContent = r.time;
  }), []);
  return (
    <div className="lcd-cell lcd-pos" title="Position (bar.beat.sixteenth) and time">
      <div ref={pos} className="lcd-big num">1.1.1</div>
      {!compact && <div ref={time} className="lcd-small num">00:00.0</div>}
    </div>
  );
}

/** A number in the display that turns into a field when clicked (or dragged up and down). */
function LcdNumber({ label, value, min, max, onCommit, title }: { label: string; value: number; min: number; max: number; onCommit: (v: number) => void; title: string }) {
  const [edit, setEdit] = useState(false);
  const [v, setV] = useState(String(value));
  const drag = useRef<{ y: number; v: number; moved: boolean } | null>(null);
  const [live, setLive] = useState<number | null>(null);
  useEffect(() => { if (!edit) setV(String(value)); }, [value, edit]);
  const commit = () => { setEdit(false); const n = parseFloat(v); if (Number.isFinite(n) && n !== value) onCommit(Math.max(min, Math.min(max, Math.round(n * 100) / 100))); };
  if (edit) return (
    <div className="lcd-cell">
      <input className="lcd-input num" autoFocus value={v} onChange={(e) => setV(e.currentTarget.value)} onBlur={commit} inputMode="decimal"
        onKeyDown={(e) => { if (e.key === 'Enter') commit(); if (e.key === 'Escape') { setV(String(value)); setEdit(false); } e.stopPropagation(); }} />
      <div className="lcd-small">{label}</div>
    </div>
  );
  return (
    <UnstyledButton className="lcd-cell lcd-btn" title={title}
      onPointerDown={(e) => { drag.current = { y: e.clientY, v: value, moved: false }; (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId); }}
      onPointerMove={(e) => { const d = drag.current; if (!d) return; const dy = d.y - e.clientY; if (!d.moved && Math.abs(dy) < 4) return; d.moved = true; setLive(Math.max(min, Math.min(max, Math.round(d.v + dy / 4)))); }}
      onPointerUp={() => { const d = drag.current; drag.current = null; if (!d) return; if (!d.moved) { setEdit(true); return; } if (live !== null && live !== value) onCommit(live); setLive(null); }}>
      <div className="lcd-mid num">{live ?? value}</div>
      <div className="lcd-small">{label}</div>
    </UnstyledButton>
  );
}

function Display({ compact }: { compact?: boolean }) {
  const tempo = useDaw((s) => s.project!.tempo), sig = useDaw((s) => s.project!.time_sig);
  const bars = useDaw((s) => Math.round(s.project!.length / meter(s.project!).bar));
  return (
    <div className="lcd">
      <Position compact={compact} />
      {!compact && <>
        <div className="lcd-sep" />
        <LcdNumber label="BPM" value={tempo} min={20} max={400} title={`Tempo (${sig[0]}/${sig[1]}) · click to type, drag up or down`} onCommit={(v) => cmd({ cmd: 'set_project', tempo: v })} />
        <LcdNumber label="Bars" value={bars} min={1} max={999} title="Song length · click to type, drag up or down" onCommit={(v) => cmd({ cmd: 'set_project', length: `${Math.max(1, Math.round(v))}b` })} />
      </>}
    </div>
  );
}

function Transport({ big }: { big?: boolean }) {
  const mix = useDaw(s => s.mix), playing = useDaw(s => s.playing), loop = useDaw(s => !!s.loop);
  return mix ? <PrivateTransport mix={mix} big={big} /> : <Buttons playing={playing} loop={loop} big={big} />;
}
function PrivateTransport({ mix, big }: { mix: MixSession; big?: boolean }) {
  const playing = useStore(mix.state, s => s.playing), loop = useStore(mix.state, s => s.loop);
  return <Buttons playing={playing} loop={loop} big={big} preview />;
}
function Buttons({ big, playing, loop, preview }: { big?: boolean; playing: boolean; loop: boolean; preview?: boolean }) {
  const recording = useDaw(s => s.recording);
  const sz = big ? 40 : 30, ic = big ? 18 : 15;
  return (
    <div className="transport">
      <Tooltip label="Stop"><ActionIcon size={sz} onClick={() => stop()} aria-label="Stop"><IconPlayerStopFilled size={ic - 1} /></ActionIcon></Tooltip>
      <Tooltip label={playing ? 'Pause (Space)' : 'Play (Space)'}>
        <ActionIcon size={sz} radius="xl" variant="filled" className={'play' + (playing ? ' on' : '')} onClick={togglePlay} aria-label={playing ? 'Pause' : 'Play'}>
          {playing ? <IconPlayerPauseFilled size={ic} /> : <IconPlayerPlayFilled size={ic} style={{ marginLeft: 1 }} />}
        </ActionIcon>
      </Tooltip>
      {!preview && <Tooltip label="Record onto the selected track: a MIDI keyboard on an instrument track, the microphone on an audio track (R)"><ActionIcon size={sz} className={'rec' + (recording ? ' on' : '')} onClick={toggleRecord} aria-label="Record" aria-pressed={recording}><span className="rec-dot" /></ActionIcon></Tooltip>}
      <Tooltip label={preview ? 'Loop this slice or the whole mix' : 'Loop the selected clip, or the whole song'}><ActionIcon size={sz} className={'tgl' + (loop ? ' on' : '')} onClick={toggleLoop} aria-label="Loop" aria-pressed={loop}><IconRepeat size={ic} /></ActionIcon></Tooltip>
    </div>
  );
}

/** Back to the projects, and the project's name (the owner renames it in place). */
function Brand({ back = true }: { back?: boolean }) {
  const rev = useDaw((s) => s.project!.revision), ok = useDaw((s) => s.connected);
  const info = useDaw((s) => s.info);
  const name = info?.name ?? useDaw.getState().project!.name;
  const owner = info?.role === 'owner';
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(name);
  const save = async () => {
    setEditing(false);
    const n = draft.trim();
    if (!n || n === name || !info) { setDraft(name); return; }
    try { await renameProject(info.id, n); } catch (e) { toast(errMsg(e), 'err'); setDraft(name); }
  };
  const status = `${ok ? 'Saved' : 'Reconnecting…'} · revision ${rev}${owner ? ' · click to rename' : ''}`;
  return (
    <Group gap={6} wrap="nowrap" style={{ minWidth: 0 }}>
      {back && <><HomeMark label={false} /><span className="crumb-sep" aria-hidden>/</span></>}
      {info && <ProjectCover id={info.id} mini className="crumb-cover" />}
      {editing
        ? <TextInput size="xs" value={draft} autoFocus onChange={(e) => setDraft(e.currentTarget.value)} onBlur={save} aria-label="Project name" w={200}
            onKeyDown={(e) => { if (e.key === 'Enter') save(); if (e.key === 'Escape') { setDraft(name); setEditing(false); } e.stopPropagation(); }} />
        : <Tooltip label={status}>
            <Text className="hdr-name" fw={600} truncate style={owner ? { cursor: 'text' } : undefined}
              onClick={() => { if (owner) { setDraft(name); setEditing(true); } }}>{name}</Text>
          </Tooltip>}
      {!ok && <Tooltip label="Disconnected; reconnecting…"><span className="conn" /></Tooltip>}
    </Group>
  );
}

/** Live audio in this browser: on or off, and how loud. One button; the details in a popover. */
function Listen() {
  const audio = useDaw((s) => s.audioOn), muted = useDaw((s) => s.monitorMuted);
  return (
    <Popover position="bottom-end" width={260} shadow="lg" withinPortal>
      <Popover.Target>
        <Tooltip label={audio ? 'Listening in this browser' : 'Listen in this browser'}>
          <ActionIcon size={34} radius="xl" className={'tgl' + (audio && !muted ? ' on' : '')} aria-label="Listening">
            {audio ? <IconHeadphones size={18} /> : <IconHeadphonesOff size={18} />}
          </ActionIcon>
        </Tooltip>
      </Popover.Target>
      <Popover.Dropdown>
        <Stack gap="sm">
          <Switch label="Live audio" description="Hear the song in this browser" checked={audio} onChange={() => (audio ? audioOff() : audioOn())} />
          <Stack gap={6}><Text className="label">Listening volume</Text><MonitorVolume wide /></Stack>
          <Text size="xs" c="dimmed">Only for you, here: the song itself does not change.</Text>
        </Stack>
      </Popover.Dropdown>
    </Popover>
  );
}

/** Editing and tools, out of the way: undo and redo, every action, the library, export, help. */
function More() {
  const canUndo = useDaw((s) => s.canUndo), canRedo = useDaw((s) => s.canRedo);
  const mod = /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘' : 'Ctrl';
  const hint = (k: string) => <Text size="xs" c="dimmed" className="num">{k}</Text>;
  return (
    <Menu position="bottom-end" width={240} withinPortal>
      <Menu.Target>
        <Tooltip label="More"><ActionIcon size={34} radius="xl" aria-label="More"><IconDots size={18} /></ActionIcon></Tooltip>
      </Menu.Target>
      <Menu.Dropdown>
        <Menu.Item leftSection={<IconArrowBackUp size={15} />} rightSection={hint(`${mod} Z`)} disabled={!canUndo} onClick={() => undo(false)}>Undo</Menu.Item>
        <Menu.Item leftSection={<IconArrowForwardUp size={15} />} rightSection={hint(`${mod} ⇧ Z`)} disabled={!canRedo} onClick={redo}>Redo</Menu.Item>
        <Menu.Divider />
        <Menu.Item leftSection={<IconSearch size={15} />} rightSection={hint(`${mod} K`)} onClick={() => spotlight.open()}>All actions</Menu.Item>
        <Menu.Item leftSection={<IconBooks size={15} />} onClick={() => set({ libraryOpen: true })}>Sample library</Menu.Item>
        <Menu.Item leftSection={<IconDownload size={15} />} onClick={doRender}>Export to WAV</Menu.Item>
        <Menu.Divider />
        <Menu.Item leftSection={<IconHelp size={15} />} rightSection={hint('?')} onClick={openHelp}>Gestures &amp; shortcuts</Menu.Item>
      </Menu.Dropdown>
    </Menu>
  );
}

/** Who works on the project, and the way to manage them: one chip with the contributors'
 *  faces (when there are others) and "Share". */
function Share() {
  const all = useDaw((s) => s.members);
  const members = useMemo(() => all.filter((m) => !m.pending), [all]);
  const pid = useDaw((s) => s.pid);
  const label = members.length > 1 ? `Share · ${members.length} contributors` : 'Share this project';
  return (
    <Tooltip label={label}>
      <UnstyledButton className="share" onClick={() => set({ sharing: pid })} aria-label="Share">
        {members.length > 1 && (
          <Avatar.Group spacing={7} className="share-faces">
            {members.slice(0, 3).map((m) => <Avatar key={m.id} size={24} radius="xl" src={m.picture || undefined} color="accent" title={`${m.name || m.email} · ${m.role}`}>{initials(m.name, m.email)}</Avatar>)}
            {members.length > 3 && <Avatar size={24} radius="xl">+{members.length - 3}</Avatar>}
          </Avatar.Group>
        )}
        <IconUserPlus size={16} className="share-icon" />
        <span className="share-label">Share</span>
      </UnstyledButton>
    </Tooltip>
  );
}

export function Header({ mobile }: { mobile: boolean }) {
  const canUndo = useDaw((s) => s.canUndo), canRedo = useDaw((s) => s.canRedo), audio = useDaw((s) => s.audioOn);
  const pid = useDaw((s) => s.pid);
  const [, go] = useLocation();
  const openComments = useDaw((s) => s.comments.filter((c) => c.reaction?.reaction !== 'cleared').length);
  const [menu, setMenu] = useState(false);
  const mix = useDaw(s => !!s.mix), recording = useDaw(s => s.recording);
  const toggle = <Button size="xs" radius="xl" variant={mix ? 'light' : 'default'} className="mix-toggle" disabled={recording}
    aria-label={mix ? 'Arrangement' : 'Full mix'} aria-pressed={mix} onClick={() => { setMenu(false); toggleMix(); }}>
    {mix ? <IconLayoutRows size={16} /> : <IconWaveSine size={16} />}<span>{mix ? 'Arrangement' : 'Full mix'}</span>
  </Button>;

  if (mobile) {
    return (
      <header className="hdr hdr-m">
        <HomeMark label={false} />
        <Transport big />
        <Display compact />
        <Box style={{ flex: 1 }} />
        <Indicator disabled={!openComments} label={openComments} size={16} color="accent" offset={5}>
          <ActionIcon size={40} onClick={() => setMenu(true)} aria-label="Menu"><IconMenu2 size={21} /></ActionIcon>
        </Indicator>
        <Drawer opened={menu} onClose={() => setMenu(false)} position="right" size="86%" title={<Brand back={false} />} styles={{ content: { background: 'var(--bg2)' }, header: { background: 'var(--bg2)' } }}>
          <Stack gap="lg">
            <Display />
            {toggle}
            <Group gap="xs" grow>
              <Button leftSection={<IconArrowBackUp size={16} />} disabled={!canUndo} onClick={() => undo(false)}>Undo</Button>
              <Button leftSection={<IconArrowForwardUp size={16} />} disabled={!canRedo} onClick={redo}>Redo</Button>
            </Group>
            {!mix && <Group gap="xs" grow>
              <Button leftSection={audio ? <IconHeadphones size={16} /> : <IconHeadphonesOff size={16} />} onClick={() => (audio ? audioOff() : audioOn())} color={audio ? 'accent' : undefined} variant={audio ? 'light' : 'default'}>{audio ? 'Audio on' : 'Audio off'}</Button>
            </Group>}
            <Stack gap={4}><Text className="label">Listening volume</Text><MonitorVolume wide /></Stack>
            <Divider />
            <Stack gap={6}><Text className="label">MIDI</Text><MidiPanel /></Stack>
            <Divider />
            <Stack gap={4}>
              <Button variant="subtle" color="gray" justify="flex-start" leftSection={<IconLayoutGrid size={17} />} onClick={() => { setMenu(false); go('/'); }}>Projects</Button>
              <Button variant="subtle" color="gray" justify="flex-start" leftSection={<IconUsers size={17} />} onClick={() => { setMenu(false); set({ sharing: pid }); }}>Contributors</Button>
              <Button variant="subtle" color="gray" justify="flex-start" leftSection={<IconBooks size={17} />} onClick={() => { setMenu(false); set({ libraryOpen: true }); }}>Sample library</Button>
              <Button variant="subtle" color="gray" justify="flex-start" leftSection={<IconMessages size={17} />} rightSection={openComments ? <Badge size="sm" circle color="accent">{openComments}</Badge> : null} onClick={() => { setMenu(false); setCommentsOpen(true); }}>Comments</Button>
              <Button variant="subtle" color="gray" justify="flex-start" leftSection={<IconSearch size={17} />} onClick={() => { setMenu(false); spotlight.open(); }}>All actions</Button>
              <Button variant="subtle" color="gray" justify="flex-start" leftSection={<IconDownload size={17} />} onClick={() => { setMenu(false); doRender(); }}>Export to WAV</Button>
              <Button variant="subtle" color="gray" justify="flex-start" leftSection={<IconHelp size={17} />} onClick={() => { setMenu(false); openHelp(); }}>Gestures &amp; shortcuts</Button>
            </Stack>
            <Divider />
            <Group justify="space-between"><Text size="sm" c="dimmed">Account</Text><UserMenu size={34} /></Group>
          </Stack>
        </Drawer>
      </header>
    );
  }

  return (
    <header className="hdr">
      <div className="hdr-side"><Brand /></div>
      <div className="hdr-center"><Transport /><Display /></div>
      <div className="hdr-side hdr-right">
        <MidiButton />
        {toggle}
        {mix ? <MonitorVolume /> : <Listen />}
        <Share />
        <More />
        <UserMenu size={32} />
      </div>
    </header>
  );
}
