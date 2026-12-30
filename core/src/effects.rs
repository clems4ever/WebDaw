//! Built-in effects.

use std::f64::consts::FRAC_1_SQRT_2;
use crate::dsp::*;
use std::collections::VecDeque;
use std::f64::consts::PI;

pub struct FxCtx<'a> {
    pub sr: f64,
    pub tempo: f64,
    /// Sidechain key signal for this block, if the device has one routed.
    pub key: Option<&'a [Frame]>,
}

pub trait Effect: Send + Sync {
    fn graph_mut(&mut self) -> Option<&mut crate::graph::Graph> { None }
    fn set_param(&mut self, name: &str, v: f64);
    fn process(&mut self, buf: &mut [Frame], ctx: &FxCtx);
    /// Processing delay in samples, reported for latency compensation.
    fn latency(&self) -> usize {
        0
    }
    fn reset(&mut self) {}
    /// Restore a saved plugin state (a patch). Called once, before any params are set.
    fn set_state(&mut self, _state: &[u8]) {}
    /// Gain reduction in dB (>= 0) over the last processed block, for dynamics devices.
    fn gain_reduction(&self) -> Option<f64> {
        None
    }
}

pub fn create_effect(kind: &str, sr: f64) -> Option<Box<dyn Effect>> {
    create_effect_with(kind, sr, false)
}

/// As `create_effect`; `light` lowers the saturator's oversampling from 4x to 2x.
pub fn create_effect_with(kind: &str, sr: f64, light: bool) -> Option<Box<dyn Effect>> {
    Some(match kind {
        "graph_fx" => Box::new(crate::graph::Graph::new(sr, true)),
        "eq" => Box::new(Eq::new(sr)),
        "compressor" => Box::new(Compressor::new(sr)),
        "reverb" => Box::new(Reverb::new(sr)),
        "delay" => Box::new(Delay::new(sr)),
        "chorus" => Box::new(Chorus::new(sr)),
        "saturator" => Box::new(Saturator::new(light)),
        "limiter" => Box::new(Limiter::new(sr)),
        "filter" => Box::new(FilterFx::new(sr)),
        "width" => Box::new(Width::new(sr)),
        "gain" => Box::new(GainFx { gain: 1.0, cur: 1.0 }),
        _ => return None,
    })
}

// ------------------------------------------------------------------------- eq

pub struct Eq {
    sr: f64,
    hp_freq: f64,
    lp_freq: f64,
    low: (f64, f64),
    mid1: (f64, f64, f64),
    mid2: (f64, f64, f64),
    high: (f64, f64),
    /// Index into EQ_SLOPE_Q: 12, 24, 36 or 48 dB/octave.
    hp_slope: usize,
    lp_slope: usize,
    /// 0..4 high-pass sections, 4 low shelf, 5 and 6 peaks, 7 high shelf, 8..12 low-pass sections.
    bands: [[Biquad; 2]; 12],
    active: [bool; 12],
    dirty: bool,
}

/// Q of each second-order section of a Butterworth filter, for 12, 24, 36 and 48 dB/octave.
pub const EQ_SLOPE_Q: [&[f64]; 4] = [&[FRAC_1_SQRT_2], &[0.5412, 1.3066], &[0.5176, FRAC_1_SQRT_2, 1.9319], &[0.5098, 0.6013, 0.9, 2.5629]];

impl Eq {
    fn new(sr: f64) -> Eq {
        Eq {
            sr,
            hp_freq: 0.0,
            lp_freq: 22000.0,
            low: (100.0, 0.0),
            mid1: (400.0, 0.0, 1.0),
            mid2: (2500.0, 0.0, 1.0),
            high: (8000.0, 0.0),
            hp_slope: 0,
            lp_slope: 0,
            bands: [[Biquad::default(); 2]; 12],
            active: [false; 12],
            dirty: true,
        }
    }

    fn update(&mut self) {
        let sr = self.sr;
        let hp_q: &[f64] = if self.hp_freq > 10.0 { EQ_SLOPE_Q[self.hp_slope.min(3)] } else { &[] };
        let lp_q: &[f64] = if self.lp_freq < 21000.0 && self.lp_freq < sr * 0.45 { EQ_SLOPE_Q[self.lp_slope.min(3)] } else { &[] };
        for i in 0..4 {
            self.active[i] = i < hp_q.len();
            self.active[8 + i] = i < lp_q.len();
        }
        for i in 4..8 {
            self.active[i] = true;
        }
        for ch in 0..2 {
            for i in 0..4 {
                match hp_q.get(i) {
                    Some(q) => self.bands[i][ch].highpass(self.hp_freq, *q, sr),
                    None => self.bands[i][ch].identity(),
                }
                match lp_q.get(i) {
                    Some(q) => self.bands[8 + i][ch].lowpass(self.lp_freq, *q, sr),
                    None => self.bands[8 + i][ch].identity(),
                }
            }
            self.bands[4][ch].low_shelf(self.low.0, self.low.1, sr);
            self.bands[5][ch].peak(self.mid1.0, self.mid1.2, self.mid1.1, sr);
            self.bands[6][ch].peak(self.mid2.0, self.mid2.2, self.mid2.1, sr);
            self.bands[7][ch].high_shelf(self.high.0, self.high.1, sr);
        }
        self.dirty = false;
    }
}

impl Effect for Eq {
    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "hp_freq" => self.hp_freq = v,
            "lp_freq" => self.lp_freq = v,
            "low_freq" => self.low.0 = v,
            "low_gain" => self.low.1 = v,
            "mid1_freq" => self.mid1.0 = v,
            "mid1_gain" => self.mid1.1 = v,
            "mid1_q" => self.mid1.2 = v,
            "mid2_freq" => self.mid2.0 = v,
            "mid2_gain" => self.mid2.1 = v,
            "mid2_q" => self.mid2.2 = v,
            "high_freq" => self.high.0 = v,
            "high_gain" => self.high.1 = v,
            "hp_slope" => self.hp_slope = (v.round().max(0.0) as usize).min(3),
            "lp_slope" => self.lp_slope = (v.round().max(0.0) as usize).min(3),
            _ => return,
        }
        self.dirty = true;
    }

    fn process(&mut self, buf: &mut [Frame], _ctx: &FxCtx) {
        if self.dirty {
            self.update();
        }
        for f in buf.iter_mut() {
            for ch in 0..2 {
                let mut x = f[ch];
                // unused high-pass and low-pass sections pass the signal unchanged and hold no
                // state, so they are skipped
                for (b, on) in self.bands.iter_mut().zip(self.active.iter()) {
                    if *on {
                        x = b[ch].tick(x);
                    }
                }
                f[ch] = x;
            }
        }
    }

    fn reset(&mut self) {
        for b in self.bands.iter_mut() {
            b[0].reset();
            b[1].reset();
        }
    }
}

// ----------------------------------------------------------------- compressor

pub struct Compressor {
    sr: f64,
    threshold: f64,
    ratio: f64,
    attack: f64,
    release: f64,
    knee: f64,
    makeup: f64,
    mix: f64,
    env_db: f64,
    /// Largest gain reduction in the last block, for the meter.
    gr_block: f64,
}

impl Compressor {
    fn new(sr: f64) -> Compressor {
        Compressor { sr, threshold: -18.0, ratio: 4.0, attack: 10.0, release: 120.0, knee: 6.0, makeup: 0.0, mix: 1.0, env_db: 0.0, gr_block: 0.0 }
    }
}

impl Effect for Compressor {
    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "threshold" => self.threshold = v,
            "ratio" => self.ratio = v.max(1.0),
            "attack" => self.attack = v,
            "release" => self.release = v,
            "knee" => self.knee = v,
            "makeup" => self.makeup = v,
            "mix" => self.mix = v,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [Frame], ctx: &FxCtx) {
        let att = (-1.0 / (self.attack.max(0.05) * 0.001 * self.sr)).exp();
        let rel = (-1.0 / (self.release.max(1.0) * 0.001 * self.sr)).exp();
        let makeup = db_to_gain(self.makeup);
        let slope = 1.0 - 1.0 / self.ratio;
        let knee = self.knee.max(0.0);
        self.gr_block = 0.0;
        for (i, f) in buf.iter_mut().enumerate() {
            let k = match ctx.key {
                Some(key) if i < key.len() => key[i],
                _ => *f,
            };
            let level = k[0].abs().max(k[1].abs());
            let db = gain_to_db(level);
            let over = db - self.threshold;
            // static curve with a quadratic soft knee; `gr` is the gain reduction in dB (>= 0)
            let gr = if knee > 0.0 && over.abs() * 2.0 <= knee {
                slope * (over + knee / 2.0) * (over + knee / 2.0) / (2.0 * knee)
            } else if over > 0.0 {
                slope * over
            } else {
                0.0
            };
            let c = if gr > self.env_db { att } else { rel };
            self.env_db = gr + (self.env_db - gr) * c;
            self.gr_block = self.gr_block.max(self.env_db);
            let g = db_to_gain(-self.env_db) * makeup;
            f[0] = f[0] * (1.0 - self.mix) + f[0] * g * self.mix;
            f[1] = f[1] * (1.0 - self.mix) + f[1] * g * self.mix;
        }
    }

    fn reset(&mut self) {
        self.env_db = 0.0;
    }

    fn gain_reduction(&self) -> Option<f64> {
        Some(self.gr_block)
    }
}

// --------------------------------------------------------------------- reverb

const FDN: usize = 8;
const FDN_LENS: [f64; FDN] = [0.0297, 0.0371, 0.0411, 0.0437, 0.0503, 0.0571, 0.0617, 0.0683];
const AP_LENS: [f64; 4] = [0.0047, 0.0036, 0.0127, 0.0093];

struct Allpass {
    line: DelayLine,
    len: usize,
    g: f64,
}

impl Allpass {
    fn new(len: usize, g: f64) -> Allpass {
        Allpass { line: DelayLine::new(len + 2), len, g }
    }
    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let d = self.line.read(self.len);
        let w = x + d * self.g;
        self.line.write(w);
        d - w * self.g
    }
}

pub struct Reverb {
    sr: f64,
    size: f64,
    decay: f64,
    predelay: f64,
    damping: f64,
    low_cut: f64,
    mix: f64,
    width: f64,
    modulation: f64,
    pre: [DelayLine; 2],
    diff: [Vec<Allpass>; 2],
    lines: Vec<DelayLine>,
    damp: [OnePole; FDN],
    lens: [f64; FDN],
    gains: [f64; FDN],
    hp: [OnePole; 2],
    lfo: f64,
    dirty: bool,
}

impl Reverb {
    fn new(sr: f64) -> Reverb {
        let mk = |scale: f64| AP_LENS.iter().map(|l| Allpass::new((l * scale * sr) as usize, 0.6)).collect::<Vec<_>>();
        Reverb {
            sr,
            size: 0.6,
            decay: 2.5,
            predelay: 15.0,
            damping: 0.5,
            low_cut: 150.0,
            mix: 0.25,
            width: 1.0,
            modulation: 0.3,
            pre: [DelayLine::new((0.25 * sr) as usize), DelayLine::new((0.25 * sr) as usize)],
            diff: [mk(1.0), mk(1.07)],
            lines: (0..FDN).map(|_| DelayLine::new((0.2 * sr) as usize)).collect(),
            damp: [OnePole::default(); FDN],
            lens: [0.0; FDN],
            gains: [0.0; FDN],
            hp: [OnePole::default(); 2],
            lfo: 0.0,
            dirty: true,
        }
    }

    #[allow(clippy::needless_range_loop)] // parallel per-channel / per-line arrays are indexed together
    fn update(&mut self) {
        let scale = 0.4 + self.size * 1.6;
        for i in 0..FDN {
            self.lens[i] = FDN_LENS[i] * scale * self.sr;
            // gain per pass so the loop decays 60 dB in `decay` seconds
            self.gains[i] = 10f64.powf(-3.0 * self.lens[i] / (self.decay.max(0.1) * self.sr));
            let f = 18000.0 * (1.0 - self.damping).powi(2) + 800.0;
            self.damp[i].set_freq(f, self.sr);
        }
        for h in self.hp.iter_mut() {
            h.set_freq(self.low_cut.max(10.0), self.sr);
        }
        self.dirty = false;
    }
}

impl Effect for Reverb {
    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "size" => self.size = v,
            "decay" => self.decay = v,
            "predelay" => self.predelay = v,
            "damping" => self.damping = v,
            "low_cut" => self.low_cut = v,
            "mix" => {
                self.mix = v;
                return;
            }
            "width" => {
                self.width = v;
                return;
            }
            "modulation" => {
                self.modulation = v;
                return;
            }
            _ => return,
        }
        self.dirty = true;
    }

    #[allow(clippy::needless_range_loop)] // parallel per-channel / per-line arrays are indexed together
    fn process(&mut self, buf: &mut [Frame], _ctx: &FxCtx) {
        if self.dirty {
            self.update();
        }
        let pre = (self.predelay * 0.001 * self.sr).max(1.0) as usize;
        let lfo_inc = 2.0 * PI * 0.7 / self.sr;
        let mod_depth = self.modulation * 0.0004 * self.sr;
        let norm = 2.0 / FDN as f64;
        for f in buf.iter_mut() {
            let dry = *f;
            self.pre[0].write(dry[0]);
            self.pre[1].write(dry[1]);
            let mut inl = self.pre[0].read(pre);
            let mut inr = self.pre[1].read(pre);
            for ap in self.diff[0].iter_mut() {
                inl = ap.tick(inl);
            }
            for ap in self.diff[1].iter_mut() {
                inr = ap.tick(inr);
            }
            self.lfo += lfo_inc;
            if self.lfo > 2.0 * PI {
                self.lfo -= 2.0 * PI;
            }
            let mut outs = [0.0; FDN];
            let mut sum = 0.0;
            for i in 0..FDN {
                let m = if i < 2 { sin(self.lfo + i as f64 * PI / 2.0) * mod_depth } else { 0.0 };
                let o = self.lines[i].read_frac(self.lens[i] + m);
                let o = self.damp[i].lp(o) * self.gains[i];
                outs[i] = o;
                sum += o;
            }
            // Householder feedback matrix: x - (2/N) * sum(x)
            let fb = sum * norm;
            let mut wl = 0.0;
            let mut wr = 0.0;
            for i in 0..FDN {
                let input = if i % 2 == 0 { inl } else { inr };
                self.lines[i].write(input + outs[i] - fb);
                let sign = if (i / 2) % 2 == 0 { 1.0 } else { -1.0 };
                if i % 2 == 0 {
                    wl += outs[i] * sign;
                } else {
                    wr += outs[i] * sign;
                }
            }
            wl = self.hp[0].hp(wl) * 0.5;
            wr = self.hp[1].hp(wr) * 0.5;
            let mid = (wl + wr) * 0.5;
            let side = (wl - wr) * 0.5 * self.width;
            f[0] = dry[0] * (1.0 - self.mix) + (mid + side) * self.mix;
            f[1] = dry[1] * (1.0 - self.mix) + (mid - side) * self.mix;
        }
    }

    fn reset(&mut self) {
        for l in self.lines.iter_mut() {
            l.clear();
        }
        for p in self.pre.iter_mut() {
            p.clear();
        }
        for d in self.diff.iter_mut() {
            for ap in d.iter_mut() {
                ap.line.clear();
            }
        }
        self.damp.iter_mut().chain(self.hp.iter_mut()).for_each(|f| f.z = 0.0);
    }
}

// ---------------------------------------------------------------------- delay

/// Sync options, in beats; index 0 means "use time_ms".
pub const DELAY_SYNC: [(&str, f64); 9] =
    [("off", 0.0), ("1/16", 0.25), ("1/8t", 1.0 / 3.0), ("1/8", 0.5), ("1/8.", 0.75), ("1/4", 1.0), ("1/4.", 1.5), ("1/2", 2.0), ("3/16", 0.75)];

pub struct Delay {
    sr: f64,
    sync: usize,
    time_ms: f64,
    feedback: f64,
    ping_pong: bool,
    low_cut: f64,
    high_cut: f64,
    mix: f64,
    lines: [DelayLine; 2],
    lp: [OnePole; 2],
    hp: [OnePole; 2],
    cur_delay: f64,
}

impl Delay {
    fn new(sr: f64) -> Delay {
        let max = (sr * 4.0) as usize;
        Delay {
            sr,
            sync: 4,
            time_ms: 350.0,
            feedback: 0.4,
            ping_pong: true,
            low_cut: 200.0,
            high_cut: 6000.0,
            mix: 0.25,
            lines: [DelayLine::new(max), DelayLine::new(max)],
            lp: [OnePole::default(); 2],
            hp: [OnePole::default(); 2],
            cur_delay: 0.0,
        }
    }
}

impl Effect for Delay {
    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "sync" => self.sync = (v.round() as usize).min(DELAY_SYNC.len() - 1),
            "time_ms" => self.time_ms = v,
            "feedback" => self.feedback = v.clamp(0.0, 0.98),
            "ping_pong" => self.ping_pong = v >= 0.5,
            "low_cut" => self.low_cut = v,
            "high_cut" => self.high_cut = v,
            "mix" => self.mix = v,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [Frame], ctx: &FxCtx) {
        let secs = if self.sync == 0 { self.time_ms * 0.001 } else { DELAY_SYNC[self.sync].1 * 60.0 / ctx.tempo };
        let target = (secs * self.sr).clamp(2.0, (self.lines[0].len() - 4) as f64);
        if self.cur_delay == 0.0 {
            self.cur_delay = target;
        }
        for ch in 0..2 {
            self.lp[ch].set_freq(self.high_cut, self.sr);
            self.hp[ch].set_freq(self.low_cut, self.sr);
        }
        for f in buf.iter_mut() {
            // glide to a new delay time instead of jumping
            self.cur_delay += (target - self.cur_delay) * 0.0005;
            let dl = self.lines[0].read_frac(self.cur_delay);
            let dr = self.lines[1].read_frac(self.cur_delay);
            let fl = self.hp[0].hp(self.lp[0].lp(dl)) * self.feedback;
            let fr = self.hp[1].hp(self.lp[1].lp(dr)) * self.feedback;
            if self.ping_pong {
                let mono = (f[0] + f[1]) * 0.5;
                self.lines[0].write(mono + fr);
                self.lines[1].write(fl);
            } else {
                self.lines[0].write(f[0] + fl);
                self.lines[1].write(f[1] + fr);
            }
            f[0] = f[0] * (1.0 - self.mix) + dl * self.mix;
            f[1] = f[1] * (1.0 - self.mix) + dr * self.mix;
        }
    }

    fn reset(&mut self) {
        self.lines[0].clear();
        self.lines[1].clear();
        self.lp.iter_mut().chain(self.hp.iter_mut()).for_each(|f| f.z = 0.0);
    }
}

// --------------------------------------------------------------------- chorus

pub struct Chorus {
    sr: f64,
    rate: f64,
    depth: f64,
    mix: f64,
    lines: [DelayLine; 2],
    phase: f64,
}

impl Chorus {
    fn new(sr: f64) -> Chorus {
        let n = (sr * 0.06) as usize;
        Chorus { sr, rate: 0.6, depth: 0.5, mix: 0.5, lines: [DelayLine::new(n), DelayLine::new(n)], phase: 0.0 }
    }
}

impl Effect for Chorus {
    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "rate" => self.rate = v,
            "depth" => self.depth = v,
            "mix" => self.mix = v,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [Frame], _ctx: &FxCtx) {
        let base = 0.012 * self.sr;
        let depth = self.depth * 0.006 * self.sr;
        let inc = self.rate / self.sr;
        for f in buf.iter_mut() {
            self.phase += inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            self.lines[0].write(f[0]);
            self.lines[1].write(f[1]);
            let mut wet = [0.0; 2];
            // three taps per channel, 120 degrees apart, opposite phase between channels
            for k in 0..3 {
                let ph = self.phase + k as f64 / 3.0;
                wet[0] += self.lines[0].read_frac(base + depth * sin_turns(ph));
                wet[1] += self.lines[1].read_frac(base + depth * sin_turns(ph + 0.25));
            }
            f[0] = f[0] * (1.0 - self.mix * 0.5) + wet[0] / 3.0 * self.mix;
            f[1] = f[1] * (1.0 - self.mix * 0.5) + wet[1] / 3.0 * self.mix;
        }
    }

    fn reset(&mut self) {
        self.lines[0].clear();
        self.lines[1].clear();
    }
}

// ------------------------------------------------------------------ saturator

/// Waveshaper running at 4x the sample rate to keep harmonics from aliasing.
pub struct Saturator {
    drive: f64,
    mode: usize,
    mix: f64,
    output: f64,
    outer: Halfband,
    inner: Halfband,
    dry: [DelayLine; 2],
    /// 2x only (light mode): the inner stage is skipped
    light: bool,
}

const SAT_OUTER: usize = 63;
const SAT_INNER: usize = 33;

impl Saturator {
    fn new(light: bool) -> Saturator {
        let lat = (SAT_OUTER - 1) / 2 + (SAT_INNER - 1) / 4;
        Saturator {
            drive: 6.0,
            mode: 0,
            mix: 1.0,
            output: 0.0,
            outer: Halfband::new(SAT_OUTER),
            inner: Halfband::new(SAT_INNER),
            dry: [DelayLine::new(lat + 2), DelayLine::new(lat + 2)],
            light,
        }
    }

    #[inline]
    fn shape(mode: usize, x: f64) -> f64 {
        match mode {
            1 => {
                // soft clip (cubic)
                let x = x.clamp(-1.5, 1.5);
                x - x * x * x * (4.0 / 27.0)
            }
            2 => x.clamp(-1.0, 1.0),
            3 => {
                // asymmetric "tube": even harmonics
                let y = tanh(x + 0.2) - 0.2f64.tanh();
                y * 1.05
            }
            _ => tanh(x),
        }
    }
}

impl Effect for Saturator {
    fn reset(&mut self) {
        self.outer.clear();
        self.inner.clear();
        self.dry.iter_mut().for_each(|d| d.clear());
    }

    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "drive" => self.drive = v,
            "mode" => self.mode = v.round() as usize,
            "mix" => self.mix = v,
            "output" => self.output = v,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [Frame], _ctx: &FxCtx) {
        let pre = db_to_gain(self.drive);
        let post = db_to_gain(self.output) / pre.max(1.0).powf(0.6);
        let lat = self.latency();
        let mode = self.mode;
        let shape = |x: Frame| [Self::shape(mode, x[0] * pre), Self::shape(mode, x[1] * pre)];
        for f in buf.iter_mut() {
            let x = *f;
            let two = self.outer.up(x);
            let mut down2 = [[0.0; 2]; 2];
            if self.light {
                down2 = [shape(two[0]), shape(two[1])];
            } else {
                for (j, s) in two.iter().enumerate() {
                    let four = self.inner.up(*s);
                    down2[j] = self.inner.down([shape(four[0]), shape(four[1])]);
                }
            }
            let wet = self.outer.down(down2);
            for ch in 0..2 {
                self.dry[ch].write(x[ch]);
                let dry = self.dry[ch].read(lat + 1);
                f[ch] = dry * (1.0 - self.mix) + wet[ch] * post * self.mix;
            }
        }
    }

    fn latency(&self) -> usize {
        if self.light {
            (SAT_OUTER - 1) / 2
        } else {
            (SAT_OUTER - 1) / 2 + (SAT_INNER - 1) / 4
        }
    }
}

// -------------------------------------------------------------------- limiter

/// Lookahead brickwall limiter. Gain is the sliding minimum of the required gain,
/// smoothed with a moving average, so the output never exceeds the ceiling.
pub struct Limiter {
    sr: f64,
    gain: f64,
    ceiling: f64,
    release: f64,
    look: usize,
    delay: [DelayLine; 2],
    env: f64,
    window: VecDeque<(u64, f64)>,
    avg_buf: Vec<f64>,
    avg_pos: usize,
    avg_sum: f64,
    n: u64,
    pub reduction_db: f64,
}

impl Limiter {
    fn new(sr: f64) -> Limiter {
        let look = (0.005 * sr) as usize;
        Limiter {
            sr,
            gain: 0.0,
            ceiling: -1.0,
            release: 100.0,
            look,
            delay: [DelayLine::new(look + 2), DelayLine::new(look + 2)],
            env: 1.0,
            window: VecDeque::new(),
            avg_buf: vec![1.0; look],
            avg_pos: 0,
            avg_sum: look as f64,
            n: 0,
            reduction_db: 0.0,
        }
    }
}

impl Effect for Limiter {
    fn reset(&mut self) {
        self.delay.iter_mut().for_each(|d| d.clear());
        self.env = 1.0;
        self.window.clear();
        self.avg_buf.iter_mut().for_each(|x| *x = 1.0);
        self.avg_pos = 0;
        self.avg_sum = self.look as f64;
        self.reduction_db = 0.0;
    }

    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "gain" => self.gain = v,
            "ceiling" => self.ceiling = v,
            "release" => self.release = v,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [Frame], _ctx: &FxCtx) {
        let pre = db_to_gain(self.gain);
        let ceil = db_to_gain(self.ceiling);
        let rel = 1.0 - (-1.0 / (self.release.max(1.0) * 0.001 * self.sr)).exp();
        let look = self.look as u64;
        let mut min_g: f64 = 1.0;
        for f in buf.iter_mut() {
            let x = [f[0] * pre, f[1] * pre];
            let peak = x[0].abs().max(x[1].abs());
            let need = if peak > ceil { ceil / peak } else { 1.0 };
            // release towards unity, but never above what this sample needs
            self.env = (self.env + (1.0 - self.env) * rel).min(need);
            // sliding minimum over the lookahead window
            while let Some(&(_, g)) = self.window.back() {
                if g >= self.env {
                    self.window.pop_back();
                } else {
                    break;
                }
            }
            self.window.push_back((self.n, self.env));
            while let Some(&(i, _)) = self.window.front() {
                if i + look <= self.n {
                    self.window.pop_front();
                } else {
                    break;
                }
            }
            let m = self.window.front().map(|w| w.1).unwrap_or(1.0);
            // moving average of the minimum gives a smooth attack that lands exactly on time
            self.avg_sum += m - self.avg_buf[self.avg_pos];
            self.avg_buf[self.avg_pos] = m;
            self.avg_pos = (self.avg_pos + 1) % self.avg_buf.len();
            if self.n.is_multiple_of(4096) {
                self.avg_sum = self.avg_buf.iter().sum();
            }
            let g = (self.avg_sum / self.avg_buf.len() as f64).min(1.0);
            self.n += 1;
            self.delay[0].write(x[0]);
            self.delay[1].write(x[1]);
            let d = self.look;
            f[0] = (self.delay[0].read(d) * g).clamp(-ceil, ceil);
            f[1] = (self.delay[1].read(d) * g).clamp(-ceil, ceil);
            min_g = min_g.min(g);
        }
        self.reduction_db = -gain_to_db(min_g);
    }

    fn latency(&self) -> usize {
        self.look - 1
    }

    fn gain_reduction(&self) -> Option<f64> {
        Some(self.reduction_db)
    }
}

// --------------------------------------------------------------------- filter

pub struct FilterFx {
    sr: f64,
    mode: FilterMode,
    cutoff: f64,
    resonance: f64,
    lfo_rate: f64,
    lfo_depth: f64,
    phase: f64,
    f: [Svf; 2],
    cur: f64,
}

impl FilterFx {
    fn new(sr: f64) -> FilterFx {
        FilterFx { sr, mode: FilterMode::Lp, cutoff: 2000.0, resonance: 0.2, lfo_rate: 0.5, lfo_depth: 0.0, phase: 0.0, f: [Svf::default(); 2], cur: 0.0 }
    }
}

impl Effect for FilterFx {
    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "type" => self.mode = FilterMode::from_index(v),
            "cutoff" => self.cutoff = v,
            "resonance" => self.resonance = v,
            "lfo_rate" => self.lfo_rate = v,
            "lfo_depth" => self.lfo_depth = v,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [Frame], _ctx: &FxCtx) {
        let q = 0.5 + self.resonance * self.resonance * 12.0;
        if self.cur == 0.0 {
            self.cur = self.cutoff;
        }
        for chunk in buf.chunks_mut(16) {
            self.phase = (self.phase + self.lfo_rate * chunk.len() as f64 / self.sr).fract();
            // smooth cutoff changes so automation does not zipper
            self.cur += (self.cutoff - self.cur) * 0.2;
            let fc = self.cur * 2f64.powf((2.0 * PI * self.phase).sin() * self.lfo_depth / 12.0);
            self.f[0].set(fc, q, self.sr);
            self.f[1].set(fc, q, self.sr);
            for f in chunk.iter_mut() {
                f[0] = self.f[0].process(f[0], self.mode);
                f[1] = self.f[1].process(f[1], self.mode);
            }
        }
    }

    fn reset(&mut self) {
        self.f[0].reset();
        self.f[1].reset();
    }
}

// ---------------------------------------------------------------------- width

/// Mid/side width with optional mono-below-frequency for bass.
pub struct Width {
    sr: f64,
    width: f64,
    bass_mono: f64,
    lp: OnePole,
}

impl Width {
    fn new(sr: f64) -> Width {
        Width { sr, width: 1.0, bass_mono: 0.0, lp: OnePole::default() }
    }
}

impl Effect for Width {
    fn reset(&mut self) {
        self.lp.z = 0.0;
    }

    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "width" => self.width = v,
            "bass_mono" => self.bass_mono = v,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [Frame], _ctx: &FxCtx) {
        self.lp.set_freq(self.bass_mono.max(10.0), self.sr);
        for f in buf.iter_mut() {
            let mid = (f[0] + f[1]) * 0.5;
            let mut side = (f[0] - f[1]) * 0.5;
            if self.bass_mono > 10.0 {
                side = self.lp.hp(side);
            }
            side *= self.width;
            f[0] = mid + side;
            f[1] = mid - side;
        }
    }
}

// ----------------------------------------------------------------------- gain

pub struct GainFx {
    gain: f64,
    cur: f64,
}

impl Effect for GainFx {
    fn reset(&mut self) {
        self.cur = self.gain;
    }

    fn set_param(&mut self, name: &str, v: f64) {
        if name == "gain" {
            self.gain = db_to_gain(v);
        }
    }

    fn process(&mut self, buf: &mut [Frame], _ctx: &FxCtx) {
        for f in buf.iter_mut() {
            self.cur += (self.gain - self.cur) * 0.002;
            f[0] *= self.cur;
            f[1] *= self.cur;
        }
    }
}
