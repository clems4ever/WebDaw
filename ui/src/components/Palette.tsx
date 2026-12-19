// Command palette (Ctrl+K): every action by name, or a raw JSON command (or array of commands)
// applied as one undo step.
import { useMemo, useState } from 'react';
import { Kbd, Text } from '@mantine/core';
import { Spotlight, type SpotlightActionData } from '@mantine/spotlight';
import { IconSearch } from '@tabler/icons-react';
import { get, set, useDaw } from '../state/store';
import { connectMidi } from '../state/midi';
import {
  addTrack, transportCall, cmd, copyClip, doRender, duplicateClip, findClip, importAudio, openComment, pasteClip, play, redo, selectionTarget,
  setCommentsOpen, setTab, setWebhook, splitClip, stop, toggleClipMute, toggleLoop, toggleRecord, track, undo, zoomToFit, arrangeWidth,
} from '../state/actions';
import { errMsg, toast } from '../lib/ui';

type A = { name: string; hint?: string; group?: string; run: () => unknown };

function actions(): A[] {
  const s = get();
  const a: A[] = [
    { name: 'Play / stop', hint: 'Space', run: () => (s.playing ? stop() : play()) },
    { name: 'Render song to WAV', run: doRender },
    { name: 'Undo', hint: 'Ctrl+Z', run: () => undo(false) }, { name: 'Redo', hint: 'Ctrl+Shift+Z', run: redo },
    { name: 'Toggle loop', run: toggleLoop },
    { name: 'Comment on the selection (sent to the webhook)', run: () => openComment(selectionTarget()) },
    { name: 'Set the webhook address comments are sent to', run: setWebhook },
    { name: s.commentsOpen ? 'Hide comments' : 'Show comments (what was said about the song, with links back)', run: () => setCommentsOpen(!s.commentsOpen) },
    { name: 'Show mixer (faders, sends and routing for every track)', run: () => setTab('mixer') },
    { name: 'Show all automation (every lane of the song on one timeline)', run: () => { set({ autoView: 'all' }); setTab('auto'); } },
    { name: 'Add drum track', group: 'Tracks', run: () => addTrack('drums') }, { name: 'Add audio track', group: 'Tracks', run: () => addTrack('audio') }, { name: 'Add bus track', group: 'Tracks', run: () => addTrack('bus') },
    { name: 'Import audio (WAV) to selected audio track', run: importAudio },
    { name: s.recording ? 'Stop recording' : 'Record microphone to selected audio track', hint: 'R', run: toggleRecord },
    { name: 'Connect MIDI keyboards and controllers (they play the selected instrument track)', run: () => connectMidi() },
    { name: 'Stop all sound (panic)', run: () => transportCall({ action: 'panic' }) },
    { name: 'Zoom to fit song', run: () => zoomToFit(arrangeWidth()) },
  ];
  const synth = s.registry?.devices.find((d) => d.kind === 'synth');
  for (const p of synth?.presets || []) a.push({ name: `Add synth track: ${String(p[0]).replace(/_/g, ' ')}`, group: 'Tracks', run: () => addTrack('synth', String(p[0])) });
  const t = track(s.sel.track);
  if (t) for (const d of s.registry?.devices.filter((d) => !d.instrument) || []) a.push({ name: `Add ${d.kind} to ${t.name}`, hint: 'effect', group: 'Effects', run: () => { cmd({ cmd: 'add_device', track: t.id, kind: d.kind }); setTab('devices'); } });
  if (s.clipboard) a.push({ name: `Paste clip “${s.clipboard.clip.name}” at the playhead`, hint: 'Ctrl+V', group: 'Clip', run: () => pasteClip() });
  if (s.sel.clip) {
    const [, c] = findClip(s.sel.clip);
    a.push({ name: 'Copy selected clip', hint: 'Ctrl+C', group: 'Clip', run: () => copyClip() }, { name: 'Cut selected clip', hint: 'Ctrl+X', group: 'Clip', run: () => copyClip(true) });
    a.push({ name: 'Duplicate selected clip', hint: 'Ctrl+D', group: 'Clip', run: duplicateClip }, { name: 'Delete selected clip', hint: 'Del', group: 'Clip', run: () => cmd({ cmd: 'remove_clip', clip: s.sel.clip }) });
    if (c) a.push({ name: 'Split selected clip at playhead', hint: 'S', group: 'Clip', run: splitClip }, { name: c.muted ? 'Unmute selected clip' : 'Mute selected clip', hint: '0', group: 'Clip', run: toggleClipMute });
    if (c && !c.audio) a.push(
      { name: c.loop_length ? 'Stop looping selected clip' : 'Loop selected clip content (first bar)', group: 'Clip', run: () => cmd({ cmd: 'set_clip', clip: c.id, loop: c.loop_length ? null : '1b' }) },
      { name: 'Transpose selected clip +12', group: 'Clip', run: () => cmd({ cmd: 'edit_notes', clip: c.id, transpose: 12 }) },
      { name: 'Transpose selected clip -12', group: 'Clip', run: () => cmd({ cmd: 'edit_notes', clip: c.id, transpose: -12 }) },
      { name: 'Quantize selected clip to 1/16', group: 'Clip', run: () => cmd({ cmd: 'edit_notes', clip: c.id, quantize: '1/16' }) },
    );
  }
  return a;
}

function applyJson(q: string) {
  try { const v = JSON.parse(q); cmd(...(Array.isArray(v) ? v : [v])); } catch (e) { toast('Not valid JSON: ' + errMsg(e), 'err'); }
}

export function Palette() {
  const [query, setQuery] = useState('');
  const [list, setList] = useState<A[]>([]);
  const mobile = useDaw((s) => s.mobile);
  const json = /^\s*[[{]/.test(query);
  const data: SpotlightActionData[] = useMemo(() => {
    if (json) return [{ id: 'json', label: 'Apply as command(s)', description: 'Sent to the server as one undo step', onClick: () => applyJson(query), rightSection: <Kbd size="xs">Enter</Kbd> }];
    return list.map((a, i) => ({ id: String(i), label: a.name, onClick: () => { a.run(); }, rightSection: a.hint ? <Text size="xs" c="dimmed">{a.hint}</Text> : undefined }));
  }, [list, json, query]);
  return (
    <Spotlight
      actions={data} query={query} onQueryChange={setQuery} shortcut={['mod + K']} fullScreen={mobile}
      onSpotlightOpen={() => { setQuery(''); setList(actions()); }}
      filter={(q, acts) => {
        if (/^\s*[[{]/.test(q)) return acts;
        const words = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
        return (acts as SpotlightActionData[]).filter((a) => words.every((w) => String(a.label).toLowerCase().includes(w)));
      }}
      limit={60} scrollable maxHeight={420} highlightQuery
      nothingFound="No matching action"
      searchProps={{ leftSection: <IconSearch size={18} />, placeholder: 'Type an action, or paste a JSON command like {"cmd":"set_project","tempo":96}' }}
    />
  );
}
