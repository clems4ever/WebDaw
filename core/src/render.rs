//! Offline rendering: faster than real time, deterministic, optionally oversampled.

use crate::dsp::{decimate, Frame};
use crate::engine::Engine;
use crate::files::{Dir, Files};
use crate::model::{Project, TrackKind};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct RenderOpts {
    /// Range in ticks.
    pub from: i64,
    pub to: i64,
    /// Extra seconds after `to` so reverb and delay tails ring out.
    pub tail: f64,
    /// Run the whole engine at this multiple of the sample rate, then decimate (1, 2 or 4).
    pub oversample: usize,
    /// Output sample rate; defaults to the project's.
    pub sample_rate: Option<u32>,
    /// If non-empty, only these tracks are audible (stems).
    pub tracks: Vec<String>,
    /// Bypass master effects (for stems meant to be mixed elsewhere).
    pub dry_master: bool,
}

impl RenderOpts {
    pub fn full(project: &Project) -> RenderOpts {
        RenderOpts { from: 0, to: project.length.max(project.content_end()), tail: 2.0, oversample: DEFAULT_OVERSAMPLE, sample_rate: None, tracks: vec![], dry_master: false }
    }
}

/// Oversampling used when the caller does not ask for one: the devices are written to sound the
/// same at any rate, and twice the rate pushes what aliasing remains further down.
pub const DEFAULT_OVERSAMPLE: usize = 2;

pub struct Rendered {
    pub frames: Vec<Frame>,
    pub sample_rate: u32,
}

/// A private audition of `frames` (at the project's rate), as the Full mix hears it, delivered
/// to `sink` a block at a time until it returns false. See `crate::monitor`.
pub fn preview(project: Arc<Project>, dir: &Path, frames: std::ops::Range<usize>, sink: impl FnMut(&[Frame]) -> bool) {
    preview_solo(project, dir, frames, &[], sink);
}

/// As `preview`, hearing only the instrument and audio tracks in `solo` (all when empty).
pub fn preview_solo(project: Arc<Project>, dir: &Path, frames: std::ops::Range<usize>, solo: &[String], mut sink: impl FnMut(&[Frame]) -> bool) {
    let sample_rate = project.sample_rate;
    let req = crate::monitor::Request { project, mode: crate::monitor::Mode::Pcm, frames, solo: solo.to_vec() };
    let mut p = crate::monitor::Preview::new(&req, Arc::new(Dir(dir.to_path_buf())));
    debug_assert_eq!(p.sample_rate, sample_rate);
    while let Some(block) = p.next_block() {
        if !sink(block) {
            break;
        }
    }
}

/// Render a project whose files are in the folder `dir`.
pub fn render(project: &Project, dir: &Path, opts: &RenderOpts) -> Rendered {
    render_with(project, Arc::new(Dir(dir.to_path_buf())), opts)
}

/// Render a project whose files come from `files` (in memory, in the browser).
pub fn render_with(project: &Project, files: Arc<dyn Files>, opts: &RenderOpts) -> Rendered {
    let mut proj = project.clone();
    if !opts.tracks.is_empty() {
        // a stem is the mix with exactly these tracks soloed (a soloed bus brings what feeds it)
        for t in proj.tracks.iter_mut() {
            if t.kind != TrackKind::Master {
                t.solo = opts.tracks.contains(&t.id);
                if t.solo {
                    t.mute = false;
                }
            }
        }
    }
    if opts.dry_master {
        for t in proj.tracks.iter_mut().filter(|t| t.kind == TrackKind::Master) {
            t.effects.iter_mut().for_each(|d| d.bypass = true);
        }
    }
    let out_sr = opts.sample_rate.unwrap_or(proj.sample_rate);
    let os = opts.oversample.clamp(1, 4);
    let sr = out_sr as f64 * os as f64;
    let t0 = crate::clock::Stopwatch::start();
    let mut engine = Engine::with_files(sr, files);
    engine.sync(Arc::new(proj));
    let spt = engine.samples_per_tick();
    let start = (opts.from as f64 * spt).round() as i64;
    let end = (opts.to as f64 * spt).round() as i64;
    let latency = engine.latency();
    let total = (end - start).max(0) as usize + (opts.tail.max(0.0) * sr) as usize;
    // round up so decimation has whole output samples
    let total = total.div_ceil(os) * os;
    engine.pos = start;
    engine.set_playing(true);
    let mut buf = vec![[0.0; 2]; total + latency];
    // play the range, then stop the transport and let tails ring out
    let play_len = ((end - start).max(0) as usize).min(buf.len());
    let (head, tail) = buf.split_at_mut(play_len);
    for chunk in head.chunks_mut(4096) {
        engine.process(chunk);
    }
    engine.set_playing(false);
    for chunk in tail.chunks_mut(4096) {
        engine.process(chunk);
    }
    // drop the graph's own delay so the file starts exactly at `from`
    let frames = &buf[latency..];
    let engine_secs = t0.secs();
    let mut frames = if os > 1 { decimate(frames, os) } else { frames.to_vec() };
    let decimate_secs = t0.secs() - engine_secs;
    let t2 = crate::clock::Stopwatch::start();
    // A limiter that ends the master chain promises a ceiling. Limiting happens at the engine
    // rate, and decimation or inter-sample peaks can overshoot it slightly, so the finished
    // file is trimmed by a constant gain until its true peak honours the ceiling.
    let master = project.master();
    if !opts.dry_master {
        if let Some(lim) = master.effects.iter().rev().find(|d| !d.bypass).filter(|d| d.kind == "limiter") {
            let ceiling = crate::dsp::db_to_gain(lim.params.get("ceiling").copied().unwrap_or(-1.0));
            let tp = crate::analyze::true_peak(&frames);
            if tp > ceiling {
                let g = ceiling / tp;
                frames.iter_mut().for_each(|f| {
                    f[0] *= g;
                    f[1] *= g;
                });
            }
        }
    }
    if std::env::var_os("DAW_TIMING").is_some() {
        for (id, secs) in engine.cpu() {
            eprintln!("  {id}: {secs:.2}s");
        }
        eprintln!("engine {:.2}s, decimate {:.2}s, true-peak trim {:.2}s", engine_secs, decimate_secs, t2.secs());
    }
    Rendered { frames, sample_rate: out_sr }
}
