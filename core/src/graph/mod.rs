//! Native polyphonic and stereo signal graphs. Compile once per code edit;
//! each named signal runs once per voice per sample, regardless of fan-out.
mod compile;

use crate::dsp::{db_to_gain, midi_to_hz, Frame, Rng, Svf, Wave};
use crate::effects::{Effect, FxCtx};
use crate::engine::BLOCK;
use crate::instruments::{pick_zone, sinc_table, AudioData, Instrument, SampleZone};
use crate::model::Device;
use compile::{compile, Node, Op::*};
use std::f64::consts::TAU;
use std::sync::Arc;

pub const MACROS: [&str; 4] = ["m1", "m2", "m3", "m4"];
const SYNTH: &str =
    "seed = osc(hz)\nbody = tanh(seed * (1 + 3*m1))\nring = sin(tau * hz * 2*t + seed * m2) * exp(-4*t)\nout = .26*body + .12*ring";
const FX: &str = "warm = tanh(input * (1 + 3*m1))\nair = hp(input, 3400, .7)\nout = mix(input, .65*warm + .3*air, m2)";
pub const HELP: &str = r#"Use code on add_track, add_device or set_device. One name = expression per line; # comments.
Wires can refer forward, must form a DAG, and feed out. Unconnected wires are pruned.
Operators: + - * / ( ), pi tau, t (seconds), sr, bpm and automatable m1..m4 (0..1).
graph: per-note hz, note, vel (0..1), gate. Velocity, attack, release and level applied after out.
Graph instruments can play mapped WAVs with take(speed). Set zones as on the sampler, or sample
for one file rooted at MIDI 60. Mono, one-shot, speed 1 = key-tracked, 0 = hold. Missing = 0.
graph_fx: per-channel input, key (sidechain, missing = 0), ch (-1 or +1). Level after out.
Math: sin cos exp abs tanh sqrt pow(x,y) min(x,y) max(x,y) mix(a,b,fraction).
State: osc(hz) sine, square(hz), saw(hz), tri(hz), phase(hz) in cycles, noise(), prev(x),
lp(x,Hz,Q) hp(x,Hz,Q) bp(x,Hz,Q). 32 signals, 96 ops/line, 384 total. No host code or I/O.
Example: {"cmd":"add_track","name":"Harp","instrument":"graph","code":"reed = osc(hz)\nout = .3*tanh(2*reed)*exp(-t*m1*4)"}"#;

pub fn default_code(kind: &str) -> Option<&'static str> {
    match kind {
        "graph" => Some(SYNTH),
        "graph_fx" => Some(FX),
        _ => None,
    }
}
pub fn validate(kind: &str, code: &str) -> Result<(), String> {
    default_code(kind).ok_or("code requires graph or graph_fx")?;
    compile(code, kind == "graph_fx").map(|_| ())
}

// State belongs to a call site, never to the shared bytecode.
#[derive(Clone, Default)]
struct Cell {
    osc: crate::dsp::Osc,
    filter: Svf,
    prev: f64,
    rng: u64,
}
// Capture the zone on note-on. All take() sites on this voice share the same source,
// but their positions are independent. Changing a map only affects new notes.
struct VoiceTake {
    data: Arc<AudioData>,
    rate: f64,
    gain: f64,
}
struct Voice {
    take: Option<VoiceTake>,
    pitch: u8,
    hz: f64,
    velocity: f64,
    samples: u64,
    gain: f64,
    held: bool,
    seed: u64,
    cells: Vec<Vec<Cell>>,
}
impl Voice {
    fn new(nodes: &[Node]) -> Self {
        Self {
            take: None,
            pitch: 0,
            hz: 0.,
            velocity: 0.,
            samples: 0,
            gain: 0.,
            held: false,
            seed: 1,
            cells: nodes.iter().map(|n| vec![Cell::default(); n.ops.iter().filter(|o| o.stateful()).count()]).collect(),
        }
    }
    fn start(&mut self, pitch: u8, vel: u8, seed: u64) {
        self.pitch = pitch;
        self.hz = midi_to_hz(pitch as f64);
        self.velocity = vel as f64 / 127.;
        self.samples = 0;
        self.held = true;
        self.gain = 0.;
        self.seed = seed;
        for cells in &mut self.cells {
            cells.fill(Cell::default());
        }
    }
}
struct Controls {
    sr: f64,
    bpm: f64,
    knobs: [f64; 4],
    level: f64,
    attack: f64,
    release: f64,
}

pub struct Graph {
    code: String,
    effect: bool,
    ctl: Controls,
    nodes: Vec<Node>,
    voices: Vec<Voice>,
    blocks: Vec<[f64; BLOCK]>,
    scratch: Vec<[f64; BLOCK]>,
    serial: u64,
    zones: Vec<SampleZone>,
    sample: Option<Arc<AudioData>>,
    rr: [u8; 128],
}

impl Graph {
    pub(crate) fn new(sr: f64, effect: bool) -> Self {
        let mut g = Self {
            code: String::new(),
            effect,
            ctl: Controls { sr, bpm: 120., knobs: [0.5; 4], level: 1., attack: 0.012, release: 0.38 },
            nodes: vec![],
            voices: vec![],
            blocks: vec![],
            scratch: vec![[0.; BLOCK]; compile::MAX_OPS],
            serial: 0,
            zones: vec![],
            sample: None,
            rr: [0; 128],
        };
        g.install(if effect { FX } else { SYNTH });
        g
    }
    pub(crate) fn update(&mut self, device: &Device) {
        let code = device.code.as_deref().unwrap_or(if self.effect { FX } else { SYNTH });
        if self.code != code {
            self.install(code);
        }
    }
    fn install(&mut self, code: &str) {
        let Ok(nodes) = compile(code, self.effect) else { return };
        let mut voices = Vec::new();
        let mut previous = std::mem::take(&mut self.voices).into_iter();
        for i in 0..if self.effect { 2 } else { 24 } {
            let mut voice = Voice::new(&nodes);
            // Preserve held notes, oscillator phases and unchanged filter memories
            // even if an edit changes the topological order of the graph.
            if let Some(mut old) = previous.next() {
                for (j, n) in nodes.iter().enumerate() {
                    if let Some(k) = self
                        .nodes
                        .iter()
                        .position(|o| o.name == n.name && o.ops.iter().filter(|x| x.stateful()).eq(n.ops.iter().filter(|x| x.stateful())))
                    {
                        voice.cells[j] = std::mem::take(&mut old.cells[k]);
                    }
                }
                old.cells = voice.cells;
                voice = old;
            } else if self.effect {
                voice.start(0, 127, i as u64 + 1);
            }
            voices.push(voice);
        }
        self.voices = voices;
        self.blocks = vec![[0.; BLOCK]; nodes.len()];
        self.nodes = nodes;
        self.code = code.to_owned();
    }
    fn param(&mut self, name: &str, v: f64) {
        if let Some(i) = MACROS.iter().position(|&s| s == name) {
            self.ctl.knobs[i] = v;
        }
        match name {
            "attack" => self.ctl.attack = v,
            "release" => self.ctl.release = v,
            "level" => self.ctl.level = db_to_gain(v),
            _ => (),
        }
    }
}

struct Inputs<'a> {
    audio: &'a [Frame],
    key: Option<&'a [Frame]>,
    ch: usize,
}

#[inline]
fn finite(x: f64) -> f64 {
    if x.is_finite() {
        x.clamp(-1e9, 1e9)
    } else {
        0.
    }
}

// Interpret postfix operations in blocks: a single dispatch for all samples of
// an op. Scratch / voice state is preallocated; no project lookups here.
// A column may access several rows of the register stack at once. Keep the
// sample index explicit rather than repeatedly splitting row borrows.
#[expect(clippy::needless_range_loop, clippy::too_many_arguments)]
fn evaluate(
    node: &Node,
    parents: &[[f64; BLOCK]],
    dst: &mut [f64],
    state: &mut [Cell],
    ctl: &Controls,
    v: &VoiceInfo<'_>,
    input: &Inputs,
    stack: &mut [[f64; BLOCK]],
) {
    let mut top = 0usize;
    let mut cell = 0;
    let n = dst.len();
    for &op in &node.ops {
        let k = match op {
            Add | Sub | Mul | Div | Pow | Min | Max => 2,
            Mix | Lp | Hp | Bp => 3,
            Neg | Sin | Cos | Tanh | Exp | Sqrt | Abs | Saw | Osc | Tri | Square | Phase | Prev | Take => 1,
            _ => 0,
        };
        top -= k;
        let row = top;
        top += 1;
        let ch = input.ch;
        match op {
            Wire(j) => stack[row][..n].copy_from_slice(&parents[j][..n]),
            Time => {
                for (i, x) in stack[row][..n].iter_mut().enumerate() {
                    *x = (v.samples + i as u64) as f64 / ctl.sr
                }
            }
            Input | Key => {
                let a = if op == Input { input.audio } else { input.key.unwrap_or(&[]) };
                for (i, x) in stack[row][..n].iter_mut().enumerate() {
                    *x = a.get(i).map_or(0., |f| f[ch]);
                }
            }
            Add | Sub | Mul | Div | Pow | Min | Max | Mix => {
                for i in 0..n {
                    let a = stack[row][i];
                    let b = stack[row + 1][i];
                    stack[row][i] = match op {
                        Add => a + b,
                        Sub => a - b,
                        Mul => a * b,
                        Div => {
                            if b.abs() < 1e-14 {
                                0.
                            } else {
                                a / b
                            }
                        }
                        Min => a.min(b),
                        Max => a.max(b),
                        Mix => a + (b - a) * stack[row + 2][i],
                        _ => finite(a.powf(b)),
                    };
                }
            }
            Neg | Sin | Cos | Tanh | Exp | Sqrt | Abs => {
                for x in &mut stack[row][..n] {
                    *x = match op {
                        Neg => -*x,
                        Sin => x.sin(),
                        Cos => x.cos(),
                        Tanh => x.tanh(),
                        Exp => x.clamp(-90., 20.).exp(),
                        Sqrt => x.max(0.).sqrt(),
                        _ => x.abs(),
                    };
                }
            }
            Take => {
                let pos = &mut state[cell].prev;
                cell += 1;
                let Some(take) = v.take else {
                    stack[row][..n].fill(0.);
                    continue;
                };
                let table = sinc_table();
                let data = &take.data.frames;
                for x in &mut stack[row][..n] {
                    if *pos >= data.len() as f64 {
                        *x = 0.;
                    } else {
                        let [l, r] = table.read(data, *pos);
                        *pos += finite(*x).clamp(0., 64.) * take.rate;
                        *x = (l + r) * (0.5 * take.gain);
                    }
                }
            }
            Osc | Saw | Square | Tri | Phase | Lp | Hp | Bp | Noise | Prev => {
                let c = &mut state[cell];
                cell += 1;
                if op == Noise && c.rng == 0 {
                    c.rng = Rng::new((v.seed ^ node.noise_seed).wrapping_add(cell as u64)).0;
                }
                for i in 0..n {
                    let x = finite(stack[row][i]);
                    stack[row][i] = match op {
                        Lp | Hp | Bp => {
                            c.filter.set(finite(stack[row + 1][i]), finite(stack[row + 2][i]).clamp(0.1, 30.), ctl.sr);
                            let (l, b, h) = c.filter.tick(x);
                            match op {
                                Lp => l,
                                Hp => h,
                                _ => b,
                            }
                        }
                        Noise => {
                            let mut rng = Rng(c.rng);
                            let y = rng.bipolar();
                            c.rng = rng.0;
                            y
                        }
                        Prev => std::mem::replace(&mut c.prev, x),
                        _ => {
                            let dt = (x / ctl.sr).clamp(0., 0.49);
                            match op {
                                Saw => c.osc.next(Wave::Saw, dt, 0.5),
                                Square => c.osc.next(Wave::Square, dt, 0.5),
                                Tri => c.osc.next(Wave::Triangle, dt, 0.5),
                                _ => {
                                    let p = c.osc.phase;
                                    c.osc.phase += dt;
                                    if c.osc.phase >= 1. {
                                        c.osc.phase -= 1.;
                                    }
                                    if op == Phase {
                                        p
                                    } else {
                                        (p * TAU).sin()
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => stack[row][..n].fill(match op {
                Number(x) => x,
                Macro(j) => ctl.knobs[j],
                Rate => ctl.sr,
                Bpm => ctl.bpm,
                Vel => v.vel,
                Note => v.pitch as f64,
                Hz => v.hz,
                Gate => v.held as u8 as f64,
                Channel => {
                    if ch == 0 {
                        -1.
                    } else {
                        1.
                    }
                }
                _ => unreachable!(),
            }),
        }
    }
    for (x, y) in dst.iter_mut().zip(stack[0]) {
        *x = finite(y);
    }
}

struct VoiceInfo<'a> {
    take: Option<&'a VoiceTake>,
    samples: u64,
    pitch: u8,
    hz: f64,
    vel: f64,
    held: bool,
    seed: u64,
}
impl Graph {
    fn tick(&mut self, slot: usize, n: usize, input: Inputs) {
        let voice = &mut self.voices[slot];
        let info = VoiceInfo {
            take: voice.take.as_ref(),
            samples: voice.samples,
            pitch: voice.pitch,
            hz: voice.hz,
            vel: voice.velocity,
            held: voice.held,
            seed: voice.seed,
        };
        for (i, node) in self.nodes.iter().enumerate() {
            let (parents, rest) = self.blocks.split_at_mut(i);
            let dst = &mut rest[0][..n];
            evaluate(node, parents, dst, &mut voice.cells[i], &self.ctl, &info, &input, &mut self.scratch);
        }
        voice.samples += n as u64;
    }
}

impl Instrument for Graph {
    fn graph_mut(&mut self) -> Option<&mut Graph> {
        Some(self)
    }
    fn set_param(&mut self, n: &str, v: f64) {
        self.param(n, v)
    }
    fn set_tempo(&mut self, bpm: f64) {
        self.ctl.bpm = bpm;
    }
    fn set_zones(&mut self, zones: Vec<SampleZone>) {
        self.zones = zones;
        self.rr.fill(0);
    }
    fn set_sample(&mut self, sample: Option<Arc<AudioData>>) {
        self.sample = sample;
    }
    fn note_on(&mut self, pitch: u8, vel: u8) {
        self.serial = self.serial.wrapping_add(1);
        let slot = self
            .voices
            .iter()
            .position(|v| !v.held && v.gain == 0.)
            .unwrap_or_else(|| self.voices.iter().enumerate().min_by_key(|(_, v)| (v.held, std::cmp::Reverse(v.samples))).unwrap().0);
        let v = &mut self.voices[slot];
        v.start(pitch, vel, self.serial.wrapping_mul(65537) + pitch as u64);
        v.take = if self.zones.is_empty() {
            self.sample.as_ref().map(|data| VoiceTake { data: data.clone(), rate: 2f64.powf((pitch as f64 - 60.) / 12.), gain: 1. })
        } else {
            pick_zone(&self.zones, &mut self.rr, pitch, vel).map(|z| VoiceTake {
                data: z.data.clone(),
                rate: 2f64.powf((pitch as f64 - z.root + z.tune / 100.) / 12.),
                gain: z.gain,
            })
        };
    }
    fn note_off(&mut self, pitch: u8) {
        for v in &mut self.voices {
            if v.pitch == pitch {
                v.held = false;
            }
        }
    }
    fn all_off(&mut self) {
        for v in &mut self.voices {
            v.held = false;
        }
    }
    fn reset(&mut self) {
        for v in &mut self.voices {
            v.held = false;
            v.gain = 0.;
            v.take = None;
        }
        self.rr.fill(0);
        self.serial = 0;
    }
    fn process(&mut self, out: &mut [Frame]) {
        let up = 1. / (self.ctl.sr * self.ctl.attack).max(1.);
        let down = (-6.91 / (self.ctl.sr * self.ctl.release).max(1.)).exp();
        for chunk in out.chunks_mut(BLOCK) {
            for i in 0..self.voices.len() {
                if !self.voices[i].held && self.voices[i].gain == 0. {
                    continue;
                }
                self.tick(i, chunk.len(), Inputs { audio: &[], key: None, ch: 0 });
                let v = &mut self.voices[i];
                for (f, &x) in chunk.iter_mut().zip(self.blocks.last().unwrap()) {
                    v.gain = if v.held { (v.gain + up).min(1.) } else { v.gain * down };
                    let y = x.clamp(-8., 8.) * v.gain * v.velocity * self.ctl.level;
                    f[0] += y;
                    f[1] += y;
                }
                if !v.held && v.gain < 0.0001 {
                    v.gain = 0.;
                }
            }
        }
    }
}
impl Effect for Graph {
    fn graph_mut(&mut self) -> Option<&mut Graph> {
        Some(self)
    }
    fn set_param(&mut self, n: &str, v: f64) {
        self.param(n, v)
    }
    fn reset(&mut self) {
        for (i, v) in self.voices.iter_mut().enumerate() {
            v.start(0, 127, i as u64 + 1);
        }
    }
    fn process(&mut self, out: &mut [Frame], ctx: &FxCtx) {
        self.ctl.bpm = ctx.tempo;
        for (j, chunk) in out.chunks_mut(BLOCK).enumerate() {
            for ch in 0..2 {
                self.tick(ch, chunk.len(), Inputs { audio: chunk, key: ctx.key.and_then(|k| k.get(j * BLOCK..)), ch });
                for (f, &x) in chunk.iter_mut().zip(self.blocks.last().unwrap()) {
                    f[ch] = x.clamp(-8., 8.) * self.ctl.level;
                }
            }
        }
    }
}
