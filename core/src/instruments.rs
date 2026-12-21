//! Built-in instruments: subtractive synth, synthesized drum machine, sampler.

use crate::dsp::*;
use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

/// Decoded audio at the engine sample rate.
pub struct AudioData {
    pub frames: Vec<Frame>,
    pub sample_rate: f64,
}

/// A loaded sampler zone.
#[derive(Clone)]
pub struct SampleZone {
    pub data: Arc<AudioData>,
    pub root: f64,
    pub lo: u8,
    pub hi: u8,
    pub vel_lo: u8,
    pub vel_hi: u8,
    pub gain: f64,
    pub tune: f64,
}

pub trait Instrument: Send + Sync {
    fn set_param(&mut self, name: &str, v: f64);
    fn note_on(&mut self, pitch: u8, vel: u8);
    fn note_off(&mut self, pitch: u8);
    /// Release all held notes (envelopes run their release).
    fn all_off(&mut self);
    /// Silence immediately.
    fn reset(&mut self);
    /// Add output into `out`.
    fn process(&mut self, out: &mut [Frame]);
    fn set_sample(&mut self, _sample: Option<Arc<AudioData>>) {}
    /// Replace the sampler's key/velocity map.
    fn set_zones(&mut self, _zones: Vec<SampleZone>) {}
    /// Project tempo, for devices that sync to it.
    fn set_tempo(&mut self, _bpm: f64) {}
    /// Restore a saved plugin state (a patch). Called once, before any params are set.
    fn set_state(&mut self, _state: &[u8]) {}
    /// Output delay in samples, reported for latency compensation.
    fn latency(&self) -> usize {
        0
    }
}

pub fn create_instrument(kind: &str, sr: f64, seed: u64) -> Option<Box<dyn Instrument>> {
    create_instrument_with(kind, sr, seed, false)
}

/// As `create_instrument`; `light` trades a little top-octave aliasing for about half the CPU
/// (the synth runs at the engine rate instead of twice it), for devices that cannot keep up.
pub fn create_instrument_with(kind: &str, sr: f64, seed: u64, light: bool) -> Option<Box<dyn Instrument>> {
    match kind {
        "synth" => Some(Box::new(if light { Synth::light(sr, seed) } else { Synth::new(sr, seed) })),
        "drums" => Some(Box::new(Drums::new(sr, seed))),
        "sampler" => Some(Box::new(Sampler::new(sr))),
        _ => None,
    }
}

pub fn sinc_table() -> &'static SincTable {
    static T: OnceLock<SincTable> = OnceLock::new();
    T.get_or_init(SincTable::new)
}

// ====================================================================== synth

const MAX_UNISON: usize = 9;
const MAX_VOICES: usize = 16;
const CTRL: usize = 16;

#[derive(Clone)]
struct SynthParams {
    osc_wave: [Wave; 2],
    osc_octave: [f64; 2],
    osc_semi: [f64; 2],
    osc_fine: [f64; 2],
    osc_level: [f64; 2],
    pulse_width: f64,
    sub_level: f64,
    noise_level: f64,
    unison: usize,
    detune: f64,
    spread: f64,
    filter_type: FilterMode,
    slope24: bool,
    cutoff: f64,
    resonance: f64,
    env_amount: f64,
    key_track: f64,
    amp: AdsrParams,
    fenv: AdsrParams,
    lfo_rate: f64,
    lfo_pitch: f64,
    lfo_cutoff: f64,
    lfo_pw: f64,
    glide: f64,
    mono: bool,
    vel_sens: f64,
    /// Semitones the filter closes for the softest notes (0: velocity changes only loudness).
    vel_cutoff: f64,
    /// How much higher notes decay faster: at 1 the decay halves per octave above C4.
    key_decay: f64,
    level: f64,
}

#[derive(Clone)]
struct Voice {
    active: bool,
    pitch: u8,
    gate: bool,
    vel: f64,
    note_cur: f64,
    note_target: f64,
    amp: Adsr,
    fenv: Adsr,
    amp_prev: f64,
    oscs: [[Osc; 2]; MAX_UNISON],
    sub: Osc,
    filt: [[Svf; 2]; 2],
    age: u64,
}

pub struct Synth {
    sr: f64,
    p: SynthParams,
    voices: Vec<Voice>,
    held: Vec<(u8, u8)>,
    lfo_phase: f64,
    rng: Rng,
    age: u64,
    ctrl_left: usize,
    lfo: f64,
    // per-chunk caches
    pan_l: [f64; MAX_UNISON],
    pan_r: [f64; MAX_UNISON],
    det: [f64; MAX_UNISON],
    // The synth runs at twice the engine rate and is decimated, which pushes oscillator
    // aliasing down by about 20 dB.
    scratch: Vec<Frame>,
    dec: Halfband,
    /// oversampled frames of silence fed to `dec` since the last voice stopped
    quiet: usize,
    /// render at the engine rate, without oversampling (light mode)
    direct: bool,
}

const SYNTH_DEC_TAPS: usize = 65;

impl Synth {
    pub fn new(sr: f64, seed: u64) -> Synth {
        let p = SynthParams {
            osc_wave: [Wave::Saw, Wave::Saw],
            osc_octave: [0.0, 0.0],
            osc_semi: [0.0, 0.0],
            osc_fine: [0.0, 0.0],
            osc_level: [1.0, 0.0],
            pulse_width: 0.5,
            sub_level: 0.0,
            noise_level: 0.0,
            unison: 1,
            detune: 0.0,
            spread: 0.0,
            filter_type: FilterMode::Lp,
            slope24: false,
            cutoff: 8000.0,
            resonance: 0.0,
            env_amount: 0.0,
            key_track: 0.0,
            amp: AdsrParams { attack: 0.005, decay: 0.2, sustain: 0.8, release: 0.2 },
            fenv: AdsrParams { attack: 0.005, decay: 0.2, sustain: 0.5, release: 0.2 },
            lfo_rate: 4.0,
            lfo_pitch: 0.0,
            lfo_cutoff: 0.0,
            lfo_pw: 0.0,
            glide: 0.0,
            mono: false,
            vel_sens: 0.5,
            vel_cutoff: 0.0,
            key_decay: 0.0,
            level: 1.0,
        };
        let voice = Voice {
            active: false,
            pitch: 0,
            gate: false,
            vel: 0.0,
            note_cur: 60.0,
            note_target: 60.0,
            amp: Adsr::default(),
            fenv: Adsr::default(),
            amp_prev: 0.0,
            oscs: [[Osc::default(); 2]; MAX_UNISON],
            sub: Osc::default(),
            filt: [[Svf::default(); 2]; 2],
            age: 0,
        };
        let mut s = Synth {
            sr: sr * 2.0,
            p,
            voices: vec![voice; MAX_VOICES],
            held: vec![],
            lfo_phase: 0.0,
            rng: Rng::new(seed ^ 0x51A7),
            age: 0,
            ctrl_left: 0,
            lfo: 0.0,
            pan_l: [0.0; MAX_UNISON],
            pan_r: [0.0; MAX_UNISON],
            det: [0.0; MAX_UNISON],
            scratch: vec![],
            dec: Halfband::new(SYNTH_DEC_TAPS),
            quiet: 0,
            direct: false,
        };
        s.update_unison();
        s
    }

    /// A synth rendering at the engine rate: about half the work, a little more aliasing.
    pub fn light(sr: f64, seed: u64) -> Synth {
        let mut s = Synth::new(sr, seed);
        s.sr = sr;
        s.direct = true;
        s
    }

    fn update_unison(&mut self) {
        let u = self.p.unison.clamp(1, MAX_UNISON);
        let norm = 1.0 / (u as f64).sqrt();
        for i in 0..u {
            let x = if u == 1 { 0.0 } else { i as f64 / (u - 1) as f64 * 2.0 - 1.0 };
            self.det[i] = x * self.p.detune / 100.0;
            // alternate sides so adjacent detune steps land on opposite channels
            let side = if u == 1 { 0.0 } else if i % 2 == 0 { -1.0 } else { 1.0 };
            let pan = side * x.abs().max(0.35) * self.p.spread;
            let ang = (pan + 1.0) * PI / 4.0;
            self.pan_l[i] = ang.cos() * norm * 2f64.sqrt();
            self.pan_r[i] = ang.sin() * norm * 2f64.sqrt();
        }
    }

    #[allow(clippy::needless_range_loop)] // parallel per-channel / per-line arrays are indexed together
    fn start_voice(&mut self, idx: usize, pitch: u8, vel: u8, legato: bool) {
        let glide = self.p.glide;
        self.age += 1;
        let age = self.age;
        let u = self.p.unison.clamp(1, MAX_UNISON);
        let mut phases = [[0.0; 2]; MAX_UNISON];
        for ph in phases.iter_mut().take(u) {
            ph[0] = self.rng.unit();
            ph[1] = self.rng.unit();
        }
        let v = &mut self.voices[idx];
        v.pitch = pitch;
        v.gate = true;
        v.vel = vel as f64 / 127.0;
        v.note_target = pitch as f64;
        v.age = age;
        if legato && v.active {
            if glide <= 0.0 {
                v.note_cur = pitch as f64;
            }
            return;
        }
        let was_active = v.active;
        if !(was_active && glide > 0.0) {
            v.note_cur = pitch as f64;
        }
        if !was_active {
            for i in 0..u {
                // unison 1 starts at a fixed phase for a consistent attack; unison > 1 is free-running
                let (a, b) = if u == 1 { (0.0, 0.25) } else { (phases[i][0], phases[i][1]) };
                v.oscs[i] = [Osc::with_phase(a), Osc::with_phase(b)];
            }
            v.sub = Osc::with_phase(0.0);
            v.filt = [[Svf::default(); 2]; 2];
            v.amp = Adsr::default();
            v.fenv = Adsr::default();
            v.amp_prev = 0.0;
        }
        v.active = true;
        v.amp.gate_on();
        v.fenv.gate_on();
    }
}

impl Instrument for Synth {
    fn set_param(&mut self, name: &str, v: f64) {
        let p = &mut self.p;
        match name {
            "osc1_wave" => p.osc_wave[0] = Wave::from_index(v),
            "osc2_wave" => p.osc_wave[1] = Wave::from_index(v),
            "osc1_octave" => p.osc_octave[0] = v.round(),
            "osc2_octave" => p.osc_octave[1] = v.round(),
            "osc1_semi" => p.osc_semi[0] = v,
            "osc2_semi" => p.osc_semi[1] = v,
            "osc1_fine" => p.osc_fine[0] = v,
            "osc2_fine" => p.osc_fine[1] = v,
            "osc1_level" => p.osc_level[0] = v,
            "osc2_level" => p.osc_level[1] = v,
            "pulse_width" => p.pulse_width = v,
            "sub_level" => p.sub_level = v,
            "noise_level" => p.noise_level = v,
            "unison" => {
                p.unison = (v.round() as usize).clamp(1, MAX_UNISON);
                self.update_unison();
            }
            "detune" => {
                p.detune = v;
                self.update_unison();
            }
            "spread" => {
                p.spread = v;
                self.update_unison();
            }
            "filter_type" => p.filter_type = FilterMode::from_index(v),
            "filter_slope" => p.slope24 = v >= 0.5,
            "cutoff" => p.cutoff = v,
            "resonance" => p.resonance = v,
            "env_amount" => p.env_amount = v,
            "key_track" => p.key_track = v,
            "attack" => p.amp.attack = v,
            "decay" => p.amp.decay = v,
            "sustain" => p.amp.sustain = v,
            "release" => p.amp.release = v,
            "f_attack" => p.fenv.attack = v,
            "f_decay" => p.fenv.decay = v,
            "f_sustain" => p.fenv.sustain = v,
            "f_release" => p.fenv.release = v,
            "lfo_rate" => p.lfo_rate = v,
            "lfo_pitch" => p.lfo_pitch = v,
            "lfo_cutoff" => p.lfo_cutoff = v,
            "lfo_pw" => p.lfo_pw = v,
            "glide" => p.glide = v,
            "mono" => p.mono = v >= 0.5,
            "vel_sens" => p.vel_sens = v,
            "vel_cutoff" => p.vel_cutoff = v,
            "key_decay" => p.key_decay = v,
            "level" => p.level = db_to_gain(v),
            _ => {}
        }
    }

    fn note_on(&mut self, pitch: u8, vel: u8) {
        self.held.retain(|h| h.0 != pitch);
        self.held.push((pitch, vel));
        if self.p.mono {
            let legato = self.voices[0].active && self.voices[0].gate;
            self.start_voice(0, pitch, vel, legato);
            return;
        }
        // reuse a voice already playing this pitch, else a free one, else the oldest
        let idx = self
            .voices
            .iter()
            .position(|v| v.active && v.pitch == pitch)
            .or_else(|| self.voices.iter().position(|v| !v.active))
            .unwrap_or_else(|| {
                let mut best = 0;
                for (i, v) in self.voices.iter().enumerate() {
                    let b = &self.voices[best];
                    // prefer stealing released voices, then the oldest
                    if (!v.gate && b.gate) || (v.gate == b.gate && v.age < b.age) {
                        best = i;
                    }
                }
                best
            });
        if self.voices[idx].active && self.voices[idx].pitch != pitch {
            self.voices[idx].active = false;
        }
        self.start_voice(idx, pitch, vel, false);
    }

    fn note_off(&mut self, pitch: u8) {
        self.held.retain(|h| h.0 != pitch);
        if self.p.mono {
            if self.voices[0].pitch == pitch {
                if let Some(&(p, v)) = self.held.last() {
                    self.start_voice(0, p, v, true);
                } else {
                    let v = &mut self.voices[0];
                    v.gate = false;
                    v.amp.gate_off();
                    v.fenv.gate_off();
                }
            }
            return;
        }
        for v in self.voices.iter_mut() {
            if v.active && v.gate && v.pitch == pitch {
                v.gate = false;
                v.amp.gate_off();
                v.fenv.gate_off();
            }
        }
    }

    fn all_off(&mut self) {
        self.held.clear();
        for v in self.voices.iter_mut() {
            if v.active {
                v.gate = false;
                v.amp.gate_off();
                v.fenv.gate_off();
            }
        }
    }

    fn reset(&mut self) {
        self.held.clear();
        for v in self.voices.iter_mut() {
            v.active = false;
            v.gate = false;
            v.amp = Adsr::default();
            v.fenv = Adsr::default();
            v.amp_prev = 0.0;
            v.filt.iter_mut().flatten().for_each(|f| f.reset());
        }
        // the decimators still hold the last oversampled block: silence means silence at once
        self.dec.clear();
    }

    fn process(&mut self, out: &mut [Frame]) {
        // Silent and the decimator flushed: nothing to add. (Its history then holds only zeros,
        // so running it would add exact zeros: skipping changes nothing.)
        if self.voices.iter().any(|v| v.active) {
            self.quiet = 0;
        } else if self.quiet > SYNTH_DEC_TAPS {
            return;
        } else {
            self.quiet += out.len() * 2;
        }
        if self.direct {
            let mut start = 0;
            while start < out.len() {
                if self.ctrl_left == 0 {
                    self.ctrl_left = CTRL;
                }
                let n = self.ctrl_left.min(out.len() - start);
                self.render_chunk(&mut out[start..start + n]);
                self.ctrl_left -= n;
                start += n;
            }
            return;
        }
        let mut hi = std::mem::take(&mut self.scratch);
        hi.clear();
        hi.resize(out.len() * 2, [0.0; 2]);
        let mut start = 0;
        while start < hi.len() {
            if self.ctrl_left == 0 {
                self.ctrl_left = CTRL;
            }
            let n = self.ctrl_left.min(hi.len() - start);
            self.render_chunk(&mut hi[start..start + n]);
            self.ctrl_left -= n;
            start += n;
        }
        for (i, o) in out.iter_mut().enumerate() {
            let y = self.dec.down([hi[2 * i], hi[2 * i + 1]]);
            o[0] += y[0];
            o[1] += y[1];
        }
        self.scratch = hi;
    }

    fn latency(&self) -> usize {
        if self.direct {
            0
        } else {
            (SYNTH_DEC_TAPS - 1) / 4
        }
    }
}

impl Synth {
    fn render_chunk(&mut self, out: &mut [Frame]) {
        let n = out.len();
        let nf = n as f64;
        let sr = self.sr;
        let p = self.p.clone();
        self.lfo = sin_turns(self.lfo_phase);
        self.lfo_phase = (self.lfo_phase + p.lfo_rate * nf / sr).fract();
        let lfo = self.lfo;
        let u = p.unison.clamp(1, MAX_UNISON);
        let pw = (p.pulse_width + lfo * p.lfo_pw * 0.4).clamp(0.05, 0.95);
        let q = if p.slope24 { 0.5 + p.resonance * p.resonance * 4.5 } else { 0.5 + p.resonance * p.resonance * 14.0 };
        let glide_c = if p.glide > 0.0 { (-nf / (p.glide * 0.25 * sr)).exp() } else { 0.0 };
        let use_osc2 = p.osc_level[1] > 0.0;
        let nyq_dt = 0.45;

        for v in self.voices.iter_mut() {
            if !v.active {
                continue;
            }
            v.note_cur = v.note_target + (v.note_cur - v.note_target) * glide_c;
            let note = v.note_cur + lfo * p.lfo_pitch;
            // like a struck string: the higher the note, the sooner it dies away
            let amp_end = if p.key_decay > 0.0 {
                let mut env = p.amp;
                env.decay *= 2f64.powf(-p.key_decay * (v.note_target - 60.0) / 12.0);
                v.amp.advance(&env, sr, nf)
            } else {
                v.amp.advance(&p.amp, sr, nf)
            };
            let fenv = v.fenv.advance(&p.fenv, sr, nf);
            let vel_gain = 1.0 - p.vel_sens + p.vel_sens * v.vel;
            let a0 = v.amp_prev * vel_gain * p.level;
            let a1 = amp_end * vel_gain * p.level;
            v.amp_prev = amp_end;
            let step = (a1 - a0) / nf;

            // softer notes are darker as well as quieter (vel_cutoff semitones at the softest)
            let cut = p.cutoff * 2f64.powf((p.env_amount * fenv + lfo * p.lfo_cutoff + p.key_track * (note - 60.0) + p.vel_cutoff * (v.vel - 1.0)) / 12.0);
            if p.filter_type != FilterMode::Off {
                // one set of coefficients for every stage and channel
                let mut proto = v.filt[0][0];
                proto.set(cut.clamp(20.0, 20000.0), q, sr);
                v.filt.iter_mut().flatten().for_each(|f| f.set_like(&proto));
            }
            let mut dt1 = [0.0; MAX_UNISON];
            let mut dt2 = [0.0; MAX_UNISON];
            for i in 0..u {
                let d = self.det[i];
                dt1[i] = (midi_to_hz(note + p.osc_octave[0] * 12.0 + p.osc_semi[0] + p.osc_fine[0] / 100.0 + d) / sr).min(nyq_dt);
                dt2[i] = (midi_to_hz(note + p.osc_octave[1] * 12.0 + p.osc_semi[1] + p.osc_fine[1] / 100.0 - d) / sr).min(nyq_dt);
            }
            let dt_sub = (midi_to_hz(note + p.osc_octave[0] * 12.0 - 12.0) / sr).min(nyq_dt);

            // One oscillator at a time over the chunk, each loop with its waveform fixed, into a
            // left/right buffer. A single centred voice without noise is the same on both sides:
            // it is filtered once.
            let mono = u == 1 && p.noise_level <= 0.0;
            let mut bl = [0.0; CTRL];
            let mut br = [0.0; CTRL];
            let (bl, br) = (&mut bl[..n], &mut br[..n]);
            for i in 0..u {
                for k in 0..2 {
                    let level = p.osc_level[k];
                    if level == 0.0 || (k == 1 && !use_osc2) {
                        continue;
                    }
                    let dt = if k == 0 { dt1[i] } else { dt2[i] };
                    let (gl, gr) = (level * self.pan_l[i], level * self.pan_r[i]);
                    let osc = &mut v.oscs[i][k];
                    match p.osc_wave[k] {
                        Wave::Saw => add_osc(osc, Wave::Saw, dt, pw, gl, gr, bl, br),
                        Wave::Square => add_osc(osc, Wave::Square, dt, pw, gl, gr, bl, br),
                        Wave::Triangle => add_osc(osc, Wave::Triangle, dt, pw, gl, gr, bl, br),
                        Wave::Sine => add_osc(osc, Wave::Sine, dt, pw, gl, gr, bl, br),
                    }
                }
            }
            if p.sub_level > 0.0 {
                add_osc(&mut v.sub, Wave::Sine, dt_sub, 0.5, p.sub_level, p.sub_level, bl, br);
            }
            if p.noise_level > 0.0 {
                for j in 0..n {
                    bl[j] += self.rng.bipolar() * p.noise_level;
                    br[j] += self.rng.bipolar() * p.noise_level;
                }
            }
            if p.filter_type != FilterMode::Off {
                let mode = p.filter_type;
                let [s1, s2] = &mut v.filt;
                filter_run(&mut s1[0], mode, bl);
                if p.slope24 {
                    filter_run(&mut s2[0], mode, bl);
                }
                if !mono {
                    filter_run(&mut s1[1], mode, br);
                    if p.slope24 {
                        filter_run(&mut s2[1], mode, br);
                    }
                }
            }
            let mut a = a0;
            if mono {
                for (o, l) in out.iter_mut().zip(bl.iter()) {
                    a += step;
                    let y = l * a * 0.35;
                    o[0] += y;
                    o[1] += y;
                }
            } else {
                for ((o, l), r) in out.iter_mut().zip(bl.iter()).zip(br.iter()) {
                    a += step;
                    o[0] += l * a * 0.35;
                    o[1] += r * a * 0.35;
                }
            }
            if v.amp.is_idle() {
                v.active = false;
            }
        }
    }
}

/// Add one oscillator's next `bl.len()` samples into a stereo buffer at gains `gl`/`gr`.
/// `wave` is a constant at each call site, so each gets its own loop with no waveform test.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn add_osc(osc: &mut Osc, wave: Wave, dt: f64, pw: f64, gl: f64, gr: f64, bl: &mut [f64], br: &mut [f64]) {
    for (l, r) in bl.iter_mut().zip(br.iter_mut()) {
        let s = osc.next(wave, dt, pw);
        *l += s * gl;
        *r += s * gr;
    }
}

#[inline(always)]
fn filter_run(f: &mut Svf, mode: FilterMode, buf: &mut [f64]) {
    match mode {
        FilterMode::Lp => buf.iter_mut().for_each(|x| *x = f.tick(*x).0),
        FilterMode::Bp => buf.iter_mut().for_each(|x| *x = f.tick(*x).1),
        FilterMode::Hp => buf.iter_mut().for_each(|x| *x = f.tick(*x).2),
        FilterMode::Off => {}
    }
}

// ====================================================================== drums

#[derive(Clone, Copy, PartialEq, Debug)]
enum DrumKind {
    Kick,
    Rim,
    Snare,
    Clap,
    Tom(u8),
    Hat,
    OpenHat,
    Crash,
    Ride,
    Cowbell,
}

const METAL: [f64; 6] = [205.3, 304.4, 369.6, 522.7, 540.0, 800.0];

struct DrumVoice {
    kind: DrumKind,
    t: f64,
    vel: f64,
    phase: f64,
    phase2: f64,
    metal: [Osc; 6],
    f1: Svf,
    f2: Svf,
    dur: f64,
    choke: f64,
}

pub struct Drums {
    sr: f64,
    voices: Vec<DrumVoice>,
    rng: Rng,
    level: f64,
    kick_tune: f64,
    kick_decay: f64,
    kick_punch: f64,
    kick_level: f64,
    snare_tune: f64,
    snare_decay: f64,
    snare_noise: f64,
    snare_level: f64,
    clap_decay: f64,
    clap_level: f64,
    hat_decay: f64,
    hat_level: f64,
    ohat_decay: f64,
    tom_tune: f64,
    tom_decay: f64,
    tom_level: f64,
    cymbal_level: f64,
    perc_level: f64,
}

impl Drums {
    pub fn new(sr: f64, seed: u64) -> Drums {
        Drums {
            sr,
            voices: Vec::with_capacity(32),
            rng: Rng::new(seed ^ 0xD4A5),
            level: 1.0,
            kick_tune: 50.0,
            kick_decay: 0.35,
            kick_punch: 0.6,
            kick_level: 1.0,
            snare_tune: 1.0,
            snare_decay: 0.22,
            snare_noise: 0.6,
            snare_level: 0.8,
            clap_decay: 0.25,
            clap_level: 0.7,
            hat_decay: 0.05,
            hat_level: 0.5,
            ohat_decay: 0.3,
            tom_tune: 1.0,
            tom_decay: 0.3,
            tom_level: 0.8,
            cymbal_level: 0.5,
            perc_level: 0.6,
        }
    }

    fn kind_for(pitch: u8) -> Option<DrumKind> {
        Some(match pitch {
            35 | 36 => DrumKind::Kick,
            37 => DrumKind::Rim,
            38 | 40 => DrumKind::Snare,
            39 => DrumKind::Clap,
            41 | 43 => DrumKind::Tom(0),
            45 | 47 => DrumKind::Tom(1),
            48 | 50 => DrumKind::Tom(2),
            42 | 44 => DrumKind::Hat,
            46 => DrumKind::OpenHat,
            49 | 57 => DrumKind::Crash,
            51 | 59 => DrumKind::Ride,
            56 => DrumKind::Cowbell,
            _ => return None,
        })
    }
}

impl Instrument for Drums {
    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "level" => self.level = db_to_gain(v),
            "kick_tune" => self.kick_tune = v,
            "kick_decay" => self.kick_decay = v,
            "kick_punch" => self.kick_punch = v,
            "kick_level" => self.kick_level = v,
            "snare_tune" => self.snare_tune = v,
            "snare_decay" => self.snare_decay = v,
            "snare_noise" => self.snare_noise = v,
            "snare_level" => self.snare_level = v,
            "clap_decay" => self.clap_decay = v,
            "clap_level" => self.clap_level = v,
            "hat_decay" => self.hat_decay = v,
            "hat_level" => self.hat_level = v,
            "ohat_decay" => self.ohat_decay = v,
            "tom_tune" => self.tom_tune = v,
            "tom_decay" => self.tom_decay = v,
            "tom_level" => self.tom_level = v,
            "cymbal_level" => self.cymbal_level = v,
            "perc_level" => self.perc_level = v,
            _ => {}
        }
    }

    fn note_on(&mut self, pitch: u8, vel: u8) {
        let Some(kind) = Drums::kind_for(pitch) else { return };
        let sr = self.sr;
        // closed and open hats choke each other; retriggering a drum fades the old hit quickly
        for v in self.voices.iter_mut() {
            let same = v.kind == kind;
            let hats = matches!(kind, DrumKind::Hat | DrumKind::OpenHat) && matches!(v.kind, DrumKind::Hat | DrumKind::OpenHat);
            if (same || hats) && v.choke == 0.0 {
                v.choke = 1.0;
            }
        }
        if self.voices.len() >= 32 {
            self.voices.remove(0);
        }
        let mut f1 = Svf::default();
        let mut f2 = Svf::default();
        let dur = match kind {
            DrumKind::Kick => {
                self.kick_decay * 2.0 + 0.1
            }
            DrumKind::Rim => {
                f1.set(1200.0, 1.5, sr);
                0.08
            }
            DrumKind::Snare => {
                f1.set(900.0, 0.7, sr);
                f2.set(4500.0, 0.6, sr);
                self.snare_decay * 2.5 + 0.1
            }
            DrumKind::Clap => {
                f1.set(1150.0, 1.6, sr);
                f2.set(600.0, 0.7, sr);
                self.clap_decay * 2.5 + 0.1
            }
            DrumKind::Tom(_) => self.tom_decay * 2.5 + 0.1,
            DrumKind::Hat => {
                f1.set(9000.0, 1.2, sr);
                f2.set(7000.0, 0.7, sr);
                self.hat_decay * 6.0 + 0.05
            }
            DrumKind::OpenHat => {
                f1.set(9000.0, 1.2, sr);
                f2.set(7000.0, 0.7, sr);
                self.ohat_decay * 4.0 + 0.1
            }
            DrumKind::Crash => {
                f1.set(7000.0, 0.6, sr);
                f2.set(4000.0, 0.7, sr);
                5.0
            }
            DrumKind::Ride => {
                f1.set(8000.0, 1.5, sr);
                f2.set(5000.0, 0.7, sr);
                3.0
            }
            DrumKind::Cowbell => {
                f1.set(2640.0, 2.5, sr);
                0.6
            }
        };
        let mut metal = [Osc::default(); 6];
        for (i, m) in metal.iter_mut().enumerate() {
            *m = Osc::with_phase((i as f64 * 0.173).fract());
        }
        self.voices.push(DrumVoice { kind, t: 0.0, vel: (vel as f64 / 127.0).powf(1.4), phase: 0.0, phase2: 0.0, metal, f1, f2, dur, choke: 0.0 });
    }

    fn note_off(&mut self, _pitch: u8) {}

    fn all_off(&mut self) {}

    fn reset(&mut self) {
        self.voices.clear();
    }

    fn process(&mut self, out: &mut [Frame]) {
        let sr = self.sr;
        let dts = 1.0 / sr;
        let choke_c = exp(-1.0 / (0.004 * sr));
        let Drums {
            voices, rng, level, kick_tune, kick_decay, kick_punch, kick_level, snare_tune, snare_decay, snare_noise, snare_level, clap_decay,
            clap_level, hat_decay, hat_level, ohat_decay, tom_tune, tom_decay, tom_level, cymbal_level, perc_level, ..
        } = self;
        for v in voices.iter_mut() {
            let mut choke_gain = if v.choke > 0.0 { v.choke } else { 1.0 };
            for o in out.iter_mut() {
                let t = v.t;
                if t > v.dur {
                    break;
                }
                let (s, pan): (f64, f64) = match v.kind {
                    DrumKind::Kick => {
                        let f = *kick_tune * (1.0 + *kick_punch * 5.0 * exp(-t / 0.011) + 1.1 * exp(-t / 0.055));
                        v.phase += f * dts;
                        let amp = exp(-t * 4.6 / *kick_decay);
                        let click = if t < 0.002 { rng.bipolar() * 0.25 * (1.0 - t / 0.002) } else { 0.0 };
                        let body = sin_turns(v.phase) * amp;
                        ((tanh(body * 1.6) / 0.92 + click) * *kick_level * 0.9, 0.0)
                    }
                    DrumKind::Rim => {
                        v.phase += 1720.0 * dts;
                        v.phase2 += 487.0 * dts;
                        let amp = exp(-t / 0.007);
                        let tone = sin_turns(v.phase) * 0.6 + sin_turns(v.phase2) * 0.4;
                        let n = v.f1.process(rng.bipolar(), FilterMode::Bp) * exp(-t / 0.004);
                        ((tone * amp + n) * *perc_level * 0.8, 0.1)
                    }
                    DrumKind::Snare => {
                        let drop = 1.0 + 0.5 * exp(-t / 0.012);
                        v.phase += 185.0 * *snare_tune * drop * dts;
                        v.phase2 += 331.0 * *snare_tune * drop * dts;
                        let tone = sin_turns(v.phase) * exp(-t / 0.07) * 0.7 + sin_turns(v.phase2) * exp(-t / 0.04) * 0.4;
                        let white = rng.bipolar();
                        let hp = v.f1.process(white, FilterMode::Hp);
                        let bp = v.f2.process(white, FilterMode::Bp);
                        let nenv = exp(-t * 4.6 / *snare_decay);
                        let noise = (hp * 0.6 + bp * 0.8) * nenv;
                        ((tone * (1.0 - *snare_noise * 0.5) + noise * *snare_noise * 1.3) * *snare_level, 0.0)
                    }
                    DrumKind::Clap => {
                        let white = rng.bipolar();
                        let bp = v.f1.process(white, FilterMode::Bp);
                        let n = v.f2.process(bp, FilterMode::Hp);
                        let env = if t < 0.03 {
                            let ph = (t / 0.01).fract();
                            exp(-ph * 0.01 / 0.0035)
                        } else {
                            exp(-(t - 0.03) * 4.6 / *clap_decay)
                        };
                        (n * env * *clap_level * 2.4, 0.0)
                    }
                    DrumKind::Tom(i) => {
                        let (base, pan) = match i {
                            0 => (82.0, -0.35),
                            1 => (118.0, 0.0),
                            _ => (165.0, 0.35),
                        };
                        let f = base * *tom_tune * (1.0 + 0.9 * exp(-t / 0.035));
                        v.phase += f * dts;
                        let amp = exp(-t * 4.6 / *tom_decay);
                        (tanh(sin_turns(v.phase) * amp * 1.3) * *tom_level, pan)
                    }
                    DrumKind::Hat | DrumKind::OpenHat => {
                        let mut m = 0.0;
                        for (i, osc) in v.metal.iter_mut().enumerate() {
                            m += osc.next(Wave::Square, METAL[i] * 1.6 / sr, 0.5);
                        }
                        let x = m / 6.0 + rng.bipolar() * 0.35;
                        let bp = v.f1.process(x, FilterMode::Bp);
                        let hp = v.f2.process(bp + x * 0.3, FilterMode::Hp);
                        let d = if v.kind == DrumKind::Hat { *hat_decay } else { *ohat_decay };
                        let amp = exp(-t * 4.6 / d);
                        (hp * amp * *hat_level * 1.4, 0.15)
                    }
                    DrumKind::Crash => {
                        let mut m = 0.0;
                        for (i, osc) in v.metal.iter_mut().enumerate() {
                            m += osc.next(Wave::Square, METAL[i] * 2.1 / sr, 0.5);
                        }
                        let x = m / 6.0 * 0.6 + rng.bipolar() * 0.7;
                        let bp = v.f1.process(x, FilterMode::Bp);
                        let hp = v.f2.process(bp * 0.7 + x * 0.5, FilterMode::Hp);
                        let amp = exp(-t / 0.9) * 0.8 + exp(-t / 0.08) * 0.4;
                        (hp * amp * *cymbal_level, -0.2)
                    }
                    DrumKind::Ride => {
                        let mut m = 0.0;
                        for (i, osc) in v.metal.iter_mut().enumerate() {
                            m += osc.next(Wave::Square, METAL[i] * 2.6 / sr, 0.5);
                        }
                        let x = m / 6.0;
                        let bp = v.f1.process(x, FilterMode::Bp);
                        let hp = v.f2.process(bp + x * 0.2, FilterMode::Hp);
                        let amp = exp(-t / 0.55) * 0.6 + exp(-t / 0.03) * 0.6;
                        (hp * amp * *cymbal_level * 1.2, 0.25)
                    }
                    DrumKind::Cowbell => {
                        let x = v.metal[4].next(Wave::Square, 540.0 / sr, 0.5) + v.metal[5].next(Wave::Square, 800.0 / sr, 0.5);
                        let bp = v.f1.process(x * 0.5, FilterMode::Bp);
                        let amp = exp(-t / 0.015) * 0.5 + exp(-t / 0.12) * 0.5;
                        (bp * amp * *perc_level, 0.2)
                    }
                };
                let g = s * v.vel * *level * choke_gain;
                let ang = (pan + 1.0) * PI / 4.0;
                o[0] += g * ang.cos() * 2f64.sqrt();
                o[1] += g * ang.sin() * 2f64.sqrt();
                v.t += dts;
                if v.choke > 0.0 {
                    v.choke *= choke_c;
                    choke_gain = v.choke;
                    if v.choke < 1e-4 {
                        v.t = v.dur + 1.0;
                    }
                }
            }
        }
        voices.retain(|v| v.t <= v.dur);
    }
}

// ==================================================================== sampler

struct SampleVoice {
    pitch: u8,
    pos: f64,
    rate: f64,
    env: Adsr,
    vel: f64,
    prev: f64,
    data: Arc<AudioData>,
}

pub struct Sampler {
    sr: f64,
    /// Single-sample mode: one file across the keyboard, pitched from the `root` param.
    sample: Option<Arc<AudioData>>,
    /// Multi-sample mode: used instead of `sample` when non-empty.
    zones: Vec<SampleZone>,
    /// Round-robin counter per key.
    rr: [u8; 128],
    voices: Vec<SampleVoice>,
    root: f64,
    tune: f64,
    one_shot: bool,
    env: AdsrParams,
    level: f64,
}

impl Sampler {
    pub fn new(sr: f64) -> Sampler {
        Sampler {
            sr,
            sample: None,
            zones: vec![],
            rr: [0; 128],
            voices: vec![],
            root: 60.0,
            tune: 0.0,
            one_shot: false,
            env: AdsrParams { attack: 0.001, decay: 0.1, sustain: 1.0, release: 0.1 },
            level: 1.0,
        }
    }

    /// The zone to play for a note: among zones covering the key and velocity, rotate; if the
    /// key is outside every zone, use the one with the nearest root so no note is ever silent.
    fn pick_zone(&mut self, pitch: u8, vel: u8) -> Option<usize> {
        let p = pitch.min(127);
        let hits: Vec<usize> = (0..self.zones.len()).filter(|&i| { let z = &self.zones[i]; z.lo <= p && p <= z.hi && z.vel_lo <= vel && vel <= z.vel_hi }).collect();
        if !hits.is_empty() {
            let k = self.rr[p as usize] as usize;
            self.rr[p as usize] = self.rr[p as usize].wrapping_add(1);
            return Some(hits[k % hits.len()]);
        }
        let in_vel = |z: &SampleZone| z.vel_lo <= vel && vel <= z.vel_hi;
        let any_vel = self.zones.iter().any(in_vel);
        (0..self.zones.len()).filter(|&i| !any_vel || in_vel(&self.zones[i])).min_by(|&a, &b| {
            let d = |i: usize| (self.zones[i].root - p as f64).abs();
            d(a).partial_cmp(&d(b)).unwrap_or(std::cmp::Ordering::Equal)
        })
    }
}

impl Instrument for Sampler {
    fn set_param(&mut self, name: &str, v: f64) {
        match name {
            "root" => self.root = v,
            "tune" => self.tune = v,
            "one_shot" => self.one_shot = v >= 0.5,
            "attack" => self.env.attack = v,
            "decay" => self.env.decay = v,
            "sustain" => self.env.sustain = v,
            "release" => self.env.release = v,
            "level" => self.level = db_to_gain(v),
            _ => {}
        }
    }

    fn note_on(&mut self, pitch: u8, vel: u8) {
        let (data, root, tune, gain) = if self.zones.is_empty() {
            let Some(s) = self.sample.clone() else { return };
            (s, self.root, 0.0, 1.0)
        } else {
            let Some(i) = self.pick_zone(pitch, vel) else { return };
            let z = &self.zones[i];
            (z.data.clone(), z.root, z.tune, z.gain)
        };
        if self.voices.len() >= 32 {
            self.voices.remove(0);
        }
        let rate = 2f64.powf((pitch as f64 - root + (self.tune + tune) / 100.0) / 12.0);
        let mut env = Adsr::default();
        env.gate_on();
        self.voices.push(SampleVoice { pitch, pos: 0.0, rate, env, vel: vel as f64 / 127.0 * gain, prev: 0.0, data });
    }

    fn note_off(&mut self, pitch: u8) {
        if self.one_shot {
            return;
        }
        for v in self.voices.iter_mut() {
            if v.pitch == pitch {
                v.env.gate_off();
            }
        }
    }

    fn all_off(&mut self) {
        for v in self.voices.iter_mut() {
            v.env.gate_off();
        }
    }

    fn reset(&mut self) {
        self.voices.clear();
        self.rr = [0; 128];
    }

    fn set_sample(&mut self, sample: Option<Arc<AudioData>>) {
        self.voices.clear();
        self.sample = sample;
    }

    fn set_zones(&mut self, zones: Vec<SampleZone>) {
        self.voices.clear();
        self.rr = [0; 128];
        self.zones = zones;
    }

    fn process(&mut self, out: &mut [Frame]) {
        let table = sinc_table();
        let n = out.len() as f64;
        for v in self.voices.iter_mut() {
            let data = &v.data.frames;
            let end = data.len() as f64;
            let target = v.env.advance(&self.env, self.sr, n);
            let step = (target - v.prev) / n;
            let mut a = v.prev;
            for o in out.iter_mut() {
                if v.pos >= end {
                    v.env = Adsr::default();
                    break;
                }
                let f = table.read(data, v.pos);
                a += step;
                let g = a * v.vel * self.level;
                o[0] += f[0] * g;
                o[1] += f[1] * g;
                v.pos += v.rate;
            }
            v.prev = target;
        }
        self.voices.retain(|v| !v.env.is_idle());
    }
}
