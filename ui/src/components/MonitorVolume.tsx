// How loud the live audio plays in this browser: for whoever is listening here, on their
// headphones or speakers. It does not change the song (that is the master fader).
import { ActionIcon, Group, Slider, Text, Tooltip } from '@mantine/core';
import { IconVolume, IconVolume2, IconVolumeOff } from '@tabler/icons-react';
import { useDaw } from '../state/store';
import { setMonitorVolume, toggleMonitorMute } from '../state/actions';

export function MonitorVolume({ wide = false }: { wide?: boolean }) {
  const volume = useDaw((s) => s.monitorVolume), muted = useDaw((s) => s.monitorMuted), audio = useDaw((s) => s.audioOn || !!s.mix);
  const silent = muted || volume === 0;
  const Icon = silent ? IconVolumeOff : volume < 50 ? IconVolume2 : IconVolume;
  const size = wide ? 36 : 28;
  return (
    <Group gap={wide ? 10 : 4} wrap="nowrap" className={'monitor' + (silent ? ' silent' : '')} data-off={!audio || undefined}
      onWheel={(e) => { if (e.deltaY) setMonitorVolume(volume + (e.deltaY < 0 ? 5 : -5)); }}>
      <Tooltip label={silent ? 'Unmute' : 'Mute this browser'}>
        <ActionIcon size={size} onClick={toggleMonitorMute} aria-label={muted ? 'Unmute' : 'Mute'} aria-pressed={muted}>
          <Icon size={wide ? 20 : 16} />
        </ActionIcon>
      </Tooltip>
      <Tooltip label="Listening volume in this browser · does not change the song" disabled={wide}>
        <Slider aria-label="Listening volume" value={muted ? 0 : volume} onChange={setMonitorVolume}
          min={0} max={100} step={1} label={(v) => `${v}%`} size={wide ? 6 : 4} thumbSize={wide ? 18 : 11}
          w={wide ? undefined : 84} style={wide ? { flex: 1 } : undefined} color={silent ? 'gray' : 'accent'} />
      </Tooltip>
      {wide && <Text size="sm" c="dimmed" className="num" w={40} ta="right">{muted ? 'muted' : `${volume}%`}</Text>}
    </Group>
  );
}
