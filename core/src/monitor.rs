//! Private auditions for the Full mix: a range of the song (or of a proposed variation), heard
//! without moving the shared transport or writing a render. They run where the engine runs, in
//! the browser: the server never makes sound.
//!
//! A request is JSON: `{revision, mode, from?, to?, solo?, variation?}` (positions in quarter-note
//! beats). Modes: `pcm` (the audio), `peaks` (one peak per 128 frames, the overview), `sources`
//! (a thumbnail of each audible instrument or audio track over a slice).
use crate::engine::Engine;
use crate::files::Files;
use crate::model::{Project, TrackKind};
use crate::time::{parse_pos, ticks_to_seconds, PPQ};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Frames per peak in `peaks` mode.
pub const STRIDE: usize = 128;
/// Thumbnail width of a source in `sources` mode (fewer for very short slices).
pub const SOURCE_BINS: usize = 1024;

/// What a request asks for, checked against the project it was made for.
#[derive(Debug)]
pub struct Request {
    pub project: Arc<Project>,
    pub mode: Mode,
    /// frames at the project's rate
    pub frames: std::ops::Range<usize>,
    pub solo: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Pcm,
    Peaks,
    Sources,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Pcm => "pcm",
            Mode::Peaks => "peaks",
            Mode::Sources => "sources",
        }
    }
}

/// Check a request against `project` (it must be the revision the request names) and resolve
/// it: a variation is applied to a copy, the range defaults to the whole song or take.
pub fn request(project: &Project, body: &Value) -> Result<Request, String> {
    if body["revision"].as_u64() != Some(project.revision) {
        return Err("The song changed. Refresh the mix and try again.".into());
    }
    // "live" was the server's paced stream; here the page plays the audio as it arrives
    let mode = match body["mode"].as_str().unwrap_or("pcm") {
        "pcm" | "live" => Mode::Pcm,
        "peaks" => Mode::Peaks,
        "sources" => Mode::Sources,
        _ => return Err("Unknown monitor mode".into()),
    };
    let solo: Vec<String> = match body.get("solo") {
        None | Some(Value::Null) => vec![],
        Some(v) => serde_json::from_value(v.clone()).map_err(|_| "solo must be a list of source track IDs".to_string())?,
    };
    if solo.len() > project.tracks.len() || solo.iter().any(|id| !project.track(id).is_some_and(|t| matches!(t.kind, TrackKind::Audio | TrackKind::Instrument))) {
        return Err("Only instrument and audio tracks can be soloed".into());
    }
    let variation = body.get("variation").filter(|v| !v.is_null());
    if (!solo.is_empty() && (mode != Mode::Pcm || variation.is_some())) || (mode == Mode::Sources && (variation.is_some() || body.get("from").is_none())) {
        return Err("Use sources for a specific original slice; solo only its PCM audio".into());
    }
    let mut project = project.clone();
    let (lo, hi) = if let Some(cmd) = variation {
        if cmd["cmd"] != "vary_slice" {
            return Err("variation must be a vary_slice command".into());
        }
        let v = crate::commands::apply_command(&mut project, cmd)?;
        (v["from_tick"].as_i64().unwrap_or(0), v["to_tick"].as_i64().unwrap_or(0))
    } else {
        (0, project.length.max(project.content_end()))
    };
    let (a, b) = match (body.get("from"), body.get("to")) {
        (None, None) => (lo, hi),
        (Some(a), Some(b)) if a.is_number() && b.is_number() => {
            let m = project.meter();
            (parse_pos(a, m)?, parse_pos(b, m)?)
        }
        _ => return Err("Supply both from and to in quarter-note beats".into()),
    };
    if a < lo || a >= b || b > hi {
        return Err("Select a non-empty range inside the song or take".into());
    }
    if ticks_to_seconds((b - a) as f64, project.tempo) > 1800.0 {
        return Err("One preview is limited to 30 minutes.".into());
    }
    let spt = project.sample_rate as f64 * 60.0 / (project.tempo * PPQ as f64);
    let frames = (a as f64 * spt).round() as usize..(b as f64 * spt).round() as usize;
    Ok(Request { project: Arc::new(project), mode, frames, solo })
}

/// An engine playing from a little before `start`, so effects have some history and held notes
/// sound (chased): at most two seconds of lead-in, even late in a long song.
fn monitor_engine(project: Arc<Project>, files: Arc<dyn Files>, start: usize) -> Engine {
    let mut engine = Engine::with_files(project.sample_rate as f64, files);
    let cue = start.saturating_sub(2 * project.sample_rate as usize);
    let cue = cue / crate::engine::CHUNK * crate::engine::CHUNK;
    engine.sync(project);
    engine.cue_preview(cue);
    engine.set_playing(true);
    engine
}

/// A preview being rendered, a block at a time (so it can be heard, or drawn, as it comes, and
/// abandoned at any point).
pub struct Preview {
    engine: Engine,
    /// engine positions (latency included) of the first and one-past-last frame to deliver
    start: usize,
    end: usize,
    block: Vec<[f64; 2]>,
    pub frames: usize,
    pub sample_rate: u32,
}

impl Preview {
    pub fn new(req: &Request, files: Arc<dyn Files>) -> Preview {
        let mut engine = monitor_engine(req.project.clone(), files, req.frames.start);
        engine.isolate_sources(&req.solo);
        let lat = engine.latency();
        Preview { start: req.frames.start + lat, end: req.frames.end + lat, engine, block: vec![[0.0; 2]; 4096], frames: req.frames.len(), sample_rate: req.project.sample_rate }
    }

    /// The next frames of the preview (the lead-in is rendered but not delivered: it may come
    /// back empty while warming up), or None when it is complete.
    pub fn next_block(&mut self) -> Option<&[[f64; 2]]> {
        let pos = self.engine.pos as usize;
        if pos >= self.end {
            return None;
        }
        let n = self.block.len().min(self.end - pos);
        // finish the last engine chunk just as a full pass would, then crop: shortening the last
        // control block could otherwise change fader ramps
        let full = n.next_multiple_of(crate::engine::CHUNK);
        if self.block.len() < full {
            self.block.resize(full, [0.0; 2]);
        }
        self.engine.process(&mut self.block[..full]);
        if full > n {
            // past `end` to finish the chunk: the preview is complete
            self.engine.pos = self.end as i64;
        }
        let first = self.start.saturating_sub(pos).min(n);
        Some(&self.block[first..n])
    }
}

/// One peak per `STRIDE` frames, carried across blocks (which may start or end mid-bin).
#[derive(Default)]
pub struct Peaks {
    peak: f32,
    used: usize,
}

impl Peaks {
    pub fn push(&mut self, frames: &[[f64; 2]], last: bool, out: &mut Vec<f32>) {
        for f in frames {
            self.peak = self.peak.max(f[0].abs().max(f[1].abs()) as f32);
            self.used += 1;
            if self.used == STRIDE {
                out.push(self.peak);
                *self = Peaks::default();
            }
        }
        if last && self.used != 0 {
            out.push(self.peak);
            *self = Peaks::default();
        }
    }
}

/// A thumbnail of every audible instrument or audio track over the slice, from one performance
/// of the whole graph (re-running it per source would not give the same signals), each scaled
/// to its own peak (0..255). Silent sources, effect tails below -96 dBFS included, are left out.
pub fn sources(req: &Request, files: Arc<dyn Files>) -> BTreeMap<String, Vec<u8>> {
    let frames = req.frames.clone();
    let mut engine = monitor_engine(req.project.clone(), files, frames.start);
    let taps = engine.source_taps();
    let span = frames.len();
    let width = span.min(SOURCE_BINS);
    let mut peaks = vec![Vec::<f32>::new(); taps.len()];
    let end = frames.end + engine.latency();
    let mut out = vec![[0.0; 2]; crate::engine::CHUNK];
    while (engine.pos as usize) < end {
        let pos = engine.pos as usize;
        engine.process_tapped(&mut out, |i, buf| {
            let Some(delay) = taps[i] else { return };
            let start = frames.start + delay;
            let first = start.saturating_sub(pos);
            let last = (start + span).saturating_sub(pos).min(buf.len());
            if first >= last {
                return;
            }
            let bins = &mut peaks[i];
            if bins.is_empty() {
                bins.resize(width, 0.0);
            }
            for (j, f) in buf[first..last].iter().enumerate() {
                let k = (pos + first + j - start) * width / span;
                bins[k] = bins[k].max(f[0].abs().max(f[1].abs()) as f32);
            }
        });
    }
    let mut rows = BTreeMap::new();
    for (t, bins) in req.project.tracks.iter().zip(peaks) {
        let peak = bins.iter().copied().fold(0.0, f32::max);
        if peak > 0.000016 {
            rows.insert(t.id.clone(), bins.iter().map(|x| (255.0 * x / peak).round() as u8).collect());
        }
    }
    rows
}
