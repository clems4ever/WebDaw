// Shapes of what the server sends. Times inside a project are in ticks (PPQ per quarter note);
// commands take quarter-note beats instead (see `beats` in util.ts).

export interface Note { pitch: number; start: number; length: number; velocity: number }

export interface AudioRef {
  path: string;
  offset?: number; gain_db?: number; transpose?: number; stretch?: number; fade_in?: number; fade_out?: number;
}

export interface Clip {
  id: string; name: string; start: number; length: number;
  loop_length: number | null; muted: boolean; notes: Note[]; audio: AudioRef | null;
}

export interface Device {
  id: string; kind: string; bypass: boolean; params: Record<string, number>;
  sample?: unknown; sidechain?: string | null; patch?: string | null;
  [k: string]: unknown;
}

export interface AutoPoint { time: number; value: number; hold?: boolean }
export interface AutoLane { target: string; points: AutoPoint[] }
export interface Send { target: string; gain_db: number }

export type TrackKind = 'instrument' | 'audio' | 'bus' | 'master';

export interface Track {
  id: string; name: string; kind: TrackKind; color?: string;
  volume_db: number; pan: number; mute: boolean; solo: boolean;
  output: string | null; sends: Send[];
  instrument: Device | null; effects: Device[];
  clips: Clip[]; automation: AutoLane[];
}

export interface Project {
  name: string; revision: number; tempo: number; time_sig: [number, number];
  length: number; sample_rate: number; tracks: Track[];
}

export interface ParamSpec {
  name: string; min: number; max: number; default: number; unit?: string; desc?: string; options?: string[];
}
export interface DeviceSpec {
  kind: string; desc?: string; instrument?: boolean; params: ParamSpec[];
  presets?: [string, ...unknown[]][];
  [k: string]: unknown;
}
export interface Registry { devices: DeviceSpec[]; commands?: unknown }

export interface HistoryEntry { revision: number; actor: string; label: string; time: number }

export interface Reaction { reaction: 'eyes' | 'cleared' | string; by: string; time: number }
export interface CommentTarget {
  kind: string; label: string;
  track?: string; clip?: string; name?: string; device?: string; param?: string;
  params?: Record<string, number>;
  from?: number; to?: number; at?: number;
  notes?: { pitch: number; start: number; length: number; velocity: number; name?: string }[];
  [k: string]: unknown;
}
export interface CommentContext {
  playhead?: number; tab?: string;
  selection?: { track: string | null; clip: string | null; loop: [number, number] | null };
}
export interface Comment {
  id: string; text: string; author: string; time: number; revision?: number;
  target?: CommentTarget; context?: CommentContext; reaction?: Reaction | null;
  /** What the receiver answered: what it changed, or why it changed nothing. */
  reply?: { text: string; by: string; time: number } | null;
  /** The song was saved when the comment was made, so it can be put back to that state. */
  checkpoint?: boolean;
  /** Set once someone has put the song back to the comment's checkpoint. */
  reverted?: { by: string; time: number; revision?: number } | null;
}

export interface Peaks { seconds: number; peaks: number[] }

/** One probe reading of a watched device (see the README's "Live device data"). */
export interface ProbeReading {
  id: string; in?: number; out?: number; gr?: number; corr?: number; side?: number;
  pre?: number[]; post?: number[];
  [k: string]: unknown;
}

export type Tab = 'mixer' | 'devices' | 'roll' | 'auto' | 'history' | 'agents';
