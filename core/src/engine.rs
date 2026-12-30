//! The audio engine: turns a project into audio, block by block.
//!
//! The same engine is used for live playback and for offline rendering. Note events are
//! sample-accurate (blocks are split at event boundaries); automation and fader moves are
//! evaluated once per block (at most 64 samples) and ramped.

use crate::dsp::*;
use crate::effects::{create_effect_with, Effect, FxCtx};
use crate::instruments::{create_instrument_with, sinc_table, AudioData, Instrument};
use crate::model::*;
use crate::time::PPQ;
use std::collections::HashMap;
use std::f64::consts::PI;
use crate::files::{Dir, Files};
use std::path::PathBuf;
use std::sync::Arc;

/// Control-rate block: automation, fader ramps and device params update at this granularity.
pub const BLOCK: usize = 64;
/// Tracks are rendered a chunk at a time so parallel work units are large enough to pay off.
pub const CHUNK: usize = 1024;

struct RtFx {
    id: String,
    kind: String,
    dev: Box<dyn Effect>,
    state: Option<String>,
    bypass: bool,
    key: Option<usize>,
    tap: Option<Box<Tap>>,
}

/// Samples kept per tap for the spectrum (a power of two).
const TAP_N: usize = 8192;
/// Log-spaced spectrum points sent to the UI, 20 Hz to 20 kHz.
pub const TAP_BANDS: usize = 128;

/// Listens to one device for the UI: levels in and out, gain reduction, stereo correlation and
/// (when asked) the signal before and after it for a spectrum. Only the live engine has taps;
/// they never change the audio.
struct Tap {
    fft: bool,
    pre: Vec<f32>,
    post: Vec<f32>,
    w: usize,
    in_peak: f64,
    out_peak: f64,
    gr: f64,
    ll: f64,
    rr: f64,
    lr: f64,
    fresh: bool,
}

impl Tap {
    fn new(fft: bool) -> Box<Tap> {
        let n = if fft { TAP_N } else { 0 };
        Box::new(Tap { fft, pre: vec![0.0; n], post: vec![0.0; n], w: 0, in_peak: 0.0, out_peak: 0.0, gr: 0.0, ll: 0.0, rr: 0.0, lr: 0.0, fresh: false })
    }

    fn pre(&mut self, buf: &[Frame]) {
        for (i, f) in buf.iter().enumerate() {
            self.in_peak = self.in_peak.max(f[0].abs()).max(f[1].abs());
            if self.fft {
                self.pre[(self.w + i) & (TAP_N - 1)] = ((f[0] + f[1]) * 0.5) as f32;
            }
        }
    }

    fn post(&mut self, buf: &[Frame], gr: Option<f64>) {
        for (i, f) in buf.iter().enumerate() {
            self.out_peak = self.out_peak.max(f[0].abs()).max(f[1].abs());
            self.ll += f[0] * f[0];
            self.rr += f[1] * f[1];
            self.lr += f[0] * f[1];
            if self.fft {
                self.post[(self.w + i) & (TAP_N - 1)] = ((f[0] + f[1]) * 0.5) as f32;
            }
        }
        self.w = (self.w + buf.len()) & (TAP_N - 1);
        self.gr = self.gr.max(gr.unwrap_or(0.0));
        self.fresh = true;
    }

    /// What happened since the last call, as one JSON object; None if nothing was processed.
    fn frame(&mut self, id: &str, sr: f64, has_pre: bool) -> Option<serde_json::Value> {
        if !self.fresh {
            return None;
        }
        let db = |x: f64| (gain_to_db(x.max(1e-6)) * 10.0).round() / 10.0;
        let den = (self.ll * self.rr).sqrt();
        let corr = if den > 1e-12 { (self.lr / den * 100.0).round() / 100.0 } else { 1.0 };
        // share of the energy that is in the side (L-R) signal: 0 = mono, 0.5 = uncorrelated
        let total = self.ll + self.rr;
        let side = if total > 1e-12 { ((total - 2.0 * self.lr) / (2.0 * total) * 100.0).round() / 100.0 } else { 0.0 };
        let mut v = serde_json::json!({"id": id, "out": db(self.out_peak), "gr": (self.gr * 10.0).round() / 10.0, "corr": corr, "side": side});
        if has_pre {
            v["in"] = serde_json::json!(db(self.in_peak));
        }
        if self.fft {
            v["post"] = serde_json::json!(spectrum(&self.post, self.w, sr));
            if has_pre {
                v["pre"] = serde_json::json!(spectrum(&self.pre, self.w, sr));
            }
        }
        self.in_peak = 0.0;
        self.out_peak = 0.0;
        self.gr = 0.0;
        self.ll = 0.0;
        self.rr = 0.0;
        self.lr = 0.0;
        self.fresh = false;
        Some(v)
    }
}

/// Magnitude spectrum of the newest TAP_N samples of a ring, in whole dB (0 dB = a full-scale
/// sine), at TAP_BANDS log-spaced frequencies from 20 Hz to 20 kHz.
fn spectrum(ring: &[f32], w: usize, sr: f64) -> Vec<i32> {
    let mut re: Vec<f64> = (0..TAP_N).map(|i| ring[(w + i) & (TAP_N - 1)] as f64 * hann(i, TAP_N)).collect();
    let mut im = vec![0.0; TAP_N];
    fft(&mut re, &mut im);
    let power = |k: usize| re[k] * re[k] + im[k] * im[k];
    let freq = |b: f64| 20.0 * 1000f64.powf(b / (TAP_BANDS - 1) as f64);
    let bin = |f: f64| f * TAP_N as f64 / sr;
    let top = TAP_N / 2 - 1;
    // a Hann window halves the amplitude, and the energy of a real sine is split over two bins
    let scale = (4.0 / TAP_N as f64).powi(2);
    (0..TAP_BANDS)
        .map(|b| {
            let lo = bin(freq(b as f64 - 0.5));
            let hi = bin(freq(b as f64 + 0.5));
            let p = if hi - lo < 1.0 {
                // narrower than one bin (low frequencies): read between the two nearest bins
                let c = bin(freq(b as f64)).min(top as f64);
                let k = (c.floor() as usize).min(top - 1);
                let t = c - k as f64;
                power(k) * (1.0 - t) + power(k + 1) * t
            } else {
                let (a, z) = ((lo.ceil() as usize).min(top), (hi.floor() as usize).min(top));
                (a..=z.max(a)).map(power).fold(0.0, f64::max)
            };
            (10.0 * (p * scale).max(1e-12).log10()).round() as i32
        })
        .collect()
}

struct RtInst {
    id: String,
    kind: String,
    dev: Box<dyn Instrument>,
    /// Saved plugin state this instance was created with (part of its identity).
    state: Option<String>,
    sample: Option<String>,
    zones: Vec<Zone>,
    tap: Option<Box<Tap>>,
}

struct RtTrack {
    id: String,
    inst: Option<RtInst>,
    fx: Vec<RtFx>,
    buf: Vec<Frame>,
    /// Post-effects, pre-fader copy used as a sidechain key (so mute/solo do not kill the key).
    pre: Vec<Frame>,
    is_key: bool,
    input: Vec<Frame>,
    pending_off: Vec<(i64, u8)>,
    events: Vec<Ev>,
    /// Seconds of CPU time spent rendering this track.
    cpu: f64,
    gain: [f64; 2],
    gain_init: bool,
    comp: [DelayLine; 2],
    comp_delay: usize,
    output_latency: usize,
    peak: [f64; 2],
    out: Option<usize>,
    sends: Vec<(usize, f64)>,
    /// Solo gating per route: whether the main output and each send are let through.
    out_open: bool,
    sends_open: Vec<bool>,
    /// A fader or pan control being dragged: dB and pan added to the track's own (or its lane's)
    /// until the project changes, which carries the value the drag ended on.
    live: [f64; 2],
}

#[derive(Clone, Copy)]
struct Ev {
    offset: usize,
    on: bool,
    pitch: u8,
    vel: u8,
}

pub struct Engine {
    pub sr: f64,
    project: Arc<Project>,
    files: Arc<dyn Files>,
    tracks: Vec<Option<RtTrack>>,
    order: Vec<usize>,
    master: usize,
    /// Timeline position in samples.
    pub pos: i64,
    pub playing: bool,
    /// Loop range in ticks.
    pub loop_range: Option<(i64, i64)>,
    /// Playback just started or moved: notes already sounding there are started too (chased).
    chase: bool,
    audio: HashMap<String, Option<Arc<AudioData>>>,
    /// Only use audio already prepared (inserted with `insert_audio`): never decode, resample or
    /// time-stretch here. Set in the browser's audio thread, where that work would stall playback
    /// for seconds; a worker prepares the audio instead (see `missing_audio`).
    pub prepared_only: bool,
    /// Lighter devices (no synth oversampling, 2x saturator) for machines that cannot keep up.
    /// Set before the project is synced: devices are created with it.
    pub light: bool,
    live: Vec<(String, u8, u8, bool)>,
    /// Processing order grouped into levels of mutually independent tracks.
    levels: Vec<Vec<usize>>,
    total_latency: usize,
    synced_rev: Option<u64>,
    /// Devices the UI is watching: (device id, whether it wants spectra).
    probes: Vec<(String, bool)>,
}

impl Engine {
    /// An engine reading the project's files from its folder.
    pub fn new(sr: f64, dir: PathBuf) -> Engine {
        Engine::with_files(sr, Arc::new(Dir(dir)))
    }

    /// An engine reading the project's files from `files` (in memory, in the browser).
    pub fn with_files(sr: f64, files: Arc<dyn Files>) -> Engine {
        Engine {
            sr,
            project: Arc::new(Project::new("empty")),
            files,
            tracks: vec![],
            order: vec![],
            master: 0,
            pos: 0,
            playing: false,
            loop_range: None,
            chase: false,
            audio: HashMap::new(),
            prepared_only: false,
            light: false,
            live: vec![],
            levels: vec![],
            total_latency: 0,
            synced_rev: None,
            probes: vec![],
        }
    }

    /// Choose which devices are watched for the UI (levels, gain reduction, spectra).
    pub fn set_probes(&mut self, probes: Vec<(String, bool)>) {
        self.probes = probes;
        self.apply_probes();
    }

    fn apply_probes(&mut self) {
        let probes = &self.probes;
        let fit = |id: &str, tap: &mut Option<Box<Tap>>| match probes.iter().find(|p| p.0 == id) {
            None => *tap = None,
            Some((_, fft)) => {
                if tap.as_ref().map(|t| t.fft != *fft).unwrap_or(true) {
                    *tap = Some(Tap::new(*fft));
                }
            }
        };
        for t in self.tracks.iter_mut().flatten() {
            if let Some(i) = t.inst.as_mut() {
                fit(&i.id, &mut i.tap);
            }
            for f in t.fx.iter_mut() {
                fit(&f.id, &mut f.tap);
            }
        }
    }

    /// Readings from the watched devices since the last call.
    pub fn probe_frames(&mut self) -> Vec<serde_json::Value> {
        let sr = self.sr;
        let mut out = vec![];
        for t in self.tracks.iter_mut().flatten() {
            if let Some(i) = t.inst.as_mut() {
                if let Some(v) = i.tap.as_mut().and_then(|tap| tap.frame(&i.id, sr, false)) {
                    out.push(v);
                }
            }
            for f in t.fx.iter_mut() {
                if let Some(v) = f.tap.as_mut().and_then(|tap| tap.frame(&f.id, sr, true)) {
                    out.push(v);
                }
            }
        }
        out
    }

    /// Set a device parameter on the running graph only, so a control can be heard while it
    /// is dragged. The project is untouched; the next project change restores its values.
    pub fn live_param(&mut self, device: &str, name: &str, v: f64) {
        for t in self.tracks.iter_mut().flatten() {
            if let Some(i) = t.inst.as_mut().filter(|i| i.id == device) {
                i.dev.set_param(name, v);
                return;
            }
            if let Some(f) = t.fx.iter_mut().find(|f| f.id == device) {
                f.dev.set_param(name, v);
                return;
            }
        }
    }

    /// Preview a track's fader and pan while they are dragged: `volume_db` and `pan` are added
    /// to what the project (or its automation) sets, until the next revision. A preview made
    /// against another revision than the one playing is stale (the drag already ended) and is
    /// ignored, so it can never stack on the committed value.
    pub fn live_track(&mut self, track: &str, revision: u64, volume_db: f64, pan: f64) {
        if self.synced_rev != Some(revision) {
            return;
        }
        if let Some(t) = self.tracks.iter_mut().flatten().find(|t| t.id == track) {
            t.live = [volume_db.clamp(-96.0, 96.0), pan.clamp(-2.0, 2.0)];
        }
    }

    pub fn samples_per_tick(&self) -> f64 {
        self.sr * 60.0 / (self.project.tempo * PPQ as f64)
    }

    /// The playhead in ticks. A tick rarely falls exactly on a sample (at 124 BPM one is about
    /// 24.2 samples), so seeking to a bar lands a fraction of a tick early; a position within half
    /// a sample of a whole tick is that tick, so "2.1.0" reads back as 2.1.0 and not 1.4.959.
    pub fn position_ticks(&self) -> f64 {
        let spt = self.samples_per_tick();
        let t = self.pos as f64 / spt;
        if (t - t.round()).abs() * spt <= 0.5 { t.round() } else { t }
    }

    /// Output delay of the whole graph in samples (e.g. the master limiter's lookahead).
    pub fn latency(&self) -> usize {
        self.total_latency
    }

    pub fn seek(&mut self, tick: f64) {
        self.pos = (tick * self.samples_per_tick()).round() as i64;
        self.flush_notes();
        self.chase = true;
    }

    /// Start a fresh monitor engine near the selection. Chase notes already
    /// held at this sample; ordinary playback will deliver later onsets. Use
    /// the last loop iteration for each note, not a walk from the first bar.
    pub(crate) fn cue_preview(&mut self, frame: usize) {
        self.pos = frame as i64;
        if frame == 0 {
            return;
        }
        let spt = self.samples_per_tick();
        let sample = |tick: i64| (tick as f64 * spt).round() as i64;
        let last_tick = ((frame as f64 - 0.5) / spt).ceil() as i64 - 1;
        for (pt, rt) in self.project.tracks.iter().zip(&mut self.tracks) {
            let Some(rt) = rt else { continue };
            let Some(inst) = &mut rt.inst else { continue };
            for c in pt.clips.iter().filter(|c| !c.muted && c.start <= last_tick && c.start + c.length > last_tick) {
                let period = c.loop_length.filter(|&len| len > 0).unwrap_or(c.length);
                for note in &c.notes {
                    let first = c.start + note.start;
                    if note.start >= period || first > last_tick {
                        continue;
                    }
                    let on = first + (last_tick - first) / period * period;
                    let off = sample((on + note.length).min(c.start + c.length));
                    if sample(on) < self.pos && self.pos < off {
                        inst.dev.note_on(note.pitch, note.velocity.max(1));
                        rt.pending_off.push((off, note.pitch));
                    }
                }
            }
        }
    }

    pub fn set_playing(&mut self, playing: bool) {
        if self.playing && !playing {
            self.flush_notes();
        }
        if playing && !self.playing {
            self.chase = true;
        }
        self.playing = playing;
    }

    /// Queue a live note (audition from the UI or an agent).
    pub fn live_note(&mut self, track: &str, pitch: u8, vel: u8, on: bool) {
        self.live.push((track.to_string(), pitch, vel, on));
    }

    /// Silence everything immediately.
    pub fn panic(&mut self) {
        for t in self.tracks.iter_mut().flatten() {
            t.pending_off.clear();
            // what the latency compensation still holds would be heard for a few ms more
            t.comp.iter_mut().for_each(|d| d.clear());
            if let Some(i) = t.inst.as_mut() {
                i.dev.reset();
            }
            for f in t.fx.iter_mut() {
                f.dev.reset();
            }
        }
    }

    fn flush_notes(&mut self) {
        for t in self.tracks.iter_mut().flatten() {
            t.pending_off.clear();
            if let Some(i) = t.inst.as_mut() {
                i.dev.all_off();
            }
        }
    }

    /// CPU seconds spent per track since the engine was created.
    pub fn cpu(&self) -> Vec<(String, f64)> {
        self.tracks.iter().flatten().map(|t| (t.id.clone(), t.cpu)).collect()
    }

    pub fn meters(&self) -> Vec<(String, [f64; 2])> {
        self.tracks.iter().flatten().map(|t| (t.id.clone(), t.peak)).collect()
    }

    /// The saved plugin state a device refers to, read from the project folder.
    fn load_state(&self, d: &crate::model::Device) -> Option<Vec<u8>> {
        let path = d.state.as_ref()?;
        let bytes = self.files.bytes(path);
        if bytes.is_none() {
            eprintln!("{}: cannot read the patch state {path}; the plugin keeps its starting sound", d.id);
        }
        bytes
    }

    fn load_audio(&mut self, path: &str) -> Option<Arc<AudioData>> {
        if let Some(a) = self.audio.get(path) {
            return a.clone();
        }
        if self.prepared_only {
            return None;
        }
        let loaded = self.files.audio(path, self.sr);
        self.audio.insert(path.to_string(), loaded.clone());
        loaded
    }

    /// Audio for a clip: the file at the engine rate, time-stretched if the clip asks for it.
    fn load_clip_audio(&mut self, path: &str, stretch: f64) -> Option<Arc<AudioData>> {
        let base = self.load_audio(path)?;
        if (stretch - 1.0).abs() < 1e-9 {
            return Some(base);
        }
        let key = audio_key(path, stretch);
        if let Some(a) = self.audio.get(&key) {
            return a.clone();
        }
        if self.prepared_only {
            return None;
        }
        let data = Arc::new(AudioData { frames: crate::dsp::time_stretch(&base.frames, stretch, self.sr), sample_rate: self.sr });
        self.audio.insert(key, Some(data.clone()));
        Some(data)
    }

    /// Forget cached audio so changed files are re-read.
    pub fn clear_audio_cache(&mut self) {
        self.audio.clear();
    }

    /// Hand over audio prepared elsewhere, under the key the engine looks it up by (a file's
    /// path, or a time-stretched copy's key, as `audio_entries` names them).
    pub fn insert_audio(&mut self, key: &str, data: Arc<AudioData>) {
        self.audio.insert(key.to_string(), Some(data));
    }

    /// Every piece of audio the engine has prepared, by key (to hand to another engine).
    pub fn audio_entries(&self) -> Vec<(String, Arc<AudioData>)> {
        let mut v: Vec<(String, Arc<AudioData>)> = self.audio.iter().filter_map(|(k, a)| a.clone().map(|a| (k.clone(), a))).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// The audio the project plays that the engine does not have yet: each file with the
    /// time-stretch a clip plays it at (1 for samplers), once.
    pub fn missing_audio(&self) -> Vec<(String, f64)> {
        let have = |k: &str| self.audio.get(k).is_some_and(|a| a.is_some());
        let mut out: Vec<(String, f64)> = vec![];
        let mut add = |p: &str, stretch: f64| {
            let key = if (stretch - 1.0).abs() < 1e-9 { p.to_string() } else { audio_key(p, stretch) };
            if !have(&key) && !out.iter().any(|(q, s)| q == p && (s - stretch).abs() < 1e-9) {
                out.push((p.to_string(), stretch));
            }
        };
        for t in &self.project.tracks {
            for c in &t.clips {
                if let Some(a) = &c.audio {
                    add(&a.path, a.stretch);
                }
            }
            for d in t.devices() {
                for p in d.sample.iter().chain(d.zones.iter().map(|z| &z.path)) {
                    add(p, 1.0);
                }
            }
        }
        out
    }

    /// Reconcile the runtime graph with a new project snapshot. Devices that still exist keep
    /// their state (reverb tails, envelopes), so edits during playback do not click.
    pub fn sync(&mut self, project: Arc<Project>) {
        if self.synced_rev == Some(project.revision) && Arc::ptr_eq(&self.project, &project) {
            return;
        }
        let old_spt = self.samples_per_tick();
        let tick = self.pos as f64 / old_spt;
        let tempo_changed = (self.project.tempo - project.tempo).abs() > 1e-9;
        self.project = project.clone();
        self.synced_rev = Some(project.revision);
        if tempo_changed {
            self.pos = (tick * self.samples_per_tick()).round() as i64;
            self.flush_notes();
        }
        let sr = self.sr;
        let mut old: Vec<RtTrack> = self.tracks.drain(..).flatten().collect();
        let index_of = |id: &str| project.tracks.iter().position(|t| t.id == id);
        let master = project.tracks.iter().position(|t| t.kind == TrackKind::Master).unwrap_or(0);
        self.master = master;
        let mut new_tracks: Vec<Option<RtTrack>> = Vec::with_capacity(project.tracks.len());
        for (ti, pt) in project.tracks.iter().enumerate() {
            let mut rt = match old.iter().position(|t| t.id == pt.id) {
                Some(i) => old.swap_remove(i),
                None => RtTrack {
                    id: pt.id.clone(),
                    inst: None,
                    fx: vec![],
                    buf: vec![[0.0; 2]; BLOCK],
                    pre: vec![],
                    is_key: false,
                    input: vec![[0.0; 2]; BLOCK],
                    pending_off: vec![],
                    events: vec![],
                    cpu: 0.0,
                    gain: [0.0; 2],
                    gain_init: false,
                    comp: [DelayLine::new(2), DelayLine::new(2)],
                    comp_delay: 0,
                    output_latency: 0,
                    peak: [0.0; 2],
                    out: None,
                    sends: vec![],
                    out_open: true,
                    sends_open: vec![],
                    live: [0.0; 2],
                },
            };
            // a new revision carries whatever a drag ended on: previews stop applying
            rt.live = [0.0; 2];
            // instrument
            match &pt.instrument {
                Some(d) => {
                    // a different patch is a different instrument: plugins restore state once, at creation
                    let keep = rt.inst.as_ref().map(|i| i.id == d.id && i.kind == d.kind && i.state == d.state).unwrap_or(false);
                    if !keep {
                        let seed = hash_str(&d.id);
                        rt.inst = None; // let the old plugin process go before starting the new one
                        rt.inst = create_instrument_with(&d.kind, sr, seed, self.light).map(|dev| RtInst { id: d.id.clone(), kind: d.kind.clone(), dev, state: d.state.clone(), sample: None, zones: vec![], tap: None });
                        if let (Some(inst), Some(bytes)) = (rt.inst.as_mut(), self.load_state(d)) {
                            inst.dev.set_state(&bytes);
                        }
                        rt.pending_off.clear();
                    }
                    let sample = if d.sample != rt.inst.as_ref().and_then(|i| i.sample.clone()) {
                        Some(d.sample.as_ref().and_then(|p| self.load_audio(p)))
                    } else {
                        None
                    };
                    let zones = if rt.inst.as_ref().map(|i| i.zones != d.zones).unwrap_or(false) {
                        let loaded: Vec<crate::instruments::SampleZone> = d
                            .zones
                            .iter()
                            .filter_map(|z| {
                                let data = self.load_audio(&z.path)?;
                                Some(crate::instruments::SampleZone { data, root: z.root as f64, lo: z.lo, hi: z.hi, vel_lo: z.vel_lo, vel_hi: z.vel_hi, gain: db_to_gain(z.gain_db), tune: z.tune })
                            })
                            .collect();
                        Some(loaded)
                    } else {
                        None
                    };
                    if let Some(inst) = rt.inst.as_mut() {
                        if let Some(z) = zones {
                            inst.dev.set_zones(z);
                            inst.zones = d.zones.clone();
                        }
                        if let Some(graph) = inst.dev.graph_mut() {
                            graph.update(d);
                        }
                        inst.dev.set_tempo(project.tempo);
                        for (k, v) in &d.params {
                            inst.dev.set_param(k, *v);
                        }
                        if let Some(s) = sample {
                            inst.dev.set_sample(s);
                            inst.sample = d.sample.clone();
                        }
                    }
                }
                None => rt.inst = None,
            }
            // effects
            let mut old_fx: Vec<RtFx> = std::mem::take(&mut rt.fx);
            for d in &pt.effects {
                let mut fx = match old_fx.iter().position(|f| f.id == d.id && f.kind == d.kind && f.state == d.state) {
                    Some(i) => old_fx.swap_remove(i),
                    None => match create_effect_with(&d.kind, sr, self.light) {
                        Some(mut dev) => {
                            if let Some(bytes) = self.load_state(d) {
                                dev.set_state(&bytes);
                            }
                            RtFx { id: d.id.clone(), kind: d.kind.clone(), dev, state: d.state.clone(), bypass: false, key: None, tap: None }
                        }
                        None => continue,
                    },
                };
                if let Some(graph) = fx.dev.graph_mut() {
                    graph.update(d);
                }
                for (k, v) in &d.params {
                    fx.dev.set_param(k, *v);
                }
                fx.bypass = d.bypass;
                fx.key = d.sidechain.as_deref().and_then(index_of).filter(|k| *k != ti);
                rt.fx.push(fx);
            }
            // routing
            rt.out = if ti == master { None } else { Some(pt.output.as_deref().and_then(index_of).filter(|o| *o != ti).unwrap_or(master)) };
            rt.sends = pt.sends.iter().filter_map(|s| index_of(&s.target).filter(|o| *o != ti).map(|i| (i, db_to_gain(s.gain_db)))).collect();
            new_tracks.push(Some(rt));
        }
        // decode audio now so the audio thread never touches the disk mid-block
        let paths: Vec<(String, f64)> = project.tracks.iter().flat_map(|t| t.clips.iter().filter_map(|c| c.audio.as_ref().map(|a| (a.path.clone(), a.stretch)))).collect();
        for (p, stretch) in paths {
            self.load_clip_audio(&p, stretch);
        }
        self.tracks = new_tracks;
        self.compute_solo(&project);
        let keys: Vec<usize> = self.tracks.iter().flatten().flat_map(|t| t.fx.iter().filter_map(|f| f.key)).collect();
        for (i, t) in self.tracks.iter_mut().enumerate() {
            if let Some(t) = t {
                t.is_key = keys.contains(&i);
            }
        }
        self.compute_order();
        self.compute_latency();
        self.apply_probes();
    }

    /// Solo rules. A soloed source is heard through all its routes. A soloed bus is heard with
    /// everything that feeds it, but those feeders' other routes (their dry path) stay closed.
    #[allow(clippy::needless_range_loop)] // parallel per-channel / per-line arrays are indexed together
    fn compute_solo(&mut self, project: &Project) {
        let n = self.tracks.len();
        let any_solo = project.tracks.iter().any(|t| t.solo && t.kind != TrackKind::Master);
        let is_source: Vec<bool> = project.tracks.iter().map(|t| matches!(t.kind, TrackKind::Instrument | TrackKind::Audio)).collect();
        // bus_ok[b]: b is a soloed bus, or feeds one
        let mut bus_ok: Vec<bool> = project.tracks.iter().map(|t| t.kind == TrackKind::Bus && t.solo).collect();
        for _ in 0..n {
            let mut changed = false;
            for i in 0..n {
                if bus_ok[i] || project.tracks[i].kind != TrackKind::Bus {
                    continue;
                }
                let t = self.tracks[i].as_ref().unwrap();
                if t.out.map(|o| bus_ok[o]).unwrap_or(false) || t.sends.iter().any(|(o, _)| bus_ok[*o]) {
                    bus_ok[i] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for i in 0..n {
            let self_on = !any_solo || !is_source[i] || project.tracks[i].solo;
            let t = self.tracks[i].as_mut().unwrap();
            t.out_open = self_on || t.out.map(|o| bus_ok[o]).unwrap_or(false);
            t.sends_open = t.sends.iter().map(|(o, _)| self_on || bus_ok[*o]).collect();
        }
    }

    fn compute_order(&mut self) {
        let n = self.tracks.len();
        let mut edges: Vec<Vec<usize>> = vec![vec![]; n];
        let mut indeg = vec![0usize; n];
        let add = |a: usize, b: usize, edges: &mut Vec<Vec<usize>>, indeg: &mut Vec<usize>| {
            if a != b && !edges[a].contains(&b) {
                edges[a].push(b);
                indeg[b] += 1;
            }
        };
        for (i, t) in self.tracks.iter().enumerate() {
            let t = t.as_ref().unwrap();
            if let Some(o) = t.out {
                add(i, o, &mut edges, &mut indeg);
            }
            for (s, _) in &t.sends {
                add(i, *s, &mut edges, &mut indeg);
            }
            for f in &t.fx {
                if let Some(k) = f.key {
                    add(k, i, &mut edges, &mut indeg);
                }
            }
        }
        let mut order = Vec::with_capacity(n);
        let mut ready: Vec<usize> = (0..n).filter(|i| indeg[*i] == 0).collect();
        ready.reverse();
        while let Some(i) = ready.pop() {
            order.push(i);
            for &b in &edges[i] {
                indeg[b] -= 1;
                if indeg[b] == 0 {
                    ready.push(b);
                }
            }
        }
        if order.len() < n {
            // routing cycle (e.g. mutual sidechain): process the rest in listed order
            for i in 0..n {
                if !order.contains(&i) {
                    order.push(i);
                }
            }
        }
        // the master is always last
        order.retain(|i| *i != self.master);
        order.push(self.master);
        // level = 1 + the highest level among the tracks this one depends on
        let mut level = vec![0usize; n];
        for &i in &order {
            for &b in &edges[i] {
                if order.iter().position(|x| *x == b) > order.iter().position(|x| *x == i) {
                    level[b] = level[b].max(level[i] + 1);
                }
            }
        }
        let top = level.iter().copied().max().unwrap_or(0);
        level[self.master] = top.max(level[self.master]) + if order.len() > 1 { 1 } else { 0 };
        let mut levels: Vec<Vec<usize>> = vec![vec![]; level[self.master] + 1];
        for &i in &order {
            levels[level[i]].push(i);
        }
        levels.retain(|l| !l.is_empty());
        self.levels = levels;
        self.order = order;
    }

    #[allow(clippy::needless_range_loop)] // parallel per-channel / per-line arrays are indexed together
    fn compute_latency(&mut self) {
        let n = self.tracks.len();
        let mut max_in = vec![0usize; n];
        let mut acc = vec![0usize; n];
        for &i in &self.order {
            let t = self.tracks[i].as_ref().unwrap();
            let lat: usize = t.fx.iter().filter(|f| !f.bypass).map(|f| f.dev.latency()).sum::<usize>() + t.inst.as_ref().map(|i| i.dev.latency()).unwrap_or(0);
            acc[i] = lat + max_in[i];
            if let Some(o) = t.out {
                max_in[o] = max_in[o].max(acc[i]);
            }
        }
        for i in 0..n {
            let t = self.tracks[i].as_mut().unwrap();
            let want = match t.out {
                Some(o) => max_in[o].saturating_sub(acc[i]),
                None => 0,
            };
            t.output_latency = acc[i] + want;
            if want != t.comp_delay {
                t.comp_delay = want;
                t.comp = [DelayLine::new(want + 2), DelayLine::new(want + 2)];
            }
        }
        self.total_latency = acc.get(self.master).copied().unwrap_or(0);
    }

    /// Restrict only this monitor's output and sends. Keep the saved solo
    /// gates, buses and pre-fader sidechain keys intact, even for excluded tracks.
    pub(crate) fn isolate_sources(&mut self, ids: &[String]) {
        if ids.is_empty() { return; }
        for (pt, rt) in self.project.tracks.iter().zip(&mut self.tracks) {
            if matches!(pt.kind, TrackKind::Instrument | TrackKind::Audio) && !ids.contains(&pt.id) {
                if let Some(t) = rt {
                    t.out_open = false;
                    t.sends_open.fill(false);
                }
            }
        }
    }

    /// Latency of each post-fader tap that has an open path to the master.
    /// A track feeding only a muted bus or a closed solo route isn't audible.
    pub(crate) fn source_taps(&self) -> Vec<Option<usize>> {
        let mut open = vec![false; self.tracks.len()];
        let mut taps = vec![None; self.tracks.len()];
        for &i in self.order.iter().rev() {
            let t = self.tracks[i].as_ref().unwrap();
            let pt = &self.project.tracks[i];
            open[i] = !pt.mute && (i == self.master
                || (t.out_open && t.out.is_some_and(|j| open[j]))
                || t.sends.iter().zip(&t.sends_open).any(|(&(j, gain), &gate)| gate && gain > 0.0 && open[j]));
            if open[i] && matches!(pt.kind, TrackKind::Instrument | TrackKind::Audio) {
                taps[i] = Some(t.output_latency);
            }
        }
        taps
    }

    /// Render `out.len()` frames, advancing the transport if playing.
    pub fn process(&mut self, out: &mut [Frame]) {
        self.process_tapped(out, |_, _| {});
    }

    /// As `process`, but observe each track's post-fader buffer in project order
    /// once per chunk. Capture a whole DAG in one performance: rerunning a
    /// free-running plug-in once per solo would give different source signals.
    /// Taps use the engine clock, before the final master-latency trim.
    pub fn process_tapped(&mut self, out: &mut [Frame], mut tap: impl FnMut(usize, &[Frame])) {
        let mut done = 0;
        while done < out.len() {
            let mut n = (out.len() - done).min(CHUNK);
            if self.playing {
                if let Some((a, b)) = self.loop_range {
                    let spt = self.samples_per_tick();
                    let ls = (a as f64 * spt).round() as i64;
                    let le = (b as f64 * spt).round() as i64;
                    if le > ls {
                        if self.pos >= le {
                            self.pos = ls;
                            self.flush_notes();
                        }
                        n = n.min((le - self.pos) as usize).max(1);
                    }
                }
            }
            self.block(&mut out[done..done + n]);
            for (i, track) in self.tracks.iter().enumerate() {
                if let Some(rt) = track { tap(i, &rt.buf[..n]); }
            }
            done += n;
        }
    }

    fn block(&mut self, out: &mut [Frame]) {
        let n = out.len();
        let proj = self.project.clone();
        let spt = self.samples_per_tick();
        let s0 = self.pos;
        let s1 = s0 + n as i64;
        for t in self.tracks.iter_mut().flatten() {
            if t.input.len() < n {
                t.input.resize(n, [0.0; 2]);
            }
            t.input[..n].iter_mut().for_each(|f| *f = [0.0; 2]);
        }
        let live = std::mem::take(&mut self.live);
        let levels = std::mem::take(&mut self.levels);

        // Tracks in one level do not depend on each other, so they are processed in parallel.
        // Routing into buses happens afterwards in a fixed order, which keeps renders deterministic.
        for level in &levels {
            let mut taken: Vec<(usize, RtTrack)> = level.iter().filter_map(|&i| self.tracks[i].take().map(|t| (i, t))).collect();
            {
                let ctx = BlockCtx { n, s0, spt, sr: self.sr, tempo: proj.tempo, playing: self.playing, chase: self.chase && self.playing, live: &live, tracks: &self.tracks, audio: &self.audio };
                let work = |(i, rt): &mut (usize, RtTrack)| {
                    if let Some(pt) = proj.tracks.get(*i) {
                        process_track(rt, pt, &ctx);
                    }
                };
                #[cfg(feature = "native")]
                if taken.len() > 1 {
                    use rayon::prelude::*;
                    taken.par_iter_mut().for_each(work);
                } else {
                    taken.iter_mut().for_each(work);
                }
                // the browser's audio thread is one thread
                #[cfg(not(feature = "native"))]
                taken.iter_mut().for_each(work);
            }
            for (i, rt) in taken {
                if let Some(o) = rt.out.filter(|_| rt.out_open) {
                    if let Some(Some(dest)) = self.tracks.get_mut(o) {
                        for (d, s) in dest.input[..n].iter_mut().zip(rt.buf[..n].iter()) {
                            d[0] += s[0];
                            d[1] += s[1];
                        }
                    }
                }
                for (k, (o, sg)) in rt.sends.iter().enumerate() {
                    if !rt.sends_open.get(k).copied().unwrap_or(true) {
                        continue;
                    }
                    if let Some(Some(dest)) = self.tracks.get_mut(*o) {
                        for (d, s) in dest.input[..n].iter_mut().zip(rt.buf[..n].iter()) {
                            d[0] += s[0] * sg;
                            d[1] += s[1] * sg;
                        }
                    }
                }
                self.tracks[i] = Some(rt);
            }
        }
        self.levels = levels;

        match self.tracks.get(self.master).and_then(|t| t.as_ref()) {
            Some(m) => out.copy_from_slice(&m.buf[..n]),
            None => out.iter_mut().for_each(|f| *f = [0.0; 2]),
        }
        if self.playing {
            self.pos = s1;
            self.chase = false;
        }
    }
}

struct BlockCtx<'a> {
    n: usize,
    s0: i64,
    spt: f64,
    sr: f64,
    tempo: f64,
    playing: bool,
    /// The first block since playback started or moved: chase the notes already sounding.
    chase: bool,
    live: &'a [(String, u8, u8, bool)],
    tracks: &'a [Option<RtTrack>],
    audio: &'a HashMap<String, Option<Arc<AudioData>>>,
}

/// Render one track for a whole chunk, one control block at a time.
fn process_track(rt: &mut RtTrack, pt: &Track, ctx: &BlockCtx) {
    if rt.buf.len() < ctx.n {
        rt.buf.resize(ctx.n, [0.0; 2]);
    }
    if rt.is_key && rt.pre.len() < ctx.n {
        rt.pre.resize(ctx.n, [0.0; 2]);
    }
    let started = crate::clock::Stopwatch::start();
    let mut peak = [0.0f64; 2];
    let mut o = 0;
    while o < ctx.n {
        let n = (ctx.n - o).min(BLOCK);
        process_block(rt, pt, ctx, o, n);
        peak[0] = peak[0].max(rt.peak[0]);
        peak[1] = peak[1].max(rt.peak[1]);
        o += n;
    }
    rt.peak = peak;
    rt.cpu += started.secs();
}

/// Render frames [o, o + n) of the chunk: source, effects, fader, compensation delay, meter.
fn process_block(rt: &mut RtTrack, pt: &Track, ctx: &BlockCtx, o: usize, n: usize) {
    let BlockCtx { spt, sr, .. } = *ctx;
    let s0 = ctx.s0 + o as i64;
    let s1 = s0 + n as i64;
    let tick0 = s0 as f64 / spt;

    // ---- source
    match pt.kind {
        TrackKind::Instrument => {
            rt.buf[o..o + n].iter_mut().for_each(|f| *f = [0.0; 2]);
            rt.events.clear();
            for (tid, pitch, vel, on) in ctx.live.iter() {
                if o == 0 && *tid == pt.id {
                    rt.events.push(Ev { offset: 0, on: *on, pitch: *pitch, vel: *vel });
                }
            }
            // note-offs that fall in this block
            let mut k = 0;
            while k < rt.pending_off.len() {
                let (s, p) = rt.pending_off[k];
                if s < s1 {
                    rt.events.push(Ev { offset: (s - s0).max(0) as usize, on: false, pitch: p, vel: 0 });
                    rt.pending_off.swap_remove(k);
                } else {
                    k += 1;
                }
            }
            if ctx.playing {
                // started or moved into the middle of notes: they sound from here (not drum hits,
                // which would land late)
                if ctx.chase && o == 0 && pt.instrument.as_ref().is_some_and(|d| d.kind != "drums") {
                    chase_notes(pt, s0, spt, ctx.sr, &mut rt.events, &mut rt.pending_off);
                }
                collect_notes(pt, s0, s1, spt, &mut rt.events, &mut rt.pending_off);
            }
            // offs before ons at the same offset so retriggers work
            rt.events.sort_by(|a, b| a.offset.cmp(&b.offset).then(a.on.cmp(&b.on)));
            if let Some(inst) = rt.inst.as_mut() {
                if let Some(d) = pt.instrument.as_ref() {
                    for lane in &pt.automation {
                        if let Some(param) = lane.target.strip_prefix(d.id.as_str()).and_then(|r| r.strip_prefix(':')) {
                            if let Some(v) = lane.value_at(tick0) {
                                inst.dev.set_param(param, v);
                            }
                        }
                    }
                }
                let mut cur = 0;
                for ev in rt.events.iter() {
                    let eo = ev.offset.min(n);
                    if eo > cur {
                        inst.dev.process(&mut rt.buf[o + cur..o + eo]);
                        cur = eo;
                    }
                    if ev.on {
                        inst.dev.note_on(ev.pitch, ev.vel);
                    } else {
                        inst.dev.note_off(ev.pitch);
                    }
                }
                if cur < n {
                    inst.dev.process(&mut rt.buf[o + cur..o + n]);
                }
                if let Some(tap) = inst.tap.as_mut() {
                    tap.post(&rt.buf[o..o + n], None);
                }
            }
        }
        TrackKind::Audio => {
            rt.buf[o..o + n].iter_mut().for_each(|f| *f = [0.0; 2]);
            if ctx.playing {
                for clip in &pt.clips {
                    let Some(a) = clip.audio.as_ref() else { continue };
                    if clip.muted {
                        continue;
                    }
                    let cs = (clip.start as f64 * spt).round() as i64;
                    let ce = ((clip.start + clip.length) as f64 * spt).round() as i64;
                    if ce <= s0 || cs >= s1 {
                        continue;
                    }
                    let stretched = (a.stretch - 1.0).abs() > 1e-9;
                    let found = if stretched { ctx.audio.get(&audio_key(&a.path, a.stretch)) } else { ctx.audio.get(&a.path) };
                    let Some(Some(data)) = found else { continue };
                    let rate = 2f64.powf(a.transpose / 12.0);
                    let gain = db_to_gain(a.gain_db);
                    // short fades at the clip edges prevent clicks even when none are asked for
                    let min_fade = ((0.003 * sr) as i64).max(1) as f64;
                    let fade_in = (a.fade_in * sr).max(min_fade);
                    let fade_out = (a.fade_out * sr).max(min_fade);
                    let offset = a.offset * sr * if stretched { a.stretch } else { 1.0 };
                    // halves of a split clip continue each other: no fade at the shared edge
                    let (join_in, join_out) = seamless_edges(pt, clip, ctx.tempo);
                    let table = sinc_table();
                    for (j, f) in rt.buf[o..o + n].iter_mut().enumerate() {
                        let s = s0 + j as i64;
                        if s < cs || s >= ce {
                            continue;
                        }
                        let p = (s - cs) as f64 * rate + offset;
                        if p >= data.frames.len() as f64 {
                            break;
                        }
                        let x = if rate == 1.0 && p.fract() == 0.0 { data.frames[p as usize] } else { table.read(&data.frames, p) };
                        let e_in = if join_in { 1.0 } else { (s - cs) as f64 / fade_in };
                        let e_out = if join_out { 1.0 } else { (ce - 1 - s) as f64 / fade_out };
                        let edge = e_in.min(e_out).min(1.0);
                        f[0] += x[0] * gain * edge;
                        f[1] += x[1] * gain * edge;
                    }
                }
            }
        }
        TrackKind::Bus | TrackKind::Master => {
            rt.buf[o..o + n].copy_from_slice(&rt.input[o..o + n]);
        }
    }

    // ---- effects
    for fx in rt.fx.iter_mut() {
        if let Some(tap) = fx.tap.as_mut() {
            tap.pre(&rt.buf[o..o + n]);
        }
        if !fx.bypass {
            for lane in &pt.automation {
                if let Some(param) = lane.target.strip_prefix(fx.id.as_str()).and_then(|r| r.strip_prefix(':')) {
                    if let Some(v) = lane.value_at(tick0) {
                        fx.dev.set_param(param, v);
                    }
                }
            }
            let key = fx.key.and_then(|k| ctx.tracks.get(k)).and_then(|t| t.as_ref()).filter(|t| t.pre.len() >= o + n).map(|t| &t.pre[o..o + n]);
            let fctx = FxCtx { sr, tempo: ctx.tempo, key };
            fx.dev.process(&mut rt.buf[o..o + n], &fctx);
        }
        if let Some(tap) = fx.tap.as_mut() {
            tap.post(&rt.buf[o..o + n], if fx.bypass { None } else { fx.dev.gain_reduction() });
        }
    }
    if rt.is_key {
        let (pre, buf) = (&mut rt.pre, &rt.buf);
        pre[o..o + n].copy_from_slice(&buf[o..o + n]);
    }

    // ---- fader
    let mut vol = pt.volume_db;
    let mut pan = pt.pan;
    for lane in &pt.automation {
        if lane.target == "volume" {
            if let Some(v) = lane.value_at(tick0) {
                vol = v;
            }
        } else if lane.target == "pan" {
            if let Some(v) = lane.value_at(tick0) {
                pan = v;
            }
        }
    }
    vol += rt.live[0];
    pan += rt.live[1];
    let silent = pt.mute;
    let g = if silent { 0.0 } else { db_to_gain(vol) };
    let ang = (pan.clamp(-1.0, 1.0) + 1.0) * PI / 4.0;
    let target = [g * ang.cos() * 2f64.sqrt(), g * ang.sin() * 2f64.sqrt()];
    if !rt.gain_init {
        rt.gain = target;
        rt.gain_init = true;
    }
    let step = [(target[0] - rt.gain[0]) / n as f64, (target[1] - rt.gain[1]) / n as f64];
    let mut gcur = rt.gain;
    let mut peak = [0.0f64; 2];
    let cd = rt.comp_delay;
    for f in rt.buf[o..o + n].iter_mut() {
        gcur[0] += step[0];
        gcur[1] += step[1];
        let mut l = f[0] * gcur[0];
        let mut r = f[1] * gcur[1];
        if cd > 0 {
            rt.comp[0].write(l);
            rt.comp[1].write(r);
            l = rt.comp[0].read(cd + 1);
            r = rt.comp[1].read(cd + 1);
        }
        // guard against runaway values from a misbehaving device
        if !l.is_finite() {
            l = 0.0;
        }
        if !r.is_finite() {
            r = 0.0;
        }
        *f = [l, r];
        peak[0] = peak[0].max(l.abs());
        peak[1] = peak[1].max(r.abs());
    }
    rt.gain = target;
    rt.peak = peak;
}

/// Collect note-ons whose start sample falls in [s0, s1), and schedule their note-offs.
/// Whether another audible clip on the track continues this clip's audio exactly at its start
/// and at its end (as the two halves of a split clip do).
fn seamless_edges(track: &Track, clip: &crate::model::Clip, tempo: f64) -> (bool, bool) {
    let Some(a) = clip.audio.as_ref() else { return (false, false) };
    let secs = |ticks: i64| ticks as f64 / PPQ as f64 * 60.0 / tempo;
    let same = |b: &crate::model::AudioRef| b.path == a.path && b.stretch == a.stretch && b.transpose == a.transpose && b.gain_db == a.gain_db;
    let per_sec = 2f64.powf(a.transpose / 12.0) / a.stretch;
    let mut before = false;
    let mut after = false;
    for o in &track.clips {
        let Some(b) = o.audio.as_ref() else { continue };
        if o.muted || o.id == clip.id || !same(b) {
            continue;
        }
        if o.start + o.length == clip.start && a.fade_in == 0.0 && (b.offset + secs(o.length) * per_sec - a.offset).abs() < 1e-6 {
            before = true;
        }
        if clip.start + clip.length == o.start && a.fade_out == 0.0 && (a.offset + secs(clip.length) * per_sec - b.offset).abs() < 1e-6 {
            after = true;
        }
    }
    (before, after)
}

/// Cache key for a time-stretched copy of an audio file.
fn audio_key(path: &str, stretch: f64) -> String {
    format!("{path}\u{0}{stretch:.6}")
}

fn collect_notes(track: &Track, s0: i64, s1: i64, spt: f64, events: &mut Vec<Ev>, pending: &mut Vec<(i64, u8)>) {
    let t0 = s0 as f64 / spt;
    let t1 = s1 as f64 / spt;
    for clip in &track.clips {
        if clip.notes.is_empty() || clip.length <= 0 || clip.muted {
            continue;
        }
        let cs = clip.start;
        let ce = clip.start + clip.length;
        if (ce as f64) < t0 - 2.0 || (cs as f64) > t1 + 2.0 {
            continue;
        }
        let loop_len = clip.loop_length.filter(|l| *l > 0).unwrap_or(clip.length);
        let k0 = (((t0 - cs as f64) / loop_len as f64).floor() as i64 - 1).max(0);
        let k1 = ((t1 - cs as f64) / loop_len as f64).floor() as i64;
        for k in k0..=k1.max(k0) {
            let base = cs + k * loop_len;
            if base >= ce {
                break;
            }
            let rel0 = (t0 - base as f64).floor() as i64 - 2;
            let start_idx = clip.notes.partition_point(|nn| nn.start < rel0);
            for note in &clip.notes[start_idx..] {
                if note.start >= loop_len {
                    break;
                }
                let abs = base + note.start;
                if abs >= ce {
                    break;
                }
                let son = (abs as f64 * spt).round() as i64;
                if son >= s1 {
                    break;
                }
                if son < s0 {
                    continue;
                }
                let end = (abs + note.length.max(1)).min(ce);
                let soff = ((end as f64 * spt).round() as i64).max(son + 1);
                events.push(Ev { offset: (son - s0) as usize, on: true, pitch: note.pitch, vel: note.velocity.max(1) });
                pending.push((soff, note.pitch));
            }
        }
    }
}

/// Notes that started before `s0` and are still sounding there, as note-ons at the start of the
/// block (with their note-offs pending), so starting or moving playback never leaves a held
/// chord or bass note silent. A note with less than 50 ms left is not worth starting.
fn chase_notes(track: &Track, s0: i64, spt: f64, sr: f64, events: &mut Vec<Ev>, pending: &mut Vec<(i64, u8)>) {
    let t0 = s0 as f64 / spt;
    let min_left = (0.05 * sr) as i64;
    for clip in &track.clips {
        if clip.notes.is_empty() || clip.length <= 0 || clip.muted || (clip.start as f64) > t0 || ((clip.start + clip.length) as f64) <= t0 {
            continue;
        }
        let (cs, ce) = (clip.start, clip.start + clip.length);
        let loop_len = clip.loop_length.filter(|l| *l > 0).unwrap_or(clip.length);
        let k = ((t0 - cs as f64) / loop_len as f64).floor() as i64;
        // this repetition of the loop, and the one before (a note may run over the seam)
        for k in [k - 1, k].into_iter().filter(|k| *k >= 0) {
            let base = cs + k * loop_len;
            for note in clip.notes.iter().take_while(|n| n.start < loop_len) {
                let abs = base + note.start;
                let son = (abs as f64 * spt).round() as i64;
                let soff = (((abs + note.length.max(1)).min(ce) as f64 * spt).round() as i64).max(son + 1);
                if son < s0 && soff - s0 >= min_left {
                    events.push(Ev { offset: 0, on: true, pitch: note.pitch, vel: note.velocity.max(1) });
                    pending.push((soff, note.pitch));
                }
            }
        }
    }
}

fn hash_str(s: &str) -> u64 {
    // FNV-1a: stable across runs, so renders are deterministic
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}
