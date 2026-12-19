// MIDI keyboards and controllers: the header's button and the panel behind it (the phone menu
// shows the same panel). It lists what the browser sees, lights each device as it plays, says
// which track it plays, and holds the recording grid.
import { useEffect, useRef } from 'react';
import { ActionIcon, Button, Indicator, Popover, SegmentedControl, Stack, Switch, Text, Tooltip } from '@mantine/core';
import { IconPiano } from '@tabler/icons-react';
import { get, onFrame, useDaw } from '../state/store';
import { QUANTIZE, connectMidi, midiTarget, setDeviceEnabled, setQuantize } from '../state/midi';
import { localGap, setLocalMonitor } from '../state/local';

/** A light that flashes while a device sends notes or controls. */
function Light({ id }: { id?: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => onFrame((now) => {
    const seen = get().midiSeen;
    const last = id ? seen[id] ?? 0 : Math.max(0, ...Object.values(seen));
    ref.current?.classList.toggle('lit', now - last < 140);
  }), [id]);
  return <span ref={ref} className="midi-light" aria-hidden />;
}

export function MidiPanel() {
  const status = useDaw((s) => s.midiStatus), devices = useDaw((s) => s.midiDevices), off = useDaw((s) => s.midiOff);
  const q = useDaw((s) => s.midiQuantize), loop = useDaw((s) => !!s.loop);
  useDaw((s) => s.sel.track); useDaw((s) => s.project);
  const target = midiTarget();
  const wanted = useDaw((s) => s.localMonitor), problem = useDaw((s) => s.localProblem);
  const gap = target ? localGap(target) : '';
  if (status === 'unsupported') return <Text size="sm">This browser has no Web MIDI. Use Chrome, Edge or Firefox to play and record from a MIDI keyboard.</Text>;
  if (status !== 'on') {
    return (
      <Stack gap="sm">
        <Text size="sm">Play and record with a MIDI keyboard or pad controller plugged into this computer.</Text>
        <Button onClick={() => connectMidi()} leftSection={<IconPiano size={16} />}>Connect MIDI devices</Button>
        {status === 'denied' && <Text size="xs" c="dimmed">MIDI was refused for this site. Allow it in the site settings (the icon left of the address), then try again.</Text>}
      </Stack>
    );
  }
  const connected = devices.filter((d) => d.connected);
  return (
    <Stack gap="sm">
      <Text className="label">Devices</Text>
      {connected.length === 0 && <Text size="sm" c="dimmed">No MIDI device is connected. Plug one in: it shows up here.</Text>}
      {connected.map((d) => (
        <div key={d.id} className="midi-dev">
          <Light id={d.id} />
          <div className="midi-name"><Text size="sm" fw={600} truncate>{d.name}</Text>{d.manufacturer && <Text size="xs" c="dimmed" truncate>{d.manufacturer}</Text>}</div>
          <Switch size="sm" checked={!off.includes(d.id)} onChange={(e) => setDeviceEnabled(d.id, e.currentTarget.checked)} aria-label={`Use ${d.name}`} />
        </div>
      ))}
      <Text size="sm">{target ? <>Plays <b>{target.name}</b>, the selected track.</> : 'Select an instrument track to play it.'}</Text>
      <Switch size="sm" checked={wanted} onChange={(e) => setLocalMonitor(e.currentTarget.checked)} label="Play in this browser"
        description={!wanted ? 'Live notes go through the server: everyone listening hears them, a moment later.'
          : problem ? `Not available here: ${problem}. Live notes go through the server.`
          : gap ? `${target!.name} goes through the server: ${gap}.`
          : 'The instrument runs right here, so notes sound as you play them. Others listening do not hear your live playing.'} />
      <Text className="label">Recording</Text>
      <Text size="xs" c="dimmed">
        {loop ? 'Press ● (or R) on an instrument track: every pass of the loop is added on top of the last.'
          : 'Set a loop, then press ● (or R) on an instrument track to record it pass after pass. Without a loop, recording runs until you stop.'}
      </Text>
      <div>
        <Text size="xs" mb={4}>Snap notes to</Text>
        <SegmentedControl size="xs" fullWidth value={q} onChange={setQuantize} data={QUANTIZE.map((x) => x.label)} aria-label="Snap recorded notes to" />
      </div>
    </Stack>
  );
}

export function MidiButton() {
  const status = useDaw((s) => s.midiStatus), n = useDaw((s) => s.midiDevices.filter((d) => d.connected).length);
  const label = status === 'on' ? (n ? `MIDI: ${n} device${n > 1 ? 's' : ''} connected` : 'MIDI: no device connected') : 'MIDI keyboards and controllers';
  return (
    <Popover position="bottom-end" width={300} shadow="lg" withinPortal>
      <Popover.Target>
        <Tooltip label={label}>
          <Indicator disabled={!(status === 'on' && n)} size={8} offset={6} color="teal" withBorder>
            <ActionIcon size={34} radius="xl" className={'tgl midi-btn' + (status === 'on' && n ? ' on' : '')} aria-label="MIDI">
              <IconPiano size={18} />
              {status === 'on' && n > 0 && <Light />}
            </ActionIcon>
          </Indicator>
        </Tooltip>
      </Popover.Target>
      <Popover.Dropdown><MidiPanel /></Popover.Dropdown>
    </Popover>
  );
}
