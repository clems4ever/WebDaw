//! Audio analysis: the agent's ears. Loudness (EBU R128), peaks, spectrum balance, key.

use crate::dsp::*;
use serde::Serialize;
use std::f64::consts::PI;

#[derive(Clone, Debug, Serialize)]
pub struct Band {
    pub name: &'static str,
    pub range_hz: [f64; 2],
    /// Level relative to the whole signal, dB.
    pub db: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Analysis {
    pub duration_s: f64,
    pub sample_rate: u32,
    pub peak_db: f64,
    pub true_peak_db: f64,
    pub rms_db: f64,
    pub lufs_integrated: f64,
    pub lufs_short_term_max: f64,
    pub loudness_range_db: f64,
    pub crest_db: f64,
    pub clipped_samples: usize,
    pub dc_offset: f64,
    /// +1 = mono, 0 = wide/uncorrelated, negative = phase problems.
    pub stereo_correlation: f64,
    pub silent: bool,
    pub bands: Vec<Band>,
    pub spectral_centroid_hz: f64,
    pub key_estimate: String,
    pub key_confidence: f64,
    pub notes: Vec<String>,
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn k_weighting(sr: f64) -> (Biquad, Biquad) {
    // ITU-R BS.1770 pre-filter (high shelf) and RLB high-pass, derived for any sample rate
    let mut shelf = Biquad::default();
    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (PI * f0 / sr).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    shelf.b0 = (vh + vb * k / q + k * k) / a0;
    shelf.b1 = 2.0 * (k * k - vh) / a0;
    shelf.b2 = (vh - vb * k / q + k * k) / a0;
    shelf.a1 = 2.0 * (k * k - 1.0) / a0;
    shelf.a2 = (1.0 - k / q + k * k) / a0;
    let mut hp = Biquad::default();
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;
    let k = (PI * f0 / sr).tan();
    let a0 = 1.0 + k / q + k * k;
    hp.b0 = 1.0;
    hp.b1 = -2.0;
    hp.b2 = 1.0;
    hp.a1 = 2.0 * (k * k - 1.0) / a0;
    hp.a2 = (1.0 - k / q + k * k) / a0;
    (shelf, hp)
}

fn loudness_of(ms: f64) -> f64 {
    if ms <= 1e-12 {
        -120.0
    } else {
        -0.691 + 10.0 * ms.log10()
    }
}

/// Returns (integrated LUFS, max short-term LUFS, loudness range).
pub fn lufs(frames: &[Frame], sr: f64) -> (f64, f64, f64) {
    let (mut s0, mut h0) = k_weighting(sr);
    let (mut s1, mut h1) = k_weighting(sr);
    let weighted: Vec<f64> = frames
        .iter()
        .map(|f| {
            let l = h0.tick(s0.tick(f[0]));
            let r = h1.tick(s1.tick(f[1]));
            l * l + r * r
        })
        .collect();
    // prefix sums make any window's mean square O(1)
    let mut prefix = Vec::with_capacity(weighted.len() + 1);
    prefix.push(0.0);
    let mut acc = 0.0;
    for w in &weighted {
        acc += w;
        prefix.push(acc);
    }
    let window = |start: usize, len: usize| -> f64 { (prefix[start + len] - prefix[start]) / len as f64 };
    let block = (0.4 * sr) as usize;
    let hop = (0.1 * sr) as usize;
    if frames.len() < block || block == 0 {
        let ms = if frames.is_empty() { 0.0 } else { acc / frames.len() as f64 };
        let l = loudness_of(ms);
        return (l, l, 0.0);
    }
    let mut blocks = vec![];
    let mut i = 0;
    while i + block <= frames.len() {
        blocks.push(window(i, block));
        i += hop;
    }
    let gated: Vec<f64> = blocks.iter().copied().filter(|b| loudness_of(*b) > -70.0).collect();
    let integrated = if gated.is_empty() {
        -120.0
    } else {
        let mean = gated.iter().sum::<f64>() / gated.len() as f64;
        let rel = loudness_of(mean) - 10.0;
        let g2: Vec<f64> = gated.iter().copied().filter(|b| loudness_of(*b) > rel).collect();
        if g2.is_empty() {
            -120.0
        } else {
            loudness_of(g2.iter().sum::<f64>() / g2.len() as f64)
        }
    };
    // short-term: 3 s windows, 1 s hop
    let st = (3.0 * sr) as usize;
    let mut shorts = vec![];
    if frames.len() >= st {
        let mut i = 0;
        while i + st <= frames.len() {
            shorts.push(loudness_of(window(i, st)));
            i += sr as usize;
        }
    }
    let st_max = shorts.iter().copied().fold(integrated, f64::max);
    // loudness range: spread of gated short-term values (10th to 95th percentile)
    let mut lra_vals: Vec<f64> = shorts.iter().copied().filter(|l| *l > -70.0 && *l > integrated - 20.0).collect();
    lra_vals.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let lra = if lra_vals.len() >= 2 {
        let lo = lra_vals[(lra_vals.len() as f64 * 0.10) as usize];
        let hi = lra_vals[((lra_vals.len() as f64 * 0.95) as usize).min(lra_vals.len() - 1)];
        hi - lo
    } else {
        0.0
    };
    (integrated, st_max, lra)
}

/// Inter-sample peak estimate: 4x polyphase interpolation (12 taps per phase, as in
/// ITU-R BS.1770), evaluated only around samples that could hold the maximum.
pub fn true_peak(frames: &[Frame]) -> f64 {
    const PHASE_TAPS: usize = 12;
    static TABLE: std::sync::OnceLock<[[f64; PHASE_TAPS]; 3]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        // prototype low-pass at a quarter of the 4x rate; phase p holds every 4th tap
        let len = PHASE_TAPS * 4 + 1;
        let proto = lowpass_fir(len, 0.125, 8.0);
        let mid = (len - 1) / 2;
        let mut t = [[0.0; PHASE_TAPS]; 3];
        for (p, row) in t.iter_mut().enumerate() {
            let frac = p + 1; // output sits frac/4 of a sample after input index i
            for (k, v) in row.iter_mut().enumerate() {
                // input sample at offset j = k - 5 (from i-5 .. i+6)
                let j = k as isize - 5;
                let idx = mid as isize + frac as isize - 4 * j;
                *v = if idx >= 0 && (idx as usize) < len { proto[idx as usize] * 4.0 } else { 0.0 };
            }
        }
        t
    });
    let mut peak: f64 = 0.0;
    for f in frames {
        peak = peak.max(f[0].abs()).max(f[1].abs());
    }
    if frames.len() < PHASE_TAPS {
        return peak;
    }
    // An inter-sample peak higher than the current maximum needs neighbours that are already
    // fairly high, so quieter regions are skipped.
    let gate = peak * 0.5;
    for ch in 0..2 {
        for i in 5..frames.len() - 6 {
            if frames[i][ch].abs() < gate && frames[i + 1][ch].abs() < gate {
                continue;
            }
            for row in table.iter() {
                let mut acc = 0.0;
                for (k, c) in row.iter().enumerate() {
                    acc += c * frames[i + k - 5][ch];
                }
                peak = peak.max(acc.abs());
            }
        }
    }
    peak
}

/// Averaged magnitude spectrum of the mono sum: returns (power per bin, bin width in Hz).
pub fn spectrum(frames: &[Frame], sr: f64, size: usize) -> (Vec<f64>, f64) {
    let mut power = vec![0.0; size / 2];
    let mut count = 0;
    let hop = size / 2;
    let mut re = vec![0.0; size];
    let mut im = vec![0.0; size];
    let mut i = 0;
    while i + size <= frames.len() {
        for k in 0..size {
            re[k] = (frames[i + k][0] + frames[i + k][1]) * 0.5 * hann(k, size);
            im[k] = 0.0;
        }
        fft(&mut re, &mut im);
        for k in 0..size / 2 {
            power[k] += re[k] * re[k] + im[k] * im[k];
        }
        count += 1;
        i += hop;
    }
    if count > 0 {
        power.iter_mut().for_each(|p| *p /= count as f64);
    }
    (power, sr / size as f64)
}

const BANDS: [(&str, f64, f64); 6] =
    [("sub", 20.0, 60.0), ("bass", 60.0, 250.0), ("low_mid", 250.0, 500.0), ("mid", 500.0, 2000.0), ("high_mid", 2000.0, 6000.0), ("high", 6000.0, 20000.0)];

const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

fn correlate(a: &[f64; 12], b: &[f64; 12], shift: usize) -> f64 {
    let ma = a.iter().sum::<f64>() / 12.0;
    let mb = b.iter().sum::<f64>() / 12.0;
    let mut num = 0.0;
    let mut da = 0.0;
    let mut db = 0.0;
    for i in 0..12 {
        let x = a[(i + shift) % 12] - ma;
        let y = b[i] - mb;
        num += x * y;
        da += x * x;
        db += y * y;
    }
    if da <= 0.0 || db <= 0.0 {
        0.0
    } else {
        num / (da * db).sqrt()
    }
}

pub fn analyze(frames: &[Frame], sr: u32) -> Analysis {
    let srf = sr as f64;
    let n = frames.len().max(1) as f64;
    let mut peak: f64 = 0.0;
    let mut sum_sq = 0.0;
    let mut dc = 0.0;
    let mut clipped = 0;
    let (mut sll, mut srr, mut slr) = (0.0, 0.0, 0.0);
    for f in frames {
        let a = f[0].abs().max(f[1].abs());
        peak = peak.max(a);
        if a >= 0.9999 {
            clipped += 1;
        }
        sum_sq += (f[0] * f[0] + f[1] * f[1]) * 0.5;
        dc += (f[0] + f[1]) * 0.5;
        sll += f[0] * f[0];
        srr += f[1] * f[1];
        slr += f[0] * f[1];
    }
    let rms = (sum_sq / n).sqrt();
    let (integrated, st_max, lra) = lufs(frames, srf);
    let tp = true_peak(frames);
    let corr = if sll > 0.0 && srr > 0.0 { slr / (sll * srr).sqrt() } else { 1.0 };

    let size = 8192;
    let (power, bin) = spectrum(frames, srf, size);
    let total: f64 = power.iter().skip(1).sum::<f64>().max(1e-30);
    let mut bands = vec![];
    for (name, lo, hi) in BANDS {
        let a = (lo / bin).ceil() as usize;
        let b = ((hi / bin).floor() as usize).min(power.len().saturating_sub(1));
        let e: f64 = if a <= b { power[a..=b].iter().sum() } else { 0.0 };
        bands.push(Band { name, range_hz: [lo, hi], db: round2(10.0 * (e / total).max(1e-12).log10()) });
    }
    let centroid = power.iter().enumerate().skip(1).map(|(i, p)| i as f64 * bin * p).sum::<f64>() / total;

    // chroma for key estimation, 55 Hz .. 2 kHz
    let mut chroma = [0.0; 12];
    for (i, p) in power.iter().enumerate().skip(1) {
        let fr = i as f64 * bin;
        if !(55.0..=2000.0).contains(&fr) {
            continue;
        }
        let midi = 69.0 + 12.0 * (fr / 440.0).log2();
        let pc = ((midi.round() as i64).rem_euclid(12)) as usize;
        chroma[pc] += p.sqrt();
    }
    let mut best = (0.0, 0usize, false);
    let mut second = 0.0;
    for tonic in 0..12 {
        for (minor, profile) in [(false, &MAJOR), (true, &MINOR)] {
            let c = correlate(&chroma, profile, tonic);
            if c > best.0 {
                second = best.0;
                best = (c, tonic, minor);
            } else if c > second {
                second = c;
            }
        }
    }
    let silent = peak < 1e-5;
    let key = if silent { "none".to_string() } else { format!("{} {}", NOTE_NAMES[best.1], if best.2 { "minor" } else { "major" }) };

    let mut notes = vec![];
    if silent {
        notes.push("The audio is silent. Check that clips exist in the range, tracks are not muted, and faders are up.".to_string());
    } else {
        if clipped > 0 {
            notes.push(format!("{clipped} samples at or above 0 dBFS: the mix clips. Lower track faders or add a limiter on the master."));
        }
        if tp > 1.0 && clipped == 0 {
            notes.push("True peak is above 0 dBTP; lower the limiter ceiling to about -1 dB.".to_string());
        }
        if integrated > -8.0 {
            notes.push("Very loud master (above -8 LUFS); expect audible limiting.".to_string());
        } else if integrated < -20.0 {
            notes.push("Quiet master (below -20 LUFS); typical streaming targets are -14 to -9 LUFS.".to_string());
        }
        if corr < 0.0 {
            notes.push("Negative stereo correlation: the mix will lose level in mono.".to_string());
        }
        let b = |name: &str| bands.iter().find(|x| x.name == name).map(|x| x.db).unwrap_or(-120.0);
        if b("sub") + 3.0 > b("bass") && b("sub") > -6.0 {
            notes.push("Sub band (below 60 Hz) dominates; consider a high-pass or less sub level.".to_string());
        }
        if b("high") < -45.0 {
            notes.push("Very little energy above 6 kHz; the mix may sound dull.".to_string());
        }
        if dc.abs() / n > 0.01 {
            notes.push("Noticeable DC offset.".to_string());
        }
    }

    Analysis {
        duration_s: round2(frames.len() as f64 / srf),
        sample_rate: sr,
        peak_db: round2(gain_to_db(peak)),
        true_peak_db: round2(gain_to_db(tp)),
        rms_db: round2(gain_to_db(rms)),
        lufs_integrated: round2(integrated),
        lufs_short_term_max: round2(st_max),
        loudness_range_db: round2(lra),
        crest_db: round2(gain_to_db(peak) - gain_to_db(rms)),
        clipped_samples: clipped,
        dc_offset: (dc / n * 1e5).round() / 1e5,
        stereo_correlation: round2(corr),
        silent,
        bands,
        spectral_centroid_hz: centroid.round(),
        key_estimate: key,
        key_confidence: round2((best.0 - second).max(0.0)),
        notes,
    }
}
