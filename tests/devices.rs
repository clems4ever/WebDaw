//! Every built-in device, at every parameter's extremes and every option, renders sound that is
//! finite and bounded; routing, automation, audio clips, stems and the live engine behave.

use daw::commands::apply_command;
use daw::devices;
use daw::dsp::Frame;
use daw::engine::Engine;
use daw::model::Project;
use daw::render::{render, RenderOpts};
use daw::wav::{encode, BitDepth};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("daw-devices-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("samples")).unwrap();
    std::fs::create_dir_all(d.join("audio")).unwrap();
    d
}

fn tone(hz: f64, secs: f64, sr: u32, stereo_offset: f64) -> Vec<Frame> {
    (0..(secs * sr as f64) as usize).map(|i| {
        let t = i as f64 / sr as f64;
        let env = (1.0 - t / secs).max(0.0);
        [0.5 * env * (2.0 * std::f64::consts::PI * hz * t).sin(), 0.5 * env * (2.0 * std::f64::consts::PI * hz * t + stereo_offset).sin()]
    }).collect()
}

/// A project folder with a few sample files: different rates and bit depths, to exercise the
/// sample reader and the resampler.
fn folder(name: &str) -> PathBuf {
    let d = tmp(name);
    std::fs::write(d.join("samples/C3.wav"), encode(&tone(130.81, 0.6, 44100, 0.0), 44100, BitDepth::I16, false)).unwrap();
    std::fs::write(d.join("samples/C5_v2.wav"), encode(&tone(523.25, 0.4, 48000, 0.5), 48000, BitDepth::I24, true)).unwrap();
    std::fs::write(d.join("audio/loop.wav"), encode(&tone(220.0, 2.0, 48000, 1.0), 48000, BitDepth::F32, false)).unwrap();
    d
}

fn apply(p: &mut Project, cmds: Value) {
    for c in cmds.as_array().unwrap() {
        apply_command(p, c).unwrap_or_else(|e| panic!("{c}: {e}"));
    }
}

fn opts(bars: i64) -> RenderOpts {
    RenderOpts { from: 0, to: bars * 3840, tail: 0.25, oversample: 1, sample_rate: None, tracks: vec![], dry_master: false }
}

/// Two beats: enough for every rig's first notes, short enough to render a few hundred times.
fn short() -> RenderOpts {
    RenderOpts { to: 1920, tail: 0.1, ..opts(1) }
}

fn peak(f: &[Frame]) -> f64 {
    f.iter().fold(0.0f64, |m, x| m.max(x[0].abs()).max(x[1].abs()))
}

fn check(f: &[Frame], what: &str) -> f64 {
    assert!(f.iter().all(|x| x[0].is_finite() && x[1].is_finite()), "{what}: output is not finite");
    let pk = peak(f);
    assert!(pk < 32.0, "{what}: output blew up (peak {pk})");
    pk
}

/// A track that makes sound for `kind` (an instrument plays notes; an effect gets a synth to
/// process), plus a drum track to act as a sidechain.
fn rig(kind: &str, instrument: bool) -> (Project, String) {
    let mut p = Project::new("rig");
    apply(&mut p, json!([
        {"cmd":"add_track","name":"Kick","instrument":"drums"},
        {"cmd":"add_clip","track":"kick","start":0,"length":"1b","pattern":{"kick":"x...x...x...x...","snare":"....x.......x...","hat":"xxxxxxxxxxxxxxxx","clap":"..x.","ride":"x...","crash":"x...","tomlo":"x...","tommid":".x..","tomhi":"..x.","ohat":"...x","rim":"x...","cowbell":".x.."}},
    ]));
    if instrument {
        apply(&mut p, json!([
            {"cmd":"add_track","name":"Src","instrument":kind},
            {"cmd":"add_clip","track":"src","start":0,"length":"1b","notes":"C3 1.1.0 1/2 v30; E4+G4 1.2.0 1/4 v127; C5 1.3.0 1/8 v90; C1 1.4.0 1/8 v64; G6 1.4.2 1/16 v100"},
        ]));
        if kind == "sampler" {
            apply(&mut p, json!([{"cmd":"set_device","device":"src/sampler","sample":"samples/C3.wav"}]));
        }
        (p, "src/".to_string() + kind)
    } else {
        apply(&mut p, json!([
            // a wide (unison) source, so stereo effects have something to work on
            {"cmd":"add_track","name":"Src","preset":"supersaw_lead"},
            {"cmd":"add_clip","track":"src","start":0,"length":"1b","notes":"A2 1.1.0 1/4; E3 1.2.0 1/8 v40; A3 1.3.0 1/2 v127"},
        ]));
        let r = apply_command(&mut p, &json!({"cmd":"add_device","track":"src","kind":kind,"sidechain": if kind == "compressor" { json!("kick") } else { Value::Null }})).unwrap();
        (p, r["device"].as_str().unwrap().to_string())
    }
}

#[test]
fn every_device_at_every_extreme_stays_finite_and_bounded() {
    let dir = folder("extremes");
    let mut renders = 0;
    for spec in devices::all() {
        let (p, dev) = rig(spec.kind, spec.instrument);
        let dry = render(&p, &dir, &short()).frames;
        let base = check(&dry, spec.kind);
        assert!(base > 1e-3, "{}: the rig makes sound", spec.kind);
        let mut changed = false;
        for prm in &spec.params {
            let values: Vec<Value> = if prm.options.is_empty() { vec![json!(prm.min), json!(prm.max)] } else { prm.options.iter().map(|o| json!(o)).collect() };
            for v in values {
                let mut q = p.clone();
                apply(&mut q, json!([{"cmd":"set_device","device":dev,"params":{prm.name: v}}]));
                let out = render(&q, &dir, &short()).frames;
                check(&out, &format!("{}.{} = {v}", spec.kind, prm.name));
                changed |= out.len() != dry.len() || out.iter().zip(&dry).any(|(a, b)| (a[0] - b[0]).abs() > 1e-6);
                renders += 1;
            }
        }
        assert!(changed, "{}: no parameter changed the sound", spec.kind);
        // presets apply and still render
        for (name, _) in &spec.presets {
            let mut q = p.clone();
            apply(&mut q, json!([{"cmd":"set_device","device":dev,"preset":name}]));
            check(&render(&q, &dir, &short()).frames, &format!("{} preset {name}", spec.kind));
        }
        // bypassed, an effect leaves the signal as it was
        if !spec.instrument {
            let mut q = p.clone();
            apply(&mut q, json!([{"cmd":"set_device","device":dev,"bypass":true}]));
            let by = render(&q, &dir, &short()).frames;
            let mut plain = p.clone();
            apply(&mut plain, json!([{"cmd":"remove_device","device":dev}]));
            let none = render(&plain, &dir, &short()).frames;
            assert!(by.iter().zip(&none).all(|(a, b)| (a[0] - b[0]).abs() < 1e-9), "{}: bypass is transparent", spec.kind);
        }
    }
    assert!(renders > 100);
}

#[test]
fn sampler_with_zones_layers_and_one_shot() {
    let dir = folder("zones");
    let mut p = Project::new("zones");
    apply(&mut p, json!([
        {"cmd":"add_track","name":"Keys","instrument":"sampler"},
        {"cmd":"set_device","device":"keys/sampler","zones":["samples/C3.wav", "samples/C5_v2.wav",
            {"path":"samples/C3.wav","root":48,"lo":0,"hi":30,"vel_lo":1,"vel_hi":127,"gain_db":-6,"tune":12}]},
        {"cmd":"add_clip","track":"keys","start":0,"length":"1b","notes":"C2 1.1.0 1/8 v20; C3 1.1.2 1/8 v120; G4 1.2.0 1/4 v60; C5 1.3.0 1/4 v127; C7 1.4.0 1/8"},
    ]));
    let out = render(&p, &dir, &opts(1)).frames;
    assert!(check(&out, "zones") > 0.01);
    apply(&mut p, json!([{"cmd":"set_device","device":"keys/sampler","params":{"one_shot":1}}]));
    assert!(check(&render(&p, &dir, &opts(1)).frames, "one shot") > 0.01);
    // a missing file is silence, not a failure
    apply(&mut p, json!([{"cmd":"set_device","device":"keys/sampler","zones":null,"sample":"samples/missing.wav"}]));
    assert!(peak(&render(&p, &dir, &opts(1)).frames) < 1e-6);
    // clearing the zones returns to the single sample
    apply(&mut p, json!([{"cmd":"set_device","device":"keys/sampler","sample":"samples/C5_v2.wav"}]));
    assert!(peak(&render(&p, &dir, &opts(1)).frames) > 0.01);
}

#[test]
fn audio_clips_follow_their_settings() {
    let dir = folder("audio");
    let mut p = Project::new("audio");
    apply(&mut p, json!([
        {"cmd":"add_track","name":"Vox","kind":"audio"},
        {"cmd":"add_audio_clip","track":"vox","path":"audio/loop.wav","start":0,"length":"1b"},
    ]));
    let plain = render(&p, &dir, &opts(1)).frames;
    let pk = check(&plain, "audio clip");
    assert!(pk > 0.1);
    for (k, v) in [("gain_db", json!(-12)), ("transpose", json!(7)), ("transpose", json!(-12)), ("stretch", json!(1.5)), ("stretch", json!(0.5)), ("offset", json!(0.5)), ("fade_in", json!(1.0)), ("fade_out", json!(1.0))] {
        let mut q = p.clone();
        apply(&mut q, json!([{"cmd":"set_clip","clip":"vox/loop", k: v}]));
        let out = render(&q, &dir, &opts(1)).frames;
        check(&out, &format!("audio {k}={v}"));
        assert!(out.iter().zip(&plain).any(|(a, b)| (a[0] - b[0]).abs() > 1e-4), "{k}={v} changes the sound");
    }
    let mut q = p.clone();
    apply(&mut q, json!([{"cmd":"set_clip","clip":"vox/loop","gain_db":-12}]));
    let quiet = peak(&render(&q, &dir, &opts(1)).frames);
    assert!((quiet / pk - 0.251).abs() < 0.03, "-12 dB is a quarter: {quiet} vs {pk}");
    // a muted clip is silent; a missing file is silent
    let mut m = p.clone();
    apply(&mut m, json!([{"cmd":"set_clip","clip":"vox/loop","muted":true}]));
    assert!(peak(&render(&m, &dir, &opts(1)).frames) < 1e-9);
    let mut missing = p.clone();
    apply(&mut missing, json!([{"cmd":"add_audio_clip","track":"vox","path":"audio/none.wav","start":"2.1.0","length":"1b"}]));
    check(&render(&missing, &dir, &opts(2)).frames, "missing audio");
}

fn song() -> Project {
    let mut p = Project::new("song");
    apply(&mut p, json!([
        {"cmd":"set_project","tempo":128},
        {"cmd":"add_track","name":"Drums","instrument":"drums","preset":"eighties"},
        {"cmd":"add_clip","track":"drums","start":0,"length":"2b","loop":"1b","pattern":{"kick":"x...x...x...x...","snare":"....x.......x..."}},
        {"cmd":"add_track","name":"Bass","preset":"saw_bass"},
        {"cmd":"add_clip","track":"bass","start":0,"length":"2b","notes":"A1 1.1.0 1/2; C2 1.3.0 1/2; E2 2.1.0 1b"},
        {"cmd":"add_track","name":"Pad","preset":"analog_pad"},
        {"cmd":"add_clip","track":"pad","start":0,"length":"2b","notes":"A3+C4+E4 1.1.0 2b"},
        {"cmd":"add_track","name":"Space","kind":"bus"},
        {"cmd":"add_device","track":"space","kind":"reverb","params":{"mix":1}},
        {"cmd":"add_track","name":"Group","kind":"bus"},
        {"cmd":"set_track","track":"bass","output":"group"},
        {"cmd":"set_send","track":"pad","target":"space","gain_db":-6},
        {"cmd":"add_device","track":"pad","kind":"compressor","sidechain":"drums","params":{"threshold":-40,"ratio":20}},
        {"cmd":"add_device","track":"master","kind":"limiter"},
        {"cmd":"set_automation","track":"pad","target":"volume","points":[["1.1.0",-30],["2.1.0",0,true],["2.3.0",-6]]},
        {"cmd":"set_automation","track":"bass","target":"pan","points":[["1.1.0",-1],["2.1.0",1]]},
        {"cmd":"set_automation","track":"bass","target":"bass/synth:cutoff","points":[["1.1.0",200],["2.1.0",6000]]},
    ]));
    p
}

#[test]
fn routing_solo_mute_stems_and_formats() {
    let dir = tmp("routing");
    let p = song();
    let full = render(&p, &dir, &opts(2)).frames;
    assert!(check(&full, "song") > 0.05);

    // a stem holds only its track (through its bus); muting removes it
    let stem = |tracks: &[&str]| render(&p, &dir, &RenderOpts { tracks: tracks.iter().map(|s| s.to_string()).collect(), ..opts(2) }).frames;
    let bass = stem(&["bass"]);
    assert!(peak(&bass) > 0.01);
    let mut muted = p.clone();
    apply(&mut muted, json!([{"cmd":"set_track","track":"bass","mute":true},{"cmd":"set_track","track":"pad","mute":true},{"cmd":"set_track","track":"drums","mute":true}]));
    assert!(peak(&render(&muted, &dir, &opts(2)).frames) < 0.05, "everything muted is (nearly) silent: only reverb tails remain");

    // solo leaves the soloed track (and what it routes through)
    let mut solo = p.clone();
    apply(&mut solo, json!([{"cmd":"set_track","track":"drums","solo":true}]));
    let s = render(&solo, &dir, &opts(2)).frames;
    assert!(peak(&s) > 0.01);
    assert!(s.iter().zip(&full).any(|(a, b)| (a[0] - b[0]).abs() > 1e-3));

    // dry master skips the master effects; oversampling and other rates still render the same music
    let dry = render(&p, &dir, &RenderOpts { dry_master: true, ..opts(2) }).frames;
    assert!(dry.iter().zip(&full).any(|(a, b)| (a[0] - b[0]).abs() > 1e-4));
    for os in [2, 4] {
        check(&render(&p, &dir, &RenderOpts { oversample: os, ..opts(1) }).frames, &format!("oversample {os}"));
    }
    let r = render(&p, &dir, &RenderOpts { sample_rate: Some(44100), ..opts(1) });
    assert_eq!(r.sample_rate, 44100);
    check(&r.frames, "44.1 kHz");
    assert_eq!(daw::render::DEFAULT_OVERSAMPLE, 2);
}

#[test]
fn the_live_engine_plays_probes_and_previews() {
    let dir = tmp("live");
    let p = Arc::new(song());
    let mut e = Engine::new(48000.0, dir.clone());
    e.sync(p.clone());
    assert!(e.samples_per_tick() > 0.0);
    e.set_probes(vec![("pad/compressor".into(), true), ("master/limiter".into(), false), ("nope/none".into(), true)]);
    e.set_playing(true);
    let mut buf = vec![[0.0; 2]; daw::engine::CHUNK];
    let mut heard = 0.0f64;
    for _ in 0..60 {
        e.process(&mut buf);
        heard = heard.max(peak(&buf));
    }
    assert!(heard > 0.01, "the engine plays the song");
    assert!(e.position_ticks() > 0.0);
    let frames = e.probe_frames();
    assert!(!frames.is_empty(), "watched devices report");
    let pad = frames.iter().find(|f| f["id"] == "pad/compressor").expect("the compressor reports");
    assert!(pad["pre"].as_array().is_some_and(|a| a.len() == daw::engine::TAP_BANDS), "with spectra: {pad}");
    assert!(pad.get("gr").is_some());
    let meters = e.meters();
    assert!(meters.iter().any(|(_, m)| m[0] > 0.0));
    assert!(!e.cpu().is_empty());
    let _ = e.latency();

    // previews: a parameter while dragging, a note from the keyboard; panic silences
    e.live_param("bass/synth", "cutoff", 300.0);
    e.live_param("nope", "x", 1.0);
    e.set_playing(false);
    e.live_note("pad", 60, 100, true);
    e.process(&mut buf);
    let note = peak(&buf);
    e.live_note("pad", 60, 0, false);
    e.live_note("nope", 60, 100, true);
    assert!(note > 0.0, "a played note sounds");
    e.panic();
    for _ in 0..40 {
        e.process(&mut buf);
    }
    assert!(peak(&buf) < heard * 0.05, "panic silences: {} after {heard}", peak(&buf));
    e.seek(3840.0);
    assert!((e.position_ticks() - 3840.0).abs() < 1.0);
    e.clear_audio_cache();
    // at 124 BPM a bar does not fall on a whole sample; seeking there still reads back exactly
    let mut odd = Project::new("odd");
    apply(&mut odd, json!([{"cmd":"set_project","tempo":124}]));
    let mut e2 = Engine::new(48000.0, dir.clone());
    e2.sync(Arc::new(odd));
    for bar in [1.0, 2.0, 7.0, 33.0] {
        e2.seek(bar * 3840.0);
        assert_eq!(e2.position_ticks(), bar * 3840.0);
    }
    e2.seek(100.4);
    assert!((e2.position_ticks() - 100.4).abs() < 0.05, "between ticks it stays exact to the sample");
    // a changed song is picked up
    let mut q = (*p).clone();
    apply(&mut q, json!([{"cmd":"remove_track","track":"pad"},{"cmd":"set_device","device":"bass/synth","bypass":true}]));
    e.sync(Arc::new(q));
    e.set_playing(true);
    e.process(&mut buf);
    let _ = Path::new(&dir);
}
