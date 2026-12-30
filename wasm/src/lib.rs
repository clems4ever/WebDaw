//! The Web DAW engine for the browser: daw-core compiled to `wasm32-unknown-unknown`, behind a
//! small C-style interface that JavaScript (an AudioWorklet) calls directly, with no generated
//! bindings. Strings and files cross as (pointer, length) pairs in the module's memory, which
//! JavaScript gets with `daw_alloc` and gives back with `daw_free`.
//!
//! A session: `daw_new(sample_rate)`; `daw_add_file` for each file the project refers to (its
//! paths come from `daw_files` after loading, or from the project itself); `daw_load` with the
//! project's JSON; then `daw_process` once per audio block, which returns the address of the
//! block's interleaved stereo f32 samples. `daw_render` renders a range offline, as
//! `daw render` does on the server.

use daw_core::dsp::Frame;
use daw_core::engine::Engine;
use daw_core::instruments::AudioData;
use daw_core::files::Memory;
use daw_core::model::Project;
use daw_core::render::{render_with, RenderOpts};
use std::sync::Arc;

pub struct Session {
    sr: f64,
    files: Arc<Memory>,
    engine: Engine,
    project: Option<Arc<Project>>,
    /// Files arrived after the project was loaded: rebuild the graph before the next block.
    stale: bool,
    frames: Vec<Frame>,
    /// The last block or render, interleaved stereo.
    out: Vec<f32>,
    /// The last message for JavaScript (an error, or a JSON reply).
    text: String,
    /// The loudest sample per track since meters were last read (the engine reports per block).
    peaks: std::collections::BTreeMap<String, [f64; 2]>,
    /// Use only audio handed over with `import_audio` (the player in the audio thread).
    prepared_only: bool,
    light: bool,
    /// Audio handed over, kept for every rebuilt graph.
    imported: std::collections::HashMap<String, Arc<AudioData>>,
    /// Audio exported by `export_audio`, until the next export.
    export: Vec<(String, Arc<AudioData>)>,
    /// A private audition being rendered (`monitor_start`), a block per `monitor_next`.
    preview: Option<daw_core::monitor::Preview>,
}

/// What `monitor_start` began.
pub enum Monitored {
    /// an audition of this many frames, to be read with `monitor_next`
    Frames(usize),
    /// the thumbnails of a `sources` request, as JSON
    Sources(String),
}

impl Session {
    pub fn new(sr: f64) -> Session {
        let files = Arc::new(Memory::new());
        Session { sr, engine: Engine::with_files(sr, files.clone()), files, project: None, stale: false, frames: vec![], out: vec![], text: String::new(), peaks: Default::default(), prepared_only: false, light: false, imported: Default::default(), export: vec![], preview: None }
    }

    pub fn add_file(&mut self, path: &str, bytes: Vec<u8>) {
        self.files.insert(path, bytes);
        self.stale = self.project.is_some();
    }

    /// Load a project (the JSON of `GET /api/projects/{id}/state`'s `project`, or a
    /// project.json). Devices that still exist keep their state, as on the server.
    pub fn load(&mut self, json: &str) -> Result<(), String> {
        let p: Project = serde_json::from_str(json).map_err(|e| format!("not a project: {e}"))?;
        let p = Arc::new(p);
        self.engine.sync(p.clone());
        self.project = Some(p);
        Ok(())
    }

    /// Apply commands (a JSON array, as `POST /api/projects/{id}/commands` takes) to the loaded
    /// project, all or none; returns their results as a JSON array.
    pub fn apply(&mut self, json: &str) -> Result<String, String> {
        let cmds: Vec<serde_json::Value> = serde_json::from_str(json).map_err(|e| format!("not a JSON array of commands: {e}"))?;
        let mut p = self.project.as_deref().cloned().unwrap_or_else(|| Project::new("untitled"));
        let mut results = vec![];
        for (i, c) in cmds.iter().enumerate() {
            results.push(daw_core::commands::apply_command(&mut p, c).map_err(|e| format!("command {}: {e}", i + 1))?);
        }
        p.revision += 1;
        let p = Arc::new(p);
        self.engine().sync(p.clone());
        self.project = Some(p);
        Ok(serde_json::to_string(&results).unwrap_or_default())
    }

    /// The loaded project as JSON (a project.json).
    pub fn project_json(&self) -> String {
        self.project.as_ref().and_then(|p| serde_json::to_string(&**p).ok()).unwrap_or_default()
    }

    /// A fresh graph that sees every file now in memory, at the same place in the song.
    fn rebuild(&mut self) {
        self.stale = false;
        let Some(p) = self.project.clone() else { return };
        let mut e = Engine::with_files(self.sr, self.files.clone());
        e.prepared_only = self.prepared_only;
        e.light = self.light;
        for (k, a) in &self.imported {
            e.insert_audio(k, a.clone());
        }
        e.loop_range = self.engine.loop_range;
        e.sync(p);
        e.pos = self.engine.pos;
        // the new devices start silent: notes already sounding here are started again (chased)
        e.set_playing(self.engine.playing);
        self.engine = e;
    }

    pub fn engine(&mut self) -> &mut Engine {
        if self.stale {
            self.rebuild();
        }
        &mut self.engine
    }

    /// Lighter devices for machines that cannot keep up (see `Engine::light`). The devices are
    /// rebuilt with it: what is sounding stops, and plays on from the same position.
    pub fn set_light(&mut self, on: bool) {
        if self.light != on {
            self.light = on;
            self.engine.light = on;
            self.stale = true;
        }
    }

    /// Start a private audition of the loaded project (see `daw_core::monitor`): its length in
    /// frames, at the project's rate. `sources` requests are answered at once with JSON.
    pub fn monitor_start(&mut self, json: &str) -> Result<Monitored, String> {
        let body: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("not a monitor request: {e}"))?;
        let project = self.project.clone().ok_or("no project is loaded")?;
        let req = daw_core::monitor::request(&project, &body)?;
        self.preview = None;
        if req.mode == daw_core::monitor::Mode::Sources {
            let rows = daw_core::monitor::sources(&req, self.files.clone());
            return Ok(Monitored::Sources(serde_json::to_string(&rows).unwrap_or_default()));
        }
        let p = daw_core::monitor::Preview::new(&req, self.files.clone());
        let frames = p.frames;
        self.preview = Some(p);
        Ok(Monitored::Frames(frames))
    }

    /// The next block of the audition into `out` (interleaved stereo): its frames, or None
    /// when it is complete. A block can be empty while the engine warms up.
    pub fn monitor_next(&mut self) -> Option<usize> {
        let p = self.preview.as_mut()?;
        match p.next_block() {
            Some(block) => {
                self.out.clear();
                self.out.extend(block.iter().flat_map(|f| [f[0] as f32, f[1] as f32]));
                Some(block.len())
            }
            None => {
                self.preview = None;
                None
            }
        }
    }

    /// Only play audio handed over with `import_audio`: never decode, resample or stretch here.
    pub fn set_prepared_only(&mut self, on: bool) {
        self.prepared_only = on;
        self.engine.prepared_only = on;
    }

    /// Take audio prepared elsewhere (see `export_audio`); the graph picks it up before the
    /// next block.
    pub fn import_audio(&mut self, key: &str, frames: Vec<Frame>, sample_rate: f64) {
        let a = Arc::new(AudioData { frames, sample_rate });
        self.engine.insert_audio(key, a.clone());
        self.imported.insert(key.to_string(), a);
        self.stale = self.project.is_some();
    }

    /// Everything this session's engine has prepared for its project (decoded, resampled and
    /// time-stretched audio), ready to hand to a player.
    pub fn export_audio(&mut self) -> usize {
        self.export = self.engine().audio_entries();
        self.export.len()
    }

    /// The files the loaded project refers to that have not been added yet, as a JSON array.
    pub fn missing_files(&self) -> Vec<String> {
        self.project.as_ref().map(|p| p.files().into_iter().filter(|f| !self.files.contains(f)).collect()).unwrap_or_default()
    }

    /// Process `n` frames; returns them interleaved.
    pub fn process(&mut self, n: usize) -> &[f32] {
        self.frames.resize(n, [0.0; 2]);
        let mut frames = std::mem::take(&mut self.frames);
        self.engine().process(&mut frames);
        for (id, pk) in self.engine.meters() {
            let e = self.peaks.entry(id).or_insert([0.0; 2]);
            e[0] = e[0].max(pk[0]);
            e[1] = e[1].max(pk[1]);
        }
        self.out.clear();
        self.out.extend(frames.iter().flat_map(|f| [f[0] as f32, f[1] as f32]));
        self.frames = frames;
        &self.out
    }

    /// Render ticks [from, to) plus `tail` seconds, like the server's renderer.
    pub fn render(&mut self, from: i64, to: i64, tail: f64, oversample: usize) -> Result<&[f32], String> {
        let opts = RenderOpts { from, to, tail, oversample, sample_rate: Some(self.sr as u32), tracks: vec![], dry_master: false };
        self.render_opts(opts)
    }

    /// Render with every option, from JSON: {"from","to" (ticks; default the whole song),
    /// "tail" (s, default 2), "oversample" (default as `daw render`), "tracks" (a stem),
    /// "dry_master"}. At the session's rate.
    pub fn render_json(&mut self, json: &str) -> Result<&[f32], String> {
        let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("render options are not JSON: {e}"))?;
        let p = self.project.clone().ok_or("load a project first")?;
        let mut opts = RenderOpts::full(&p);
        if let Some(x) = v["from"].as_f64() { opts.from = x as i64; }
        if let Some(x) = v["to"].as_f64() { opts.to = x as i64; }
        if let Some(x) = v["tail"].as_f64() { opts.tail = x.max(0.0); }
        if let Some(x) = v["oversample"].as_u64() { opts.oversample = x as usize; }
        if let Some(t) = v["tracks"].as_array() { opts.tracks = t.iter().filter_map(|x| x.as_str().map(String::from)).collect(); }
        opts.dry_master = v["dry_master"].as_bool().unwrap_or(false);
        opts.sample_rate = Some(self.sr as u32);
        self.render_opts(opts)
    }

    fn render_opts(&mut self, opts: RenderOpts) -> Result<&[f32], String> {
        let p = self.project.clone().ok_or("load a project first")?;
        let r = render_with(&p, self.files.clone(), &opts);
        self.out.clear();
        self.out.extend(r.frames.iter().flat_map(|f| [f[0] as f32, f[1] as f32]));
        Ok(&self.out)
    }
}

// ------------------------------------------------------------------- the C-style interface
//
// Every function takes the session pointer `daw_new` returned. Pointers to bytes are into the
// module's memory; `(ptr, len)` strings are UTF-8.

/// # Safety
/// `ptr` must point to `len` readable bytes (or `len` must be 0).
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    }
}

unsafe fn text<'a>(ptr: *const u8, len: usize) -> &'a str {
    std::str::from_utf8(bytes(ptr, len)).unwrap_or("")
}

unsafe fn session<'a>(s: *mut Session) -> &'a mut Session {
    &mut *s
}

/// Reserve `len` bytes for JavaScript to write into.
#[no_mangle]
pub extern "C" fn daw_alloc(len: usize) -> *mut u8 {
    let mut v = Vec::<u8>::with_capacity(len.max(1));
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

/// # Safety
/// `ptr` and `len` must come from one `daw_alloc` call, freed once.
#[no_mangle]
pub unsafe extern "C" fn daw_free(ptr: *mut u8, len: usize) {
    drop(Vec::from_raw_parts(ptr, 0, len.max(1)));
}

#[no_mangle]
pub extern "C" fn daw_new(sample_rate: f64) -> *mut Session {
    Box::into_raw(Box::new(Session::new(sample_rate)))
}

/// # Safety
/// `s` must come from `daw_new`, dropped once.
#[no_mangle]
pub unsafe extern "C" fn daw_drop(s: *mut Session) {
    drop(Box::from_raw(s));
}

/// Add a file of the project (copied), under its path relative to the project folder.
///
/// # Safety
/// `s` from `daw_new`; the pointers to readable memory of the given lengths.
#[no_mangle]
pub unsafe extern "C" fn daw_add_file(s: *mut Session, path: *const u8, path_len: usize, data: *const u8, data_len: usize) {
    let s = session(s);
    s.add_file(text(path, path_len), bytes(data, data_len).to_vec());
}

/// Load a project from its JSON: 0, or -1 with the reason in `daw_text`.
///
/// # Safety
/// As for `daw_add_file`.
#[no_mangle]
pub unsafe extern "C" fn daw_load(s: *mut Session, json: *const u8, len: usize) -> i32 {
    let s = session(s);
    match s.load(text(json, len)) {
        Ok(()) => 0,
        Err(e) => {
            s.text = e;
            -1
        }
    }
}

/// Apply a JSON array of commands to the project (an empty one if none is loaded): 0 with
/// their results in `daw_text`, or -1 with the reason there (nothing is applied).
///
/// # Safety
/// As for `daw_add_file`.
#[no_mangle]
pub unsafe extern "C" fn daw_apply(s: *mut Session, json: *const u8, len: usize) -> i32 {
    let s = session(s);
    let (code, t) = match s.apply(text(json, len)) {
        Ok(r) => (0, r),
        Err(e) => (-1, e),
    };
    s.text = t;
    code
}

/// Put the project's JSON in `daw_text`; returns its length.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_project(s: *mut Session) -> usize {
    let s = session(s);
    s.text = s.project_json();
    s.text.len()
}

/// Play only audio handed over with `daw_import_audio` (on = 1): the player in the audio thread,
/// which must never spend seconds decoding.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_prepared_only(s: *mut Session, on: i32) {
    session(s).set_prepared_only(on != 0);
}

/// Light mode (on = 1): about half the CPU for a little more aliasing, for devices that cannot
/// play the song in real time.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_light(s: *mut Session, on: i32) {
    session(s).set_light(on != 0);
}

/// Put the audio the project plays but the engine lacks, as JSON [{"path","stretch"}], in
/// `daw_text`; returns its length.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_missing_audio(s: *mut Session) -> usize {
    let s = session(s);
    let list: Vec<serde_json::Value> = s.engine().missing_audio().into_iter().map(|(path, stretch)| serde_json::json!({"path": path, "stretch": stretch})).collect();
    s.text = serde_json::Value::Array(list).to_string();
    s.text.len()
}

/// Hand over prepared audio: `frames` interleaved stereo f64 samples at `sample_rate`, under
/// `key` (as exported).
///
/// # Safety
/// `s` from `daw_new`; `key` readable for `key_len` bytes, `data` for `2 * frames` f64s.
#[no_mangle]
pub unsafe extern "C" fn daw_import_audio(s: *mut Session, key: *const u8, key_len: usize, data: *const f64, frames: usize, sample_rate: f64) {
    let key = text(key, key_len).to_string();
    let v: Vec<Frame> = if frames == 0 { vec![] } else { std::slice::from_raw_parts(data as *const Frame, frames).to_vec() };
    session(s).import_audio(&key, v, sample_rate);
}

/// Snapshot the audio this engine has prepared; returns how many pieces. Read each with
/// `daw_audio_key` (into `daw_text`), `daw_audio_frames`, `daw_audio_len`, `daw_audio_rate`.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_export_audio(s: *mut Session) -> usize {
    session(s).export_audio()
}

/// # Safety
/// `s` from `daw_new`; `i` below the count `daw_export_audio` returned.
#[no_mangle]
pub unsafe extern "C" fn daw_audio_key(s: *mut Session, i: usize) -> usize {
    let s = session(s);
    s.text = s.export[i].0.clone();
    s.text.len()
}

/// The address of piece `i`'s interleaved stereo f64 samples.
///
/// # Safety
/// As for `daw_audio_key`.
#[no_mangle]
pub unsafe extern "C" fn daw_audio_frames(s: *mut Session, i: usize) -> *const f64 {
    session(s).export[i].1.frames.as_ptr() as *const f64
}

/// # Safety
/// As for `daw_audio_key`.
#[no_mangle]
pub unsafe extern "C" fn daw_audio_len(s: *mut Session, i: usize) -> usize {
    session(s).export[i].1.frames.len()
}

/// # Safety
/// As for `daw_audio_key`.
#[no_mangle]
pub unsafe extern "C" fn daw_audio_rate(s: *mut Session, i: usize) -> f64 {
    session(s).export[i].1.sample_rate
}

/// Put the files the project still needs, as a JSON array, in `daw_text`; returns its length.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_missing_files(s: *mut Session) -> usize {
    let s = session(s);
    s.text = serde_json::to_string(&s.missing_files()).unwrap_or_default();
    s.text.len()
}

/// The last message (error or JSON reply): its address; `daw_text_len` is its length.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_text(s: *mut Session) -> *const u8 {
    session(s).text.as_ptr()
}

/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_text_len(s: *mut Session) -> usize {
    session(s).text.len()
}

/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_set_playing(s: *mut Session, playing: i32) {
    session(s).engine().set_playing(playing != 0);
}

/// Move the playhead to a tick.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_seek(s: *mut Session, tick: f64) {
    session(s).engine().seek(tick);
}

/// The playhead, in ticks.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_position(s: *mut Session) -> f64 {
    session(s).engine().position_ticks()
}

/// Loop ticks [from, to); `to <= from` turns looping off.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_set_loop(s: *mut Session, from: f64, to: f64) {
    session(s).engine().loop_range = if to > from { Some((from as i64, to as i64)) } else { None };
}

/// Play or release a note on a track, heard in the next block.
///
/// # Safety
/// `s` from `daw_new`; `track` readable for `track_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn daw_note(s: *mut Session, track: *const u8, track_len: usize, pitch: u32, velocity: u32, on: i32) {
    let track = text(track, track_len).to_string();
    session(s).engine().live_note(&track, pitch.min(127) as u8, velocity.clamp(1, 127) as u8, on != 0);
}

/// Set a device's parameter now, without changing the project (a control being dragged).
///
/// # Safety
/// `s` from `daw_new`; the strings readable for their lengths.
#[no_mangle]
pub unsafe extern "C" fn daw_param(s: *mut Session, device: *const u8, device_len: usize, name: *const u8, name_len: usize, value: f64) {
    let (device, name) = (text(device, device_len).to_string(), text(name, name_len).to_string());
    session(s).engine().live_param(&device, &name, value);
}

/// Process `frames` frames; returns the address of `2 * frames` interleaved f32 samples, valid
/// until the next call.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_process(s: *mut Session, frames: usize) -> *const f32 {
    session(s).process(frames).as_ptr()
}

/// Render ticks [from, to) plus `tail` seconds at `oversample` times the rate; returns the number
/// of frames (or -1, reason in `daw_text`); `daw_out` is their address.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_render(s: *mut Session, from: f64, to: f64, tail: f64, oversample: u32) -> i64 {
    let s = session(s);
    match s.render(from as i64, to as i64, tail, oversample as usize) {
        Ok(out) => (out.len() / 2) as i64,
        Err(e) => {
            s.text = e;
            -1
        }
    }
}

/// Render with options given as JSON (see `Session::render_json`): frames, or -1 with the
/// reason in `daw_text`; `daw_out` is their address.
///
/// # Safety
/// As for `daw_add_file`.
#[no_mangle]
pub unsafe extern "C" fn daw_render_json(s: *mut Session, json: *const u8, len: usize) -> i64 {
    let s = session(s);
    let opts = text(json, len).to_string();
    match s.render_json(&opts) {
        Ok(out) => (out.len() / 2) as i64,
        Err(e) => {
            s.text = e;
            -1
        }
    }
}

/// Start a private audition (a JSON request, see `daw_core::monitor`): its length in frames, or
/// -2 for a `sources` request (whose JSON answer is then in `daw_text`), or -1 with the reason in
/// `daw_text`. Read the audio with `daw_monitor_next`.
///
/// # Safety
/// As for `daw_add_file`.
#[no_mangle]
pub unsafe extern "C" fn daw_monitor_start(s: *mut Session, json: *const u8, len: usize) -> i64 {
    let s = session(s);
    let req = text(json, len).to_string();
    match s.monitor_start(&req) {
        Ok(Monitored::Frames(n)) => n as i64,
        Ok(Monitored::Sources(json)) => {
            s.text = json;
            -2
        }
        Err(e) => {
            s.text = e;
            -1
        }
    }
}

/// The next block of the audition in `daw_out` (interleaved stereo): its frames (0 while
/// warming up), or -1 when it is complete.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_monitor_next(s: *mut Session) -> i64 {
    session(s).monitor_next().map(|n| n as i64).unwrap_or(-1)
}

/// Put each track's loudest sample since the last call, as JSON {track: [left, right]}, in
/// `daw_text`; returns its length.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_meters(s: *mut Session) -> usize {
    let s = session(s);
    let m: serde_json::Map<String, serde_json::Value> = std::mem::take(&mut s.peaks).into_iter().map(|(k, v)| (k, serde_json::json!([(v[0] * 1000.0).round() / 1000.0, (v[1] * 1000.0).round() / 1000.0]))).collect();
    s.text = serde_json::Value::Object(m).to_string();
    s.text.len()
}

/// Choose the devices whose measurements are wanted: JSON [{"id": "bass/eq", "fft": true}].
///
/// # Safety
/// As for `daw_add_file`.
#[no_mangle]
pub unsafe extern "C" fn daw_set_probes(s: *mut Session, json: *const u8, len: usize) {
    let list: Vec<(String, bool)> = serde_json::from_str::<serde_json::Value>(text(json, len))
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|d| Some((d.get("id")?.as_str()?.to_string(), d.get("fft").and_then(|x| x.as_bool()).unwrap_or(false))))
        .take(32)
        .collect();
    session(s).engine().set_probes(list);
}

/// Put what the watched devices measured, as a JSON array, in `daw_text`; returns its length.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_probes(s: *mut Session) -> usize {
    let s = session(s);
    let frames = s.engine().probe_frames();
    s.text = serde_json::Value::Array(frames).to_string();
    s.text.len()
}

/// Preview a track's fader and pan while dragged: offsets on what `revision` sets.
///
/// # Safety
/// `s` from `daw_new`; `track` readable for `track_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn daw_track(s: *mut Session, track: *const u8, track_len: usize, revision: f64, volume_db: f64, pan: f64) {
    let track = text(track, track_len).to_string();
    session(s).engine().live_track(&track, revision as u64, volume_db, pan);
}

/// Silence every voice and tail at once.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_panic(s: *mut Session) {
    session(s).engine().panic();
}

/// The address of the last block's or render's samples.
///
/// # Safety
/// `s` from `daw_new`.
#[no_mangle]
pub unsafe extern "C" fn daw_out(s: *mut Session) -> *const f32 {
    session(s).out.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone() -> Vec<u8> {
        let frames: Vec<Frame> = (0..48000).map(|i| { let v = (i as f64 * 0.03).sin() * 0.5; [v, v] }).collect();
        daw_core::wav::encode(&frames, 48000, daw_core::wav::BitDepth::F32, false)
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    #[test]
    fn a_session_plays_what_it_is_given() {
        let mut s = Session::new(48000.0);
        assert!(s.render(0, 960, 0.0, 1).is_err(), "nothing loaded");
        let r = s.apply(r#"[{"cmd":"add_track","name":"Loop","kind":"audio"},{"cmd":"add_audio_clip","track":"loop","path":"audio/t.wav","start":"1.1.0","length":"1b"}]"#).unwrap();
        assert!(r.starts_with('['));
        assert_eq!(s.missing_files(), vec!["audio/t.wav".to_string()]);
        s.engine().set_playing(true);
        assert_eq!(rms(s.process(4800)), 0.0, "silent without its file");
        s.add_file("audio/t.wav", tone());
        assert!(s.missing_files().is_empty());
        assert!(rms(s.process(4800)) > 0.1, "heard once the file arrives");
        // the project survives a round trip through JSON, and renders
        let json = s.project_json();
        let mut t = Session::new(48000.0);
        t.add_file("audio/t.wav", tone());
        t.load(&json).unwrap();
        assert!(rms(t.render(0, 960, 0.0, 1).unwrap()) > 0.1);
        assert!(t.load("{").unwrap_err().contains("not a project"));
        assert!(t.apply("{}").unwrap_err().contains("not a JSON array"));
        assert!(t.apply(r#"[{"cmd":"nope"}]"#).unwrap_err().starts_with("command 1:"));
    }

    #[test]
    fn the_c_interface_round_trips() {
        unsafe {
            let s = daw_new(48000.0);
            let cmds = br#"[{"cmd":"add_track","name":"Lead"}]"#;
            assert_eq!(daw_apply(s, cmds.as_ptr(), cmds.len()), 0);
            let len = daw_project(s);
            let json = std::str::from_utf8(std::slice::from_raw_parts(daw_text(s), len)).unwrap().to_string();
            assert!(json.contains("\"lead\"") && daw_text_len(s) == len);
            assert_eq!(daw_load(s, json.as_ptr(), json.len()), 0);
            assert_eq!(daw_load(s, b"x".as_ptr(), 1), -1);
            assert_eq!(daw_missing_files(s), 2, "[] : nothing missing");
            let track = b"lead";
            daw_note(s, track.as_ptr(), track.len(), 60, 100, 1);
            let dev = b"lead/synth";
            let name = b"cutoff";
            daw_param(s, dev.as_ptr(), dev.len(), name.as_ptr(), name.len(), 3000.0);
            let p = daw_process(s, 4800);
            assert!(rms(std::slice::from_raw_parts(p, 9600)) > 0.01);
            daw_set_loop(s, 0.0, 960.0);
            daw_set_playing(s, 1);
            daw_seek(s, 900.0);
            for _ in 0..20 {
                daw_process(s, 128);
            }
            assert!(daw_position(s) < 960.0);
            daw_set_loop(s, 0.0, 0.0);
            assert!(daw_render(s, 0.0, 960.0, 0.1, 1) > 0);
            assert!(!daw_out(s).is_null());
            let path = b"a.wav";
            let data = tone();
            daw_add_file(s, path.as_ptr(), path.len(), data.as_ptr(), data.len());
            let m = daw_alloc(16);
            daw_free(m, 16);
            daw_drop(s);
        }
    }
}
