// The engine's cheaper paths, measured: the fast math functions match the standard library, an
// idle synth costs nothing and adds nothing, and the light devices (for phones and machines that
// cannot keep up) sound the same as the full ones, within a fraction of a dB.
use daw::devices;
use daw::dsp::{self, Frame};
use daw::effects::{create_effect, create_effect_with, FxCtx};
use daw::instruments::{create_instrument_with, Instrument};

const SR: f64 = 48000.0;

fn max_rel(f: impl Fn(f64) -> f64, g: impl Fn(f64) -> f64, xs: impl Iterator<Item = f64>) -> f64 {
    xs.map(|x| {
        let (a, b) = (f(x), g(x));
        (a - b).abs() / b.abs().max(1e-3)
    })
    .fold(0.0, f64::max)
}

#[test]
fn fast_math_matches_the_standard_library() {
    let span = |lo: f64, hi: f64| (0..20001).map(move |i| lo + (hi - lo) * i as f64 / 20000.0);
    assert!(max_rel(dsp::exp2, f64::exp2, span(-60.0, 60.0)) < 1e-9, "exp2");
    assert!(max_rel(dsp::exp, f64::exp, span(-40.0, 40.0)) < 1e-9, "exp");
    assert!(max_rel(dsp::log2, f64::log2, span(1e-6, 1e4)) < 1e-9, "log2");
    assert!(max_rel(dsp::sin_turns, |t| (2.0 * std::f64::consts::PI * t).sin(), span(-3.0, 3.0)) < 1e-9, "sin_turns");
    assert!(max_rel(dsp::sin, f64::sin, span(-20.0, 20.0)) < 1e-9, "sin");
    assert!(max_rel(dsp::tanh, f64::tanh, span(-30.0, 30.0)) < 1e-9, "tanh");
    assert!(max_rel(dsp::db_to_gain, |db| 10f64.powf(db / 20.0), span(-100.0, 24.0)) < 1e-9, "db_to_gain");
    assert!(max_rel(dsp::gain_to_db, |g| 20.0 * g.log10(), span(1e-5, 4.0)) < 1e-9, "gain_to_db");
    assert!(max_rel(dsp::midi_to_hz, |p| 440.0 * 2f64.powf((p - 69.0) / 12.0), span(0.0, 127.0)) < 1e-9, "midi_to_hz");
    // edges
    assert_eq!(dsp::exp2(-2000.0), 0.0);
    assert_eq!(dsp::tanh(50.0), 1.0);
    assert_eq!(dsp::tanh(-50.0), -1.0);
    assert!((dsp::tanh(1e-6) - 1e-6).abs() < 1e-18);
}

fn synth(light: bool, preset: &str) -> Box<dyn Instrument> {
    let spec = devices::spec("synth").unwrap();
    let mut s = create_instrument_with("synth", SR, 1, light).unwrap();
    for p in &spec.params {
        s.set_param(p.name, p.default);
    }
    if let Some((_, values)) = spec.presets.iter().find(|(n, _)| *n == preset) {
        for (k, v) in values {
            s.set_param(k, *v);
        }
    }
    s
}

fn run(s: &mut dyn Instrument, frames: usize) -> Vec<Frame> {
    let mut out = vec![[0.0; 2]; frames];
    for c in out.chunks_mut(128) {
        s.process(c);
    }
    out
}

fn rms_db(x: &[Frame]) -> f64 {
    let p = x.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum::<f64>() / (2 * x.len()).max(1) as f64;
    10.0 * p.max(1e-30).log10()
}

#[test]
fn an_idle_synth_adds_exact_silence() {
    let mut s = synth(false, "saw_bass");
    assert!(run(&mut *s, 4800).iter().all(|f| f == &[0.0, 0.0]), "nothing played: nothing out");
    s.note_on(45, 100);
    let on = run(&mut *s, 9600);
    assert!(rms_db(&on) > -40.0, "the note sounds");
    s.note_off(45);
    run(&mut *s, 48000); // release and the decimator's tail
    let after = run(&mut *s, 4800);
    assert!(after.iter().all(|f| f == &[0.0, 0.0]), "silent again, and exactly so");
    // and it wakes up for the next note
    s.note_on(45, 100);
    assert!(rms_db(&run(&mut *s, 9600)) > -40.0);
}

#[test]
fn the_light_synth_sounds_the_same_with_no_latency() {
    for preset in ["saw_bass", "supersaw_lead", "analog_pad", "pluck", "piano"] {
        let mut full = synth(false, preset);
        let mut light = synth(true, preset);
        assert!(full.latency() > 0);
        assert_eq!(light.latency(), 0, "{preset}: nothing to compensate");
        for p in [48, 55, 60, 64] {
            full.note_on(p, 100);
            light.note_on(p, 100);
        }
        let (a, b) = (run(&mut *full, 24000), run(&mut *light, 24000));
        let d = (rms_db(&a) - rms_db(&b)).abs();
        assert!(d < 0.5, "{preset}: light is {d:.2} dB off");
    }
}

#[test]
fn the_light_saturator_matches_the_full_one() {
    let ctx = FxCtx { key: None, tempo: 120.0, sr: SR };
    let sig: Vec<Frame> = (0..24000).map(|i| {
        let x = (i as f64 * 2.0 * std::f64::consts::PI * 110.0 / SR).sin() * 0.7;
        [x, -x * 0.5]
    }).collect();
    for mode in [0.0, 1.0, 2.0, 3.0] {
        let mut full = create_effect("saturator", SR).unwrap();
        let mut light = create_effect_with("saturator", SR, true).unwrap();
        for fx in [&mut full, &mut light] {
            fx.set_param("drive", 18.0);
            fx.set_param("mode", mode);
        }
        assert!(light.latency() < full.latency());
        let (mut a, mut b) = (sig.clone(), sig.clone());
        for c in a.chunks_mut(128) {
            full.process(c, &ctx);
        }
        for c in b.chunks_mut(128) {
            light.process(c, &ctx);
        }
        let d = (rms_db(&a[4800..]) - rms_db(&b[4800..])).abs();
        assert!(d < 0.3, "mode {mode}: light is {d:.2} dB off");
    }
}
