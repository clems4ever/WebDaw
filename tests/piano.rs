// The synth's piano preset, measured: a struck string is bright at first and darkens as it dies
// away, dies away even while the key is held (sooner for higher notes), plays harder notes
// brighter as well as louder, and plays chords.
use daw::devices;
use daw::dsp::Frame;
use daw::instruments::{create_instrument, Instrument};

const SR: f64 = 48000.0;

fn piano() -> Box<dyn Instrument> {
    let spec = devices::spec("synth").unwrap();
    let mut s = create_instrument("synth", SR, 1).unwrap();
    for p in &spec.params {
        s.set_param(p.name, p.default);
    }
    let (_, preset) = spec.presets.iter().find(|(n, _)| *n == "piano").expect("a piano preset");
    for (k, v) in preset {
        s.set_param(k, *v);
    }
    s
}

fn run(s: &mut dyn Instrument, secs: f64) -> Vec<Frame> {
    let mut out = vec![[0.0; 2]; (secs * SR) as usize];
    for c in out.chunks_mut(64) {
        s.process(c);
    }
    out
}

fn rms(x: &[Frame]) -> f64 {
    (x.iter().map(|f| f[0] * f[0]).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

/// How bright a sound is: the share of its energy in the first difference (the high end).
fn brightness(x: &[Frame]) -> f64 {
    let d: f64 = x.windows(2).map(|w| (w[1][0] - w[0][0]).powi(2)).sum();
    let e: f64 = x.iter().map(|f| f[0] * f[0]).sum();
    d / e.max(1e-30)
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

/// One note held for `secs`, at velocity `vel`.
fn note(pitch: u8, vel: u8, secs: f64) -> Vec<Frame> {
    let mut s = piano();
    s.note_on(pitch, vel);
    run(&mut *s, secs)
}

fn window(x: &[Frame], from: f64, to: f64) -> &[Frame] {
    &x[(from * SR) as usize..(to * SR) as usize]
}

#[test]
fn it_is_in_the_preset_list_and_polyphonic() {
    let spec = devices::spec("synth").unwrap();
    let preset = &spec.presets.iter().find(|(n, _)| *n == "piano").unwrap().1;
    assert!(!preset.iter().any(|(k, v)| *k == "mono" && *v >= 0.5), "a piano is not mono");
    // a C major chord: every note sounds (energy at each fundamental)
    let mut s = piano();
    for p in [60u8, 64, 67] {
        s.note_on(p, 100);
    }
    let x = run(&mut *s, 0.5);
    let x = window(&x, 0.1, 0.5);
    for (p, hz) in [(60, 261.63), (64, 329.63), (67, 392.0)] {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, f) in x.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * hz * i as f64 / SR;
            re += f[0] * w.cos();
            im += f[0] * w.sin();
        }
        let level = db((re * re + im * im).sqrt() / x.len() as f64);
        assert!(level > -40.0, "note {p} sounds in the chord: {level:.1} dB");
    }
}

#[test]
fn a_held_note_darkens_and_dies_away() {
    let x = note(60, 100, 8.0);
    let (start, later) = (window(&x, 0.0, 0.1), window(&x, 2.0, 2.1));
    assert!(brightness(later) < brightness(start) * 0.5, "darker after 2 s: {:.4} vs {:.4}", brightness(later), brightness(start));
    let drop = db(rms(window(&x, 7.0, 8.0))) - db(rms(window(&x, 0.0, 0.2)));
    assert!(drop < -30.0, "a held C4 has died away by 8 s: {drop:.1} dB");
    assert!(drop > -90.0, "but rang for seconds, not a blip: {drop:.1} dB");
}

#[test]
fn higher_notes_die_away_sooner() {
    let fall = |p: u8| db(rms(window(&note(p, 100, 2.2), 2.0, 2.2))) - db(rms(window(&note(p, 100, 0.2), 0.0, 0.2)));
    let (low, mid, high) = (fall(36), fall(60), fall(84));
    assert!(low > mid + 3.0 && mid > high + 3.0, "after 2 s: C2 {low:.1} dB, C4 {mid:.1} dB, C6 {high:.1} dB");
}

#[test]
fn playing_harder_is_brighter_as_well_as_louder() {
    let soft = note(60, 30, 0.3);
    let hard = note(60, 120, 0.3);
    let (soft, hard) = (window(&soft, 0.0, 0.3), window(&hard, 0.0, 0.3));
    assert!(db(rms(hard)) - db(rms(soft)) > 6.0, "louder: {:.1} vs {:.1} dB", db(rms(hard)), db(rms(soft)));
    assert!(brightness(hard) > brightness(soft) * 1.5, "brighter: {:.4} vs {:.4}", brightness(hard), brightness(soft));
}

#[test]
fn letting_go_stops_the_note_quickly_like_a_damper() {
    let mut s = piano();
    s.note_on(60, 100);
    let held = run(&mut *s, 0.5);
    s.note_off(60);
    let after = run(&mut *s, 1.0);
    let fall = db(rms(window(&after, 0.9, 1.0))) - db(rms(window(&held, 0.4, 0.5)));
    assert!(fall < -40.0, "silent within a second of release: {fall:.1} dB");
}

#[test]
fn the_new_controls_leave_other_sounds_as_they_were() {
    // velocity to cutoff and key decay default to 0: a plain synth note is the same with them set to 0
    let spec = devices::spec("synth").unwrap();
    let make = |extra: &[(&str, f64)]| {
        let mut s = create_instrument("synth", SR, 1).unwrap();
        for p in &spec.params {
            s.set_param(p.name, p.default);
        }
        for (k, v) in extra {
            s.set_param(k, *v);
        }
        s.note_on(72, 64);
        run(&mut *s, 0.5)
    };
    assert_eq!(make(&[]), make(&[("vel_cutoff", 0.0), ("key_decay", 0.0)]));
    assert_ne!(make(&[]), make(&[("vel_cutoff", 24.0)]), "and they do something when set");
    assert_ne!(make(&[("sustain", 0.0)]), make(&[("sustain", 0.0), ("key_decay", 1.0)]));
}
