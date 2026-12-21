//! DSP building blocks shared by instruments, effects and analysis.

use std::f64::consts::PI;

pub type Frame = [f64; 2];

#[inline]
pub fn db_to_gain(db: f64) -> f64 {
    if db <= -120.0 {
        0.0
    } else {
        exp2(db * (std::f64::consts::LOG2_10 / 20.0))
    }
}

#[inline]
pub fn gain_to_db(g: f64) -> f64 {
    if g <= 1e-9 {
        -180.0
    } else {
        log2(g) * (20.0 / std::f64::consts::LOG2_10)
    }
}

#[inline]
pub fn midi_to_hz(p: f64) -> f64 {
    440.0 * exp2((p - 69.0) / 12.0)
}

// ------------------------------------------------------------- fast math
//
// In WebAssembly `f64::sin`, `exp`, `ln`, `powf` and `tanh` are software routines (there is no
// instruction for them), and the engine calls some of them for every sample of every voice and
// compressor. These are short polynomials, accurate to about 1e-10 (some 200 dB down: nothing
// anyone can hear), and several times cheaper there.

/// 2^x.
#[inline]
pub fn exp2(x: f64) -> f64 {
    if x < -1020.0 {
        return 0.0;
    }
    if x > 1020.0 {
        return f64::INFINITY;
    }
    let i = x.round();
    // 2^f = e^(f ln 2) with |f ln 2| <= 0.347: a degree-9 Taylor series is within 2e-11
    let y = (x - i) * std::f64::consts::LN_2;
    let p = 1.0
        + y * (1.0
            + y * (1.0 / 2.0
                + y * (1.0 / 6.0
                    + y * (1.0 / 24.0
                        + y * (1.0 / 120.0 + y * (1.0 / 720.0 + y * (1.0 / 5040.0 + y * (1.0 / 40320.0 + y * (1.0 / 362880.0)))))))));
    p * f64::from_bits(((i as i64 + 1023) as u64) << 52)
}

/// e^x.
#[inline]
pub fn exp(x: f64) -> f64 {
    exp2(x * std::f64::consts::LOG2_E)
}

/// log2(x) for a positive, finite x.
#[inline]
pub fn log2(x: f64) -> f64 {
    if x <= 0.0 || !x.is_normal() {
        return x.log2();
    }
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    if m > std::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    // ln m = 2 atanh(s), |s| <= 0.172: the series to s^15 is within 1e-13
    let s = (m - 1.0) / (m + 1.0);
    let z = s * s;
    let ln = 2.0 * s * (1.0 + z * (1.0 / 3.0 + z * (1.0 / 5.0 + z * (1.0 / 7.0 + z * (1.0 / 9.0 + z * (1.0 / 11.0 + z * (1.0 / 13.0 + z * (1.0 / 15.0))))))));
    e as f64 + ln * std::f64::consts::LOG2_E
}

/// sin(2 pi t), t in turns (any value).
#[inline]
pub fn sin_turns(t: f64) -> f64 {
    let mut x = t - t.round(); // [-0.5, 0.5]
    // sin(pi - a) = sin(a): fold onto [-0.25, 0.25] turns
    if x > 0.25 {
        x = 0.5 - x;
    } else if x < -0.25 {
        x = -0.5 - x;
    }
    // |z| <= pi/2: Taylor to z^15 is within 1e-12
    let z = x * (2.0 * PI);
    let z2 = z * z;
    z * (1.0
        + z2 * (-1.0 / 6.0
            + z2 * (1.0 / 120.0
                + z2 * (-1.0 / 5040.0
                    + z2 * (1.0 / 362880.0 + z2 * (-1.0 / 39916800.0 + z2 * (1.0 / 6227020800.0 + z2 * (-1.0 / 1307674368000.0))))))))
}

/// sin(x), x in radians.
#[inline]
pub fn sin(x: f64) -> f64 {
    sin_turns(x * (0.5 / PI))
}

/// tanh(x).
#[inline]
pub fn tanh(x: f64) -> f64 {
    if x.abs() < 1e-4 {
        // exp's relative error would dominate the tiny difference below; the series is exact here
        return x - x * x * x / 3.0;
    }
    if x > 20.0 {
        return 1.0;
    }
    if x < -20.0 {
        return -1.0;
    }
    let e = exp2(x * (2.0 * std::f64::consts::LOG2_E));
    (e - 1.0) / (e + 1.0)
}

/// Deterministic noise source (xorshift64*), uniform in [-1, 1).
#[derive(Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1)
    }
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    /// Uniform in [0, 1).
    #[inline]
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Uniform in [-1, 1).
    #[inline]
    pub fn bipolar(&mut self) -> f64 {
        self.unit() * 2.0 - 1.0
    }
}

// ---------------------------------------------------------------- oscillators

#[inline]
pub fn poly_blep(t: f64, dt: f64) -> f64 {
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wave {
    Saw,
    Square,
    Triangle,
    Sine,
}

impl Wave {
    pub fn from_index(i: f64) -> Wave {
        match i.round() as i64 {
            1 => Wave::Square,
            2 => Wave::Triangle,
            3 => Wave::Sine,
            _ => Wave::Saw,
        }
    }
}

/// Band-limited oscillator (polyBLEP). `phase` in [0, 1).
#[derive(Clone, Copy, Default)]
pub struct Osc {
    pub phase: f64,
    tri: f64,
}

impl Osc {
    pub fn with_phase(phase: f64) -> Osc {
        Osc { phase, tri: 0.0 }
    }

    #[inline]
    pub fn next(&mut self, wave: Wave, dt: f64, pw: f64) -> f64 {
        let t = self.phase;
        let out = match wave {
            Wave::Saw => 2.0 * t - 1.0 - poly_blep(t, dt),
            Wave::Square => square(t, dt, pw),
            Wave::Triangle => {
                let sq = square(t, dt, 0.5);
                // leaky integration of a band-limited square gives a band-limited triangle
                self.tri = self.tri * (1.0 - 0.25 * dt) + 4.0 * dt * sq;
                self.tri
            }
            Wave::Sine => sin_turns(t),
        };
        self.phase += dt;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        out
    }
}

#[inline]
fn square(t: f64, dt: f64, pw: f64) -> f64 {
    let mut v = if t < pw { 1.0 } else { -1.0 };
    v += poly_blep(t, dt);
    let mut t2 = t + 1.0 - pw;
    if t2 >= 1.0 {
        t2 -= 1.0;
    }
    v -= poly_blep(t2, dt);
    v
}

// -------------------------------------------------------------------- filters

/// Zero-delay-feedback state variable filter (trapezoidal integration).
#[derive(Clone, Copy, Default)]
pub struct Svf {
    ic1: f64,
    ic2: f64,
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FilterMode {
    Lp,
    Hp,
    Bp,
    Off,
}

impl FilterMode {
    pub fn from_index(i: f64) -> FilterMode {
        match i.round() as i64 {
            1 => FilterMode::Hp,
            2 => FilterMode::Bp,
            3 => FilterMode::Off,
            _ => FilterMode::Lp,
        }
    }
}

impl Svf {
    /// `q` is the quality factor (0.5 = no resonance, 0.707 = Butterworth).
    #[inline]
    pub fn set(&mut self, freq: f64, q: f64, sr: f64) {
        let f = freq.clamp(10.0, sr * 0.49);
        let t = 0.5 * f / sr; // pi f / sr, in turns
        let g = sin_turns(t) / sin_turns(t + 0.25);
        self.k = 1.0 / q.max(0.05);
        self.a1 = 1.0 / (1.0 + g * (g + self.k));
        self.a2 = g * self.a1;
        self.a3 = g * self.a2;
    }

    /// Returns (lowpass, bandpass, highpass).
    #[inline]
    pub fn tick(&mut self, v0: f64) -> (f64, f64, f64) {
        let v3 = v0 - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        (v2, v1, v0 - self.k * v1 - v2)
    }

    #[inline]
    pub fn process(&mut self, x: f64, mode: FilterMode) -> f64 {
        let (lp, bp, hp) = self.tick(x);
        match mode {
            FilterMode::Lp => lp,
            FilterMode::Hp => hp,
            FilterMode::Bp => bp,
            FilterMode::Off => x,
        }
    }

    pub fn reset(&mut self) {
        self.ic1 = 0.0;
        self.ic2 = 0.0;
    }

    /// Take another filter's settings (as `set` gave it), keeping this one's state.
    #[inline]
    pub fn set_like(&mut self, other: &Svf) {
        self.a1 = other.a1;
        self.a2 = other.a2;
        self.a3 = other.a3;
        self.k = other.k;
    }
}

/// Biquad, transposed direct form II. Coefficients follow the RBJ cookbook.
#[derive(Clone, Copy)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
    z1: f64,
    z2: f64,
}

impl Default for Biquad {
    fn default() -> Self {
        Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 }
    }
}

impl Biquad {
    #[inline]
    pub fn tick(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn set(&mut self, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    pub fn identity(&mut self) {
        self.set(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    }

    pub fn lowpass(&mut self, f: f64, q: f64, sr: f64) {
        let w = 2.0 * PI * f.clamp(10.0, sr * 0.49) / sr;
        let (s, c) = w.sin_cos();
        let al = s / (2.0 * q);
        self.set((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + al, -2.0 * c, 1.0 - al);
    }

    pub fn highpass(&mut self, f: f64, q: f64, sr: f64) {
        let w = 2.0 * PI * f.clamp(1.0, sr * 0.49) / sr;
        let (s, c) = w.sin_cos();
        let al = s / (2.0 * q);
        self.set((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + al, -2.0 * c, 1.0 - al);
    }

    pub fn bandpass(&mut self, f: f64, q: f64, sr: f64) {
        let w = 2.0 * PI * f.clamp(10.0, sr * 0.49) / sr;
        let (s, c) = w.sin_cos();
        let al = s / (2.0 * q);
        self.set(al, 0.0, -al, 1.0 + al, -2.0 * c, 1.0 - al);
    }

    pub fn peak(&mut self, f: f64, q: f64, gain_db: f64, sr: f64) {
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * PI * f.clamp(10.0, sr * 0.49) / sr;
        let (s, c) = w.sin_cos();
        let al = s / (2.0 * q);
        self.set(1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a);
    }

    pub fn low_shelf(&mut self, f: f64, gain_db: f64, sr: f64) {
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * PI * f.clamp(10.0, sr * 0.49) / sr;
        let (s, c) = w.sin_cos();
        let al = s / 2.0 * 2f64.sqrt();
        let sq = 2.0 * a.sqrt() * al;
        self.set(
            a * ((a + 1.0) - (a - 1.0) * c + sq),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - sq),
            (a + 1.0) + (a - 1.0) * c + sq,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - sq,
        );
    }

    pub fn high_shelf(&mut self, f: f64, gain_db: f64, sr: f64) {
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * PI * f.clamp(10.0, sr * 0.49) / sr;
        let (s, c) = w.sin_cos();
        let al = s / 2.0 * 2f64.sqrt();
        let sq = 2.0 * a.sqrt() * al;
        self.set(
            a * ((a + 1.0) + (a - 1.0) * c + sq),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - sq),
            (a + 1.0) - (a - 1.0) * c + sq,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - sq,
        );
    }
}

/// One-pole lowpass, used for damping and parameter smoothing.
#[derive(Clone, Copy, Default)]
pub struct OnePole {
    pub z: f64,
    pub a: f64,
}

impl OnePole {
    pub fn set_freq(&mut self, f: f64, sr: f64) {
        self.a = 1.0 - (-2.0 * PI * f.clamp(1.0, sr * 0.49) / sr).exp();
    }
    #[inline]
    pub fn lp(&mut self, x: f64) -> f64 {
        self.z += self.a * (x - self.z);
        self.z
    }
    #[inline]
    pub fn hp(&mut self, x: f64) -> f64 {
        self.z += self.a * (x - self.z);
        x - self.z
    }
}

// ------------------------------------------------------------------ envelopes

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EnvStage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// ADSR with a linear attack and exponential decay/release.
#[derive(Clone, Copy)]
pub struct Adsr {
    pub stage: EnvStage,
    pub level: f64,
}

#[derive(Clone, Copy)]
pub struct AdsrParams {
    pub attack: f64,
    pub decay: f64,
    pub sustain: f64,
    pub release: f64,
}

impl Default for Adsr {
    fn default() -> Self {
        Adsr { stage: EnvStage::Idle, level: 0.0 }
    }
}

impl Adsr {
    pub fn gate_on(&mut self) {
        self.stage = EnvStage::Attack;
    }
    pub fn gate_off(&mut self) {
        if self.stage != EnvStage::Idle {
            self.stage = EnvStage::Release;
        }
    }
    pub fn is_idle(&self) -> bool {
        self.stage == EnvStage::Idle
    }

    /// Advance by `n` samples and return the level.
    #[inline]
    pub fn advance(&mut self, p: &AdsrParams, sr: f64, n: f64) -> f64 {
        match self.stage {
            EnvStage::Idle => {}
            EnvStage::Attack => {
                self.level += n / (p.attack.max(0.0002) * sr);
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = EnvStage::Decay;
                }
            }
            EnvStage::Decay => {
                // time constant so the level is within ~1% of the target after `decay` seconds
                let c = (-4.6 * n / (p.decay.max(0.001) * sr)).exp();
                self.level = p.sustain + (self.level - p.sustain) * c;
                if (self.level - p.sustain).abs() < 1e-4 {
                    self.level = p.sustain;
                    self.stage = EnvStage::Sustain;
                }
            }
            EnvStage::Sustain => {
                self.level = p.sustain;
            }
            EnvStage::Release => {
                let c = (-4.6 * n / (p.release.max(0.001) * sr)).exp();
                self.level *= c;
                if self.level < 1e-5 {
                    self.level = 0.0;
                    self.stage = EnvStage::Idle;
                }
            }
        }
        self.level
    }
}

// ---------------------------------------------------------------- delay lines

#[derive(Clone)]
pub struct DelayLine {
    buf: Vec<f64>,
    pos: usize,
}

impl DelayLine {
    pub fn new(max_len: usize) -> DelayLine {
        DelayLine { buf: vec![0.0; max_len.max(2)], pos: 0 }
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
    #[inline]
    pub fn write(&mut self, x: f64) {
        self.buf[self.pos] = x;
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
    }
    /// Read `delay` samples behind the write head (delay >= 1 reads the last written sample).
    #[inline]
    pub fn read(&self, delay: usize) -> f64 {
        let n = self.buf.len();
        let d = delay.clamp(1, n);
        let mut i = self.pos + n - d;
        if i >= n {
            i -= n;
        }
        self.buf[i]
    }
    /// Fractional read with linear interpolation.
    #[inline]
    pub fn read_frac(&self, delay: f64) -> f64 {
        let n = self.buf.len();
        let d = delay.clamp(1.0, (n - 2) as f64);
        let di = d as usize;
        let f = d - di as f64;
        let mut i = self.pos + n - di;
        if i >= n {
            i -= n;
        }
        let j = if i == 0 { n - 1 } else { i - 1 };
        let a = self.buf[i];
        let b = self.buf[j];
        a + (b - a) * f
    }
    pub fn clear(&mut self) {
        self.buf.iter_mut().for_each(|v| *v = 0.0);
    }
}

// --------------------------------------------------------------- oversampling

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..40 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < 1e-14 * sum {
            break;
        }
    }
    sum
}

pub fn kaiser(n: usize, len: usize, beta: f64) -> f64 {
    let r = 2.0 * n as f64 / (len - 1) as f64 - 1.0;
    bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(beta)
}

/// Kaiser-windowed-sinc lowpass FIR with cutoff `fc` (cycles/sample), unity DC gain.
pub fn lowpass_fir(len: usize, fc: f64, beta: f64) -> Vec<f64> {
    let mid = (len - 1) as f64 / 2.0;
    let mut h: Vec<f64> = (0..len).map(|i| 2.0 * fc * sinc(2.0 * fc * (i as f64 - mid)) * kaiser(i, len, beta)).collect();
    let sum: f64 = h.iter().sum();
    h.iter_mut().for_each(|v| *v /= sum);
    h
}

/// Newest-first history of stereo frames with a mirrored buffer, so the last `len` frames are
/// always one contiguous slice (no wrap-around checks in the inner loop).
#[derive(Clone)]
struct Ring {
    buf: Vec<Frame>,
    pos: usize,
    len: usize,
}

impl Ring {
    fn new(len: usize) -> Ring {
        let len = len.max(1);
        Ring { buf: vec![[0.0; 2]; len * 2], pos: 0, len }
    }
    #[inline]
    fn push(&mut self, x: Frame) {
        self.pos = if self.pos == 0 { self.len - 1 } else { self.pos - 1 };
        self.buf[self.pos] = x;
        self.buf[self.pos + self.len] = x;
    }
    /// `slice()[j]` is the frame pushed `j` pushes ago.
    #[inline]
    fn slice(&self) -> &[Frame] {
        &self.buf[self.pos..self.pos + self.len]
    }
}

/// One polyphase branch of the half-band filter: for the branch that only holds the centre tap,
/// a single delayed multiply; otherwise its taps, which are symmetric (the filter is linear
/// phase), so mirrored samples are added first and each tap multiplies once for both.
#[derive(Clone)]
enum Branch {
    Single(usize, f64),
    /// first half of the taps, and the branch length
    Folded(Vec<f64>, usize),
}

impl Branch {
    fn new(taps: Vec<f64>) -> Branch {
        let nz: Vec<usize> = taps.iter().enumerate().filter(|(_, t)| t.abs() > 1e-13).map(|(i, _)| i).collect();
        if nz.len() == 1 {
            return Branch::Single(nz[0], taps[nz[0]]);
        }
        let n = taps.len();
        debug_assert!((0..n).all(|k| (taps[k] - taps[n - 1 - k]).abs() < 1e-12), "half-band branch taps are symmetric");
        Branch::Folded(taps[..n.div_ceil(2)].to_vec(), n)
    }
    #[inline]
    fn dot(&self, hist: &[Frame]) -> Frame {
        match self {
            Branch::Single(i, t) => [hist[*i][0] * t, hist[*i][1] * t],
            Branch::Folded(half, n) => folded_dot(half, *n, hist),
        }
    }
}

/// `sum_k half[k] * (hist[k] + hist[n-1-k])` (plus the middle tap when `n` is odd), per channel.
#[inline]
fn folded_dot(half: &[f64], n: usize, hist: &[Frame]) -> Frame {
    let hist = &hist[..n];
    let pairs = n / 2;
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        // both channels in one 128-bit lane pair, two running sums so the adds overlap
        use core::arch::wasm32::*;
        let ld = |f: &Frame| f64x2(f[0], f[1]);
        let mut acc0 = f64x2_splat(0.0);
        let mut acc1 = f64x2_splat(0.0);
        let mut k = 0;
        while k + 2 <= pairs {
            let s0 = f64x2_add(ld(&hist[k]), ld(&hist[n - 1 - k]));
            let s1 = f64x2_add(ld(&hist[k + 1]), ld(&hist[n - 2 - k]));
            acc0 = f64x2_add(acc0, f64x2_mul(f64x2_splat(half[k]), s0));
            acc1 = f64x2_add(acc1, f64x2_mul(f64x2_splat(half[k + 1]), s1));
            k += 2;
        }
        if k < pairs {
            let s0 = f64x2_add(ld(&hist[k]), ld(&hist[n - 1 - k]));
            acc0 = f64x2_add(acc0, f64x2_mul(f64x2_splat(half[k]), s0));
        }
        if n % 2 == 1 {
            acc1 = f64x2_add(acc1, f64x2_mul(f64x2_splat(half[pairs]), ld(&hist[pairs])));
        }
        let acc = f64x2_add(acc0, acc1);
        [f64x2_extract_lane::<0>(acc), f64x2_extract_lane::<1>(acc)]
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    {
        let mut l = [0.0; 2];
        let mut r = [0.0; 2];
        let mut k = 0;
        while k + 2 <= pairs {
            for j in 0..2 {
                let t = half[k + j];
                let a = hist[k + j];
                let b = hist[n - 1 - k - j];
                l[j] += t * (a[0] + b[0]);
                r[j] += t * (a[1] + b[1]);
            }
            k += 2;
        }
        if k < pairs {
            let a = hist[k];
            let b = hist[n - 1 - k];
            l[0] += half[k] * (a[0] + b[0]);
            r[0] += half[k] * (a[1] + b[1]);
        }
        if n % 2 == 1 {
            let m = hist[pairs];
            l[1] += half[pairs] * m[0];
            r[1] += half[pairs] * m[1];
        }
        [l[0] + l[1], r[0] + r[1]]
    }
}

/// A stereo 2x up/down sampler pair built on one half-band FIR, evaluated in polyphase form
/// (half of a half-band filter's taps are zero, so each output costs about len/2 multiplies, and
/// folding the symmetric taps halves that again). Both channels go through in one pass.
#[derive(Clone)]
pub struct Halfband {
    len: usize,
    even: Branch,
    odd: Branch,
    up_hist: Ring,
    down_even: Ring,
    down_odd: Ring,
}

impl Halfband {
    /// `len` must be odd. Latency of an up+down round trip is (len-1)/2 samples at the low rate
    /// (measured when the nonlinearity between them is the identity).
    pub fn new(len: usize) -> Halfband {
        let taps = lowpass_fir(len, 0.25, 9.0);
        let even: Vec<f64> = taps.iter().step_by(2).copied().collect();
        let odd: Vec<f64> = taps.iter().skip(1).step_by(2).copied().collect();
        let n = even.len().max(odd.len());
        Halfband { len, even: Branch::new(even), odd: Branch::new(odd), up_hist: Ring::new(n), down_even: Ring::new(n), down_odd: Ring::new(n) }
    }

    /// Forget the signal (silence), keeping the filter.
    pub fn clear(&mut self) {
        for r in [&mut self.up_hist, &mut self.down_even, &mut self.down_odd] {
            r.buf.iter_mut().for_each(|f| *f = [0.0; 2]);
        }
    }

    pub fn latency(&self) -> usize {
        (self.len - 1) / 2
    }

    #[inline]
    pub fn up(&mut self, x: Frame) -> [Frame; 2] {
        // zero-stuffed input with gain 2: the first output sees the even taps, the second the odd
        self.up_hist.push([x[0] * 2.0, x[1] * 2.0]);
        let h = self.up_hist.slice();
        [self.even.dot(h), self.odd.dot(h)]
    }

    #[inline]
    pub fn down(&mut self, x: [Frame; 2]) -> Frame {
        // Output is taken on the even sample so the round trip delay is a whole number of
        // low-rate samples. Even taps meet even-time samples, odd taps meet odd-time samples.
        self.down_even.push(x[0]);
        let a = self.even.dot(self.down_even.slice());
        let b = self.odd.dot(self.down_odd.slice());
        self.down_odd.push(x[1]);
        [a[0] + b[0], a[1] + b[1]]
    }
}

/// Offline decimation by an integer factor with a long linear-phase FIR.
/// The filter delay is removed, so output sample i corresponds to input sample i*factor.
pub fn decimate(input: &[Frame], factor: usize) -> Vec<Frame> {
    if factor <= 1 {
        return input.to_vec();
    }
    let len = 64 * factor + 1;
    let taps = lowpass_fir(len, 0.5 / factor as f64 * 0.94, 10.0);
    let mid = (len - 1) / 2;
    let out_len = input.len() / factor;
    let mut out = vec![[0.0; 2]; out_len];
    for (i, o) in out.iter_mut().enumerate() {
        let center = i * factor;
        let mut l = 0.0;
        let mut r = 0.0;
        for (k, t) in taps.iter().enumerate() {
            let idx = center as isize + k as isize - mid as isize;
            if idx >= 0 && (idx as usize) < input.len() {
                let f = input[idx as usize];
                l += t * f[0];
                r += t * f[1];
            }
        }
        *o = [l, r];
    }
    out
}

/// Offline sample-rate conversion with a Kaiser-windowed sinc (32 zero crossings each side).
pub fn resample(input: &[Frame], from_sr: f64, to_sr: f64) -> Vec<Frame> {
    if (from_sr - to_sr).abs() < 1e-9 || input.is_empty() {
        return input.to_vec();
    }
    let ratio = to_sr / from_sr;
    let cutoff = ratio.min(1.0) * 0.97;
    let half = (32.0 / cutoff).ceil() as isize;
    let out_len = (input.len() as f64 * ratio).floor() as usize;
    let mut out = vec![[0.0; 2]; out_len];
    let beta = 10.0;
    let i0b = bessel_i0(beta);
    // The windowed-sinc kernel at PHASES fractional positions between input samples, computed
    // once; each output sample interpolates between the two nearest (error around -120 dB).
    // Evaluating the Kaiser window per tap made a minute of audio take most of a minute.
    const PHASES: usize = 1024;
    let taps = 2 * half as usize;
    let mut kernel = vec![0.0f64; (PHASES + 1) * taps];
    for p in 0..=PHASES {
        let frac = p as f64 / PHASES as f64;
        for t in 0..taps {
            let x = (t as isize - half + 1) as f64 - frac;
            let w = x / half as f64;
            if w.abs() < 1.0 {
                kernel[p * taps + t] = cutoff * sinc(cutoff * x) * bessel_i0(beta * (1.0 - w * w).sqrt()) / i0b;
            }
        }
    }
    // every output sample is independent, so this runs on all cores with identical results
    #[cfg(feature = "native")]
    use rayon::prelude::*;
    #[cfg(feature = "native")]
    let each = out.par_iter_mut().enumerate();
    #[cfg(not(feature = "native"))]
    let each = out.iter_mut().enumerate();
    each.for_each(|(i, o)| {
        let pos = i as f64 / ratio;
        let base = pos.floor() as isize;
        let fp = (pos - base as f64) * PHASES as f64;
        let p = (fp as usize).min(PHASES - 1);
        let a = fp - p as f64;
        let (k0, k1) = (&kernel[p * taps..(p + 1) * taps], &kernel[(p + 1) * taps..(p + 2) * taps]);
        let first = base - half + 1;
        let mut l = 0.0;
        let mut r = 0.0;
        for t in 0..taps {
            let k = first + t as isize;
            if k < 0 || k as usize >= input.len() {
                continue;
            }
            let c = k0[t] + (k1[t] - k0[t]) * a;
            l += c * input[k as usize][0];
            r += c * input[k as usize][1];
        }
        *o = [l, r];
    });
    out
}

/// 16-tap windowed-sinc interpolation table for real-time fractional reads.
pub struct SincTable {
    table: Vec<[f64; 16]>,
}

pub const SINC_PHASES: usize = 512;

impl SincTable {
    pub fn new() -> SincTable {
        let mut table = Vec::with_capacity(SINC_PHASES + 1);
        for p in 0..=SINC_PHASES {
            let frac = p as f64 / SINC_PHASES as f64;
            let mut row = [0.0; 16];
            let mut sum = 0.0;
            for (k, v) in row.iter_mut().enumerate() {
                let x = k as f64 - 7.0 - frac;
                let w = x / 8.0;
                let win = if w.abs() < 1.0 { bessel_i0(8.0 * (1.0 - w * w).sqrt()) / bessel_i0(8.0) } else { 0.0 };
                *v = sinc(x) * win;
                sum += *v;
            }
            row.iter_mut().for_each(|v| *v /= sum);
            table.push(row);
        }
        SincTable { table }
    }

    /// Interpolated read at fractional position `pos`.
    #[inline]
    pub fn read(&self, data: &[Frame], pos: f64) -> Frame {
        let base = pos.floor();
        let frac = pos - base;
        let row = &self.table[(frac * SINC_PHASES as f64) as usize];
        let b = base as isize - 7;
        let mut l = 0.0;
        let mut r = 0.0;
        if b >= 0 && (b as usize + 16) <= data.len() {
            let s = &data[b as usize..b as usize + 16];
            for k in 0..16 {
                l += row[k] * s[k][0];
                r += row[k] * s[k][1];
            }
        } else {
            for (k, c) in row.iter().enumerate() {
                let idx = b + k as isize;
                if idx >= 0 && (idx as usize) < data.len() {
                    l += c * data[idx as usize][0];
                    r += c * data[idx as usize][1];
                }
            }
        }
        [l, r]
    }
}

impl Default for SincTable {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------------------ FFT

/// In-place radix-2 FFT. `re.len()` must be a power of two.
pub fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two());
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * PI / len as f64;
        let (ws, wc) = ang.sin_cos();
        let mut i = 0;
        while i < n {
            let mut cr = 1.0;
            let mut ci = 0.0;
            for k in 0..len / 2 {
                let a = i + k;
                let b = a + len / 2;
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let ncr = cr * wc - ci * ws;
                ci = cr * ws + ci * wc;
                cr = ncr;
            }
            i += len;
        }
        len <<= 1;
    }
}

pub fn hann(i: usize, n: usize) -> f64 {
    0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos()
}

/// Time-stretch with pitch preserved (WSOLA: waveform-similarity overlap-add).
/// `ratio` 2.0 makes the audio twice as long. Deterministic; runs offline when a clip is loaded.
pub fn time_stretch(input: &[Frame], ratio: f64, sr: f64) -> Vec<Frame> {
    if (ratio - 1.0).abs() < 1e-9 || input.is_empty() {
        return input.to_vec();
    }
    let n = (((sr * 0.040) as usize) / 2 * 2).max(64); // 40 ms window
    let hs = n / 2; // synthesis hop
    let tol = (sr * 0.010) as isize; // search +-10 ms for the best-aligned segment
    let len = input.len();
    let out_len = (len as f64 * ratio).round() as usize;
    let mono: Vec<f32> = input.iter().map(|f| (f[0] + f[1]) as f32).collect();
    let at = |i: isize| -> Frame { if i >= 0 && (i as usize) < len { input[i as usize] } else { [0.0; 2] } };
    let window: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos()).collect();
    let mut out = vec![[0.0f64; 2]; out_len + n];
    let mut prev: isize = 0;
    let mut k = 0usize;
    loop {
        let out_pos = k * hs;
        if out_pos >= out_len {
            break;
        }
        // never start a segment so late that it would run off the end of the input
        let max_pos = len.saturating_sub(n) as isize;
        let target = ((out_pos as f64 / ratio).round() as isize).min(max_pos);
        let pos = if k == 0 {
            0
        } else {
            // the segment that would continue the previous one seamlessly
            let natural = prev + hs as isize;
            let mut best = target;
            let mut best_score = f32::NEG_INFINITY;
            let lo = (target - tol).max(0);
            let hi = (target + tol).min(max_pos);
            if natural >= lo && natural <= hi {
                best = natural; // already continuous: nothing to search for
            } else if natural >= 0 && (natural as usize) + hs <= len {
                let reference = &mono[natural as usize..natural as usize + hs];
                let mut cand = lo;
                while cand <= hi {
                    let c = cand as usize;
                    if c + hs > len {
                        break;
                    }
                    let seg = &mono[c..c + hs];
                    let mut dot = 0.0f32;
                    let mut energy = 1e-9f32;
                    let mut i = 0;
                    while i < hs {
                        dot += reference[i] * seg[i];
                        energy += seg[i] * seg[i];
                        i += 2;
                    }
                    let score = dot / energy.sqrt();
                    if score > best_score {
                        best_score = score;
                        best = cand;
                    }
                    cand += 1;
                }
            }
            best
        };
        for i in 0..n {
            // the first window has no predecessor to overlap with: keep its rising half at unity
            let w = if k == 0 && i < hs { 1.0 } else { window[i] };
            let x = at(pos + i as isize);
            let o = &mut out[out_pos + i];
            o[0] += x[0] * w;
            o[1] += x[1] * w;
        }
        prev = pos;
        k += 1;
    }
    out.truncate(out_len);
    out
}
