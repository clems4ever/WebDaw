//! Audio quality tests: these measure the engine rather than assert that code runs.

use daw::analyze;
use daw::commands::apply_command;
use daw::dsp::*;
use daw::model::Project;
use daw::render::{render, RenderOpts};
use serde_json::{json, Value};
use std::path::Path;

fn project(cmds: Value) -> Project {
    let mut p = Project::new("test");
    for c in cmds.as_array().unwrap() {
        apply_command(&mut p, c).unwrap_or_else(|e| panic!("{c}: {e}"));
    }
    p
}

fn opts(bars: i64, os: usize) -> RenderOpts {
    RenderOpts { from: 0, to: bars * 3840, tail: 0.5, oversample: os, sample_rate: None, tracks: vec![], dry_master: false }
}

fn song() -> Project {
    project(json!([
        {"cmd":"set_project","tempo":110},
        {"cmd":"add_track","name":"Drums","instrument":"drums","preset":"eighties"},
        {"cmd":"add_track","name":"Bass","preset":"saw_bass","volume_db":-6},
        {"cmd":"add_track","name":"Pad","preset":"analog_pad","volume_db":-10},
        {"cmd":"add_track","name":"Verb","kind":"bus"},
        {"cmd":"add_device","track":"verb","kind":"reverb","params":{"mix":1.0}},
        {"cmd":"set_send","track":"pad","target":"verb","gain_db":-8},
        {"cmd":"add_device","track":"pad","kind":"compressor","preset":"pump","sidechain":"drums"},
        {"cmd":"add_device","track":"bass","kind":"saturator","params":{"drive":9}},
        {"cmd":"add_device","track":"master","kind":"limiter","params":{"gain":6,"ceiling":-1}},
        {"cmd":"add_clip","track":"drums","start":"1.1.0","length":"2b","loop":"1b","pattern":{"kick":"x...x...x...x...","snare":"....x.......x...","hat":"x.x.x.x.x.x.x.x."}},
        {"cmd":"add_clip","track":"bass","start":"1.1.0","length":"2b","loop":"1b","pattern":{"step":"1/8","A1":"xxxxxxxx"}},
        {"cmd":"add_clip","track":"pad","start":"1.1.0","length":"2b","notes":"A3+C4+E4 1.1.0 2b"},
    ]))
}

#[test]
fn renders_are_deterministic() {
    let p = song();
    let a = render(&p, Path::new("."), &opts(2, 2));
    let b = render(&p, Path::new("."), &opts(2, 2));
    assert_eq!(a.frames.len(), b.frames.len());
    assert!(a.frames.iter().zip(b.frames.iter()).all(|(x, y)| x == y), "two renders of the same project differ");
    let st = analyze::analyze(&a.frames, a.sample_rate);
    assert!(!st.silent);
    assert!(a.frames.iter().all(|f| f[0].is_finite() && f[1].is_finite()));
}

#[test]
fn limiter_holds_the_ceiling() {
    let p = song();
    let r = render(&p, Path::new("."), &opts(2, 1));
    let peak = r.frames.iter().fold(0.0f64, |m, f| m.max(f[0].abs()).max(f[1].abs()));
    let ceiling = db_to_gain(-1.0);
    assert!(peak <= ceiling + 1e-9, "peak {peak} exceeds ceiling {ceiling}");
    // and it is actually working, not just quiet
    assert!(peak > ceiling * 0.8, "limiter never engaged (peak {peak})");
}

#[test]
fn note_starts_are_sample_accurate() {
    for (tempo, expect) in [(120.0, 24000usize), (123.0, 23415)] {
        let p = project(json!([
            {"cmd":"set_project","tempo":tempo},
            {"cmd":"add_track","name":"Drums","instrument":"drums"},
            {"cmd":"add_clip","track":"drums","start":"1.1.0","length":"1b","notes":"kick 1.2.0 1/16"},
        ]));
        let r = render(&p, Path::new("."), &opts(1, 1));
        let first = r.frames.iter().position(|f| f[0].abs() > 1e-9).expect("kick is audible");
        assert_eq!(first, expect, "kick at beat 2 of {tempo} BPM should start at sample {expect}");
    }
}

#[test]
fn latency_is_compensated() {
    // Two identical synth tracks. One passes through a saturator set fully dry, which still
    // delays its signal by the oversampler's latency. With compensation the mix must be
    // identical to the same project without the saturator.
    let base = json!([
        {"cmd":"add_track","name":"A","preset":"arp"},
        {"cmd":"add_track","name":"B","preset":"arp"},
        {"cmd":"add_clip","track":"a","start":"1.1.0","length":"1b","notes":"C3 1.1.0 1/4; E3 1.2.0 1/4; G3 1.3.0 1/4"},
        {"cmd":"add_clip","track":"b","start":"1.1.0","length":"1b","notes":"C3 1.1.0 1/4; E3 1.2.0 1/4; G3 1.3.0 1/4"},
    ]);
    let plain = project(base.clone());
    let mut with = project(base);
    apply_command(&mut with, &json!({"cmd":"add_device","track":"b","kind":"saturator","params":{"mix":0.0}})).unwrap();
    let a = render(&plain, Path::new("."), &opts(1, 1));
    let b = render(&with, Path::new("."), &opts(1, 1));
    let mut max_diff: f64 = 0.0;
    let mut peak: f64 = 0.0;
    for (x, y) in a.frames.iter().zip(b.frames.iter()) {
        max_diff = max_diff.max((x[0] - y[0]).abs());
        peak = peak.max(x[0].abs());
    }
    assert!(peak > 0.01);
    assert!(max_diff < 1e-9, "tracks are misaligned: residual {max_diff} against peak {peak}");
}

#[test]
fn halfband_round_trip_latency() {
    // a slow sine passes at unity gain, delayed by exactly `latency` samples
    let mut h = Halfband::new(63);
    let lat = h.latency();
    let sig = |i: usize| (i as f64 * 0.05).sin();
    // both channels at once: the right one carries the inverted signal
    let out: Vec<[f64; 2]> = (0..600).map(|i| { let up = h.up([sig(i), -sig(i)]); h.down(up) }).collect();
    let err = (200..600).map(|i| (out[i][0] - sig(i - lat)).abs().max((out[i][1] + sig(i - lat)).abs())).fold(0.0, f64::max);
    assert!(err < 1e-4, "round trip error {err}");
}

/// Ratio (dB) of the strongest non-harmonic component to the fundamental, below 20 kHz.
fn alias_level(frames: &[Frame], sr: f64, f0: f64) -> f64 {
    let size = 32768;
    let (power, bin) = analyze::spectrum(&frames[4096..150000], sr, size);
    let fund = power[(f0 / bin).round() as usize - 3..(f0 / bin).round() as usize + 4].iter().cloned().fold(0.0, f64::max);
    let mut worst: f64 = 0.0;
    for (i, p) in power.iter().enumerate() {
        let f = i as f64 * bin;
        if !(30.0..20000.0).contains(&f) {
            continue;
        }
        let harmonic = (f / f0).round();
        if (f - harmonic * f0).abs() < 10.0 * bin {
            continue;
        }
        worst = worst.max(*p);
    }
    10.0 * (worst / fund).log10()
}

#[test]
fn oscillator_aliasing_is_low() {
    // A raw sawtooth at C7 (2093 Hz) is a hard case: dozens of harmonics above Nyquist.
    let p = project(json!([
        {"cmd":"add_track","name":"Saw","params":{"filter_type":"off","sustain":1.0,"vel_sens":0.0}},
        {"cmd":"add_clip","track":"saw","start":"1.1.0","length":"2b","notes":"C7 1.1.0 2b"},
    ]));
    let f0 = midi_to_hz(96.0);
    let r1 = render(&p, Path::new("."), &opts(2, 1));
    let r2 = render(&p, Path::new("."), &opts(2, 2));
    let r4 = render(&p, Path::new("."), &opts(2, 4));
    let a1 = alias_level(&r1.frames, 48000.0, f0);
    let a2 = alias_level(&r2.frames, 48000.0, f0);
    let a4 = alias_level(&r4.frames, 48000.0, f0);
    println!("aliasing relative to fundamental, saw at C7: 1x {a1:.1} dB, 2x {a2:.1} dB, 4x {a4:.1} dB");
    assert!(a2 < a1, "oversampling should reduce aliasing");
    assert!(a1 < -55.0, "1x (live) aliasing too high: {a1:.1} dB");
    assert!(a2 < -70.0, "2x render aliasing too high: {a2:.1} dB");
}

#[test]
fn saturator_does_not_alias() {
    // Drive a 5 kHz sine hard: harmonics land at 15k, 25k, 35k... Without oversampling the
    // ones above Nyquist fold back as inharmonic tones.
    let p = project(json!([
        {"cmd":"add_track","name":"Sine","params":{"osc1_wave":"sine","filter_type":"off","sustain":1.0}},
        {"cmd":"add_device","track":"sine","kind":"saturator","params":{"drive":24}},
        {"cmd":"add_clip","track":"sine","start":"1.1.0","length":"2b","notes":"D#8 1.1.0 2b"},
    ]));
    let f0 = midi_to_hz(111.0);
    let r = render(&p, Path::new("."), &opts(2, 1));
    let a = alias_level(&r.frames, 48000.0, f0);
    println!("saturator aliasing at 24 dB drive on a {f0:.0} Hz sine: {a:.1} dB");
    assert!(a < -55.0, "saturator aliasing too high: {a:.1} dB");
}

#[test]
fn loudness_meter_matches_reference() {
    // EBU R128: a 1 kHz stereo sine at -20 dBFS peak reads about -20 LUFS... per BS.1770 a
    // 0 dBFS sine in both channels reads +0 LKFS minus nothing: -3.01 per channel, summed.
    let sr = 48000.0;
    let g = db_to_gain(-20.0);
    let frames: Vec<Frame> = (0..(sr as usize * 5)).map(|i| [(2.0 * std::f64::consts::PI * 997.0 * i as f64 / sr).sin() * g; 2]).collect();
    let (integrated, _, _) = analyze::lufs(&frames, sr);
    assert!((integrated - (-20.0)).abs() < 0.2, "expected about -20 LUFS, got {integrated}");
    let tp = analyze::true_peak(&frames);
    assert!((gain_to_db(tp) - (-20.0)).abs() < 0.1);
}

#[test]
fn sidechain_ducks_the_pad() {
    // Same pad and compressor keyed from the drum track; only the drum pattern differs.
    // The pad is rendered as a stem (drums soloed out), which must not disable the key.
    let build = |kick: &str| {
        project(json!([
            {"cmd":"add_track","name":"Drums","instrument":"drums"},
            {"cmd":"add_track","name":"Pad","preset":"analog_pad","params":{"attack":0.001}},
            {"cmd":"add_clip","track":"drums","start":"1.1.0","length":"2b","loop":"1b","pattern":{"kick":kick}},
            {"cmd":"add_clip","track":"pad","start":"1.1.0","length":"2b","notes":"A3+C4+E4 1.1.0 2b"},
            {"cmd":"add_device","track":"pad","kind":"compressor","preset":"pump","sidechain":"drums"},
        ]))
    };
    let stem = |p: &Project| {
        let mut o = opts(2, 1);
        o.tracks = vec!["pad".into()];
        let r = render(p, Path::new("."), &o);
        (r.frames.iter().map(|f| f[0] * f[0]).sum::<f64>() / r.frames.len() as f64).sqrt()
    };
    let keyed = stem(&build("x...x...x...x..."));
    let free = stem(&build("................"));
    println!("pad stem rms with kick key {keyed:.4}, without {free:.4}");
    assert!(keyed < free * 0.8, "sidechain did not duck: keyed {keyed}, unkeyed {free}");
}

#[test]
fn solo_and_stems_follow_routing() {
    let p = project(json!([
        {"cmd":"add_track","name":"Dry","preset":"arp"},
        {"cmd":"add_track","name":"Wet","preset":"arp"},
        {"cmd":"add_track","name":"Verb","kind":"bus"},
        {"cmd":"add_device","track":"verb","kind":"reverb","params":{"mix":1.0}},
        {"cmd":"set_send","track":"wet","target":"verb","gain_db":0},
        {"cmd":"add_clip","track":"dry","start":"1.1.0","length":"1b","notes":"C3 1.1.0 1/2"},
        {"cmd":"add_clip","track":"wet","start":"1.1.0","length":"1b","notes":"G4 1.3.0 1/2"},
    ]));
    let rms = |tracks: &[&str]| {
        let mut o = opts(1, 1);
        o.tracks = tracks.iter().map(|s| s.to_string()).collect();
        let r = render(&p, Path::new("."), &o);
        (r.frames.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum::<f64>() / r.frames.len() as f64).sqrt()
    };
    let (all, dry, wet, verb) = (rms(&[]), rms(&["dry"]), rms(&["wet"]), rms(&["verb"]));
    println!("rms all {all:.4} dry {dry:.4} wet {wet:.4} verb-bus {verb:.4}");
    assert!(dry > 0.001 && wet > dry * 0.5, "source stems are audible");
    // the bus stem is only the reverb return: quieter than the wet track's dry+wet stem, and not the whole mix
    assert!(verb > 0.0005 && verb < wet * 0.95 && verb < all * 0.9, "bus stem should contain only the reverb return");
    // stems of the two sources add up to the whole mix (no master effects here)
    let sum_stems = {
        let render_one = |t: &str| { let mut o = opts(1, 1); o.tracks = vec![t.into()]; render(&p, Path::new("."), &o).frames };
        let (a, b) = (render_one("dry"), render_one("wet"));
        let full = render(&p, Path::new("."), &opts(1, 1)).frames;
        full.iter().zip(a.iter().zip(b.iter())).map(|(f, (x, y))| (f[0] - x[0] - y[0]).abs()).fold(0.0, f64::max)
    };
    assert!(sum_stems < 1e-9, "stems do not sum to the mix: residual {sum_stems}");
}

fn sine_wav(dir: &Path, name: &str, hz: f64, secs: f64) {
    let sr = 48000u32;
    let frames: Vec<[f64; 2]> = (0..(secs * sr as f64) as usize).map(|i| [0.5 * (std::f64::consts::TAU * hz * i as f64 / sr as f64).sin(); 2]).collect();
    std::fs::create_dir_all(dir.join("audio")).unwrap();
    std::fs::write(dir.join("audio").join(name), daw::wav::encode(&frames, sr, daw::wav::BitDepth::F32, false)).unwrap();
}

fn cycles(frames: &[[f64; 2]]) -> usize {
    frames.windows(2).filter(|w| w[0][0] < 0.0 && w[1][0] >= 0.0).count()
}

fn rms(frames: &[[f64; 2]]) -> f64 {
    (frames.iter().map(|f| f[0] * f[0]).sum::<f64>() / frames.len() as f64).sqrt()
}

#[test]
fn time_stretch_keeps_pitch_and_level() {
    let sr = 48000.0;
    let input: Vec<[f64; 2]> = (0..96000).map(|i| [0.5 * (std::f64::consts::TAU * 440.0 * i as f64 / sr).sin(); 2]).collect();
    for ratio in [0.5, 0.8, 1.5, 2.0] {
        let out = time_stretch(&input, ratio, sr);
        assert_eq!(out.len(), (96000.0 * ratio) as usize);
        let mid = &out[out.len() / 4..out.len() / 4 + 24000];
        let c = cycles(mid);
        assert!((219..=221).contains(&c), "ratio {ratio}: {c} cycles in 0.5 s, expected 220");
        let db = 20.0 * (rms(mid) / rms(&input[24000..48000])).log10();
        assert!(db.abs() < 0.5, "ratio {ratio}: level changed by {db:.2} dB");
    }
    // a click train keeps its spacing scaled by the ratio: each click lands within 50 ms of
    // where it belongs (WSOLA can repeat a transient inside one window; it must not scatter them)
    let mut clicks = vec![[0.0f64; 2]; 96000];
    for k in 0..8 {
        for i in 0..200 {
            let env = (-(i as f64) / 30.0).exp();
            clicks[k * 12000 + i] = [env * (i as f64 * 0.9).sin(); 2];
        }
    }
    let out = time_stretch(&clicks, 2.0, sr);
    let energy = |a: usize, b: usize| out[a..b].iter().map(|f| f[0] * f[0]).sum::<f64>();
    let total = energy(0, out.len());
    let near: f64 = (0..8).map(|k| energy((k * 24000usize).saturating_sub(2400), k * 24000 + 2400)).sum();
    assert!(near / total > 0.9, "only {:.0}% of click energy is near the expected positions", 100.0 * near / total);
}

#[test]
fn audio_clips_stretch_split_and_mute() {
    let dir = std::env::temp_dir().join(format!("daw-audio-{}", std::process::id()));
    sine_wav(&dir, "tone.wav", 330.0, 1.0);
    let base = json!([
        {"cmd":"set_project","tempo":120},
        {"cmd":"add_track","name":"Vox","kind":"audio"},
        {"cmd":"add_audio_clip","track":"vox","path":"audio/tone.wav","start":"1.1.0","length":"1b","stretch":2.0},
    ]);
    let p = project(base.clone());
    let o = RenderOpts { from: 0, to: 3840, tail: 0.1, oversample: 1, sample_rate: None, tracks: vec![], dry_master: false };
    let r = render(&p, &dir, &o);
    // the 1 s file stretched 2x fills the 2 s bar at the original pitch
    let late = &r.frames[72000..96000 - 480];
    let c = cycles(late);
    let expect = (330.0 * late.len() as f64 / 48000.0) as usize;
    assert!(c.abs_diff(expect) <= 1, "stretched clip: {c} cycles, expected {expect}");
    assert!(rms(late) > 0.2, "stretched clip is silent in its second half");

    // splitting is inaudible: the two halves continue each other sample for sample
    let mut split = p.clone();
    let res = apply_command(&mut split, &json!({"cmd":"split_clip","clip":"vox/tone","at":"1.3.0"})).unwrap();
    let s = render(&split, &dir, &o);
    let diff = r.frames.iter().zip(&s.frames).fold(0.0f64, |m, (a, b)| m.max((a[0] - b[0]).abs()));
    assert!(diff < 1e-9, "split changed the audio by {diff}");
    // trimming the start to the same point gives the right half of the split
    let mut trimmed = p.clone();
    apply_command(&mut trimmed, &json!({"cmd":"trim_clip","clip":"vox/tone","start":"1.3.0"})).unwrap();
    let (tc, rc) = (trimmed.track("vox").unwrap().clips[0].clone(), split.track("vox").unwrap().clips[1].clone());
    assert_eq!((tc.start, tc.length, tc.audio.as_ref().unwrap().offset), (rc.start, rc.length, rc.audio.as_ref().unwrap().offset));
    // and the clip cannot be pulled back past the start of its file
    apply_command(&mut trimmed, &json!({"cmd":"trim_clip","clip":"vox/tone","start":"1.1.0"})).unwrap();
    apply_command(&mut trimmed, &json!({"cmd":"set_clip","clip":"vox/tone","start":"2.1.0"})).unwrap();
    let back = apply_command(&mut trimmed, &json!({"cmd":"trim_clip","clip":"vox/tone","start":"1.1.0"})).unwrap();
    let tc = trimmed.track("vox").unwrap().clips[0].clone();
    assert_eq!((tc.start, tc.audio.as_ref().unwrap().offset, back["start"].as_str()), (3840, 0.0, Some("2.1.0")));
    // muting the right half silences exactly that half
    apply_command(&mut split, &json!({"cmd":"set_clip","clip":res["right"],"muted":true})).unwrap();
    let m = render(&split, &dir, &o);
    assert!(rms(&m.frames[2000..46000]) > 0.2);
    assert!(peak_of(&m.frames[48000..]) < 1e-9, "muted half still sounds");

    // note clips: splitting a looped clip flattens it without changing the result
    let song = project(json!([
        {"cmd":"set_project","tempo":120},
        {"cmd":"add_track","name":"Bass","preset":"saw_bass"},
        {"cmd":"add_clip","track":"bass","start":"1.1.0","length":"2b","loop":"1b","pattern":{"step":"1/8","A1":"x.x.x.x."}},
    ]));
    let o2 = RenderOpts { to: 7680, ..o.clone() };
    let a = render(&song, Path::new("."), &o2);
    let mut cut = song.clone();
    apply_command(&mut cut, &json!({"cmd":"split_clip","clip":"bass/clip","at":"2.1.0"})).unwrap();
    assert_eq!(cut.track("bass").unwrap().clips.len(), 2);
    let b = render(&cut, Path::new("."), &o2);
    assert!(a.frames.iter().zip(&b.frames).all(|(x, y)| x == y), "splitting a looped note clip changed the render");
    let _ = std::fs::remove_dir_all(&dir);
}

fn peak_of(frames: &[[f64; 2]]) -> f64 {
    frames.iter().fold(0.0f64, |m, f| m.max(f[0].abs()).max(f[1].abs()))
}

#[test]
fn paste_clip_restores_a_removed_clip() {
    let mut p = project(json!([
        {"cmd":"add_track","name":"Bass","preset":"saw_bass"},
        {"cmd":"add_track","name":"Vox","kind":"audio"},
        {"cmd":"add_clip","track":"bass","start":"1.1.0","length":"2b","loop":"1b","pattern":{"step":"1/8","A1":"x.x.x.x."}},
    ]));
    let src = p.track("bass").unwrap().clips[0].clone();
    let data = serde_json::to_value(&src).unwrap();
    apply_command(&mut p, &json!({"cmd":"remove_clip","clip":src.id})).unwrap();
    let res = apply_command(&mut p, &json!({"cmd":"paste_clip","track":"bass","start":"3.1.0","data":data})).unwrap();
    let got = p.track("bass").unwrap().clips[0].clone();
    assert_eq!(res["clip"], got.id);
    assert_eq!(got.start, 2 * 3840);
    assert_eq!((got.length, got.loop_length, &got.notes), (src.length, src.loop_length, &src.notes));
    // pasting twice gives a second clip with its own id; a note clip does not go on an audio track
    apply_command(&mut p, &json!({"cmd":"paste_clip","track":"bass","start":"5.1.0","data":data})).unwrap();
    let ids: Vec<_> = p.track("bass").unwrap().clips.iter().map(|c| c.id.clone()).collect();
    assert!(ids.len() == 2 && ids[0] != ids[1], "{ids:?}");
    assert!(apply_command(&mut p, &json!({"cmd":"paste_clip","track":"vox","start":"1.1.0","data":data})).is_err());
    assert!(apply_command(&mut p, &json!({"cmd":"paste_clip","track":"bass","start":"1.1.0","data":{"name":"x","length":0}})).is_err());
}

#[test]
fn trim_clip_moves_the_left_edge_only() {
    let song = project(json!([
        {"cmd":"set_project","tempo":120},
        {"cmd":"add_track","name":"Bass","preset":"saw_bass"},
        {"cmd":"add_clip","track":"bass","start":"1.1.0","length":"2b","loop":"1b","pattern":{"step":"1/8","A1":"x.x.x.x."}},
    ]));
    let o = opts(2, 1);
    let mut cut = song.clone();
    apply_command(&mut cut, &json!({"cmd":"trim_clip","clip":"bass/clip","start":"2.1.0"})).unwrap();
    let c = cut.track("bass").unwrap().clips[0].clone();
    assert_eq!((c.start, c.length, c.loop_length, c.notes.len()), (3840, 3840, None, 4));
    // what was cut is silent (bar 2 starts at 2 s), what is left still plays
    let b = render(&cut, Path::new("."), &o);
    assert!(peak_of(&b.frames[..96000 - 4800]) < 1e-9, "the trimmed part still sounds");
    assert!(rms(&b.frames[96000..192000]) > 0.01);
    // pulling the edge back out moves the notes with the timeline, not with the edge
    apply_command(&mut cut, &json!({"cmd":"trim_clip","clip":"bass/clip","start":"1.1.0"})).unwrap();
    let c = cut.track("bass").unwrap().clips[0].clone();
    assert_eq!((c.start, c.length, c.notes[0].start), (0, 7680, 3840));
    assert!(apply_command(&mut cut, &json!({"cmd":"trim_clip","clip":"bass/clip","start":"3.1.0"})).is_err());
}

#[test]
fn sampler_maps_keys_velocity_layers_and_round_robin() {
    use daw::commands::{folder_zones, parse_sample_name};
    assert_eq!(parse_sample_name("samples/FMPiano_C3_vl2.wav"), (Some(48), Some(2)));
    assert_eq!(parse_sample_name("chimes_A#3_ff_rr1.wav"), (Some(58), Some(6)));
    assert_eq!(parse_sample_name("clap-solo.wav"), (None, None));

    // each file holds a different marker frequency so the render shows which one played
    let dir = std::env::temp_dir().join(format!("daw-sampler-{}", std::process::id()));
    for (name, hz) in [("tone_A2_vl1.wav", 500.0), ("tone_A3_vl1.wav", 700.0), ("tone_A2_vl2.wav", 900.0), ("tone_A3_vl2.wav", 1100.0)] {
        sine_wav(&dir, name, hz, 1.0);
    }
    let paths = folder_zones(&dir, "audio", Some("tone")).unwrap();
    assert_eq!(paths.len(), 4);
    let play = |zones: Value, note: &str, vel: u32, count: usize| {
        let notes: Vec<String> = (0..count).map(|i| format!("{note} 1.{}.0 1/8 v{vel}", i + 1)).collect();
        let p = project(json!([
            {"cmd":"set_project","tempo":120},
            {"cmd":"add_track","name":"Keys","instrument":"sampler","zones":zones},
            {"cmd":"add_clip","track":"keys","start":"1.1.0","length":"1b","notes":notes.join("; ")},
        ]));
        let o = RenderOpts { from: 0, to: 3840, tail: 0.1, oversample: 1, sample_rate: None, tracks: vec![], dry_master: false };
        (render(&p, &dir, &o), p)
    };
    // frequency of the note that starts at beat `b` (0-based), from zero crossings over 200 ms
    let freq = |r: &daw::render::Rendered, b: usize| cycles(&r.frames[b * 24000 + 480..b * 24000 + 480 + 9600]) as f64 * 5.0;
    let near = |got: f64, want: f64| (got - want).abs() <= 10.0;

    let (r, p) = play(json!(paths), "A2", 40, 1);
    let z = &p.track("keys").unwrap().instrument.as_ref().unwrap().zones;
    // A2 = 45 and A3 = 57 split at 51; two layers split velocity at 63/64
    assert_eq!(z.iter().map(|z| (z.root, z.lo, z.hi, z.vel_lo, z.vel_hi)).collect::<Vec<_>>(), vec![(45, 0, 51, 1, 63), (45, 0, 51, 64, 127), (57, 52, 127, 1, 63), (57, 52, 127, 64, 127)]);
    assert!(near(freq(&r, 0), 500.0), "soft A2 should play the soft A2 file, got {} Hz", freq(&r, 0));
    let (r, _) = play(json!(paths), "A2", 110, 1);
    assert!(near(freq(&r, 0), 900.0), "loud A2 should play the loud A2 file, got {} Hz", freq(&r, 0));
    let (r, _) = play(json!(paths), "A3", 110, 1);
    assert!(near(freq(&r, 0), 1100.0), "loud A3 should play the loud A3 file, got {} Hz", freq(&r, 0));
    // C4 is in the A3 zone, three semitones above its root
    let (r, _) = play(json!(paths), "C4", 40, 1);
    let want = 700.0 * 2f64.powf(3.0 / 12.0);
    assert!(near(freq(&r, 0), want), "C4 should be the A3 file pitched up, got {} Hz, expected {want:.0}", freq(&r, 0));

    // two zones on the same key and velocity alternate
    let rr = json!([{"path":"audio/tone_A2_vl1.wav","lo":"A2","hi":"A2","vel_lo":1,"vel_hi":127}, {"path":"audio/tone_A3_vl1.wav","root":"A2","lo":"A2","hi":"A2","vel_lo":1,"vel_hi":127}]);
    let (r, _) = play(rr, "A2", 100, 4);
    let seq: Vec<f64> = (0..4).map(|b| freq(&r, b)).collect();
    assert!(near(seq[0], 500.0) && near(seq[1], 700.0) && near(seq[2], 500.0) && near(seq[3], 700.0), "round robin order was {seq:?}");

    // the single-sample mode still works, and bad zones are rejected with a reason
    let mut p = project(json!([{"cmd":"add_track","name":"One","instrument":"sampler","sample":"audio/tone_A2_vl1.wav"}]));
    let err = apply_command(&mut p, &json!({"cmd":"set_device","device":"one/sampler","zones":[{"path":"audio/x.wav","low":"C2"}]})).unwrap_err();
    assert!(err.contains("no field \"low\""), "{err}");
    let err = apply_command(&mut p, &json!({"cmd":"set_device","device":"one/sampler","zones":[{"path":"audio/x.wav","lo":"C4","hi":"C2"}]})).unwrap_err();
    assert!(err.contains("empty range"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
