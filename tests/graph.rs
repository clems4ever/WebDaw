use daw::{
    commands::apply_command,
    engine::Engine,
    model::Project,
    render::{render, RenderOpts},
    store::Store,
};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("daw-graph-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Store::open(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn apply(p: &mut Project, cmd: Value) {
    apply_command(p, &cmd).unwrap();
}
const PATCH: &str = "out = .2 * (branch + other)\nbranch = lp(seed, 600 + 2000 * m1, .7)\nseed = osc(hz)\nother = .1 * tri(2 * hz)";
fn project() -> Project {
    let mut p = Project::new("graph");
    p.sample_rate = 24000;
    p.length = 960;
    apply(&mut p, json!({"cmd":"add_track","name":"Dawn","instrument":"graph","code":PATCH}));
    apply(&mut p, json!({"cmd":"add_clip","track":"dawn","start":0,"length":1,"notes":[["C4",0,0.6,93],["E4",0.2,0.71,106]]}));
    p
}
fn options(p: &Project) -> RenderOpts {
    RenderOpts { tail: 0.31, oversample: 1, ..RenderOpts::full(p) }
}
fn cold(p: &Project, o: &RenderOpts) -> Vec<[f64; 2]> {
    render(p, Path::new("/no-saved-session"), o).frames
}

fn sample_file(dir: &Path, name: &str, value: f64) {
    // Asymmetric channels make the mono read observable. A pulse has an unambiguous end.
    let mut frames = vec![[0., 0.]; 2048];
    frames[..600].fill([value, value * 0.5]);
    fs::write(dir.join(name), daw::wav::encode(&frames, 24000, daw::wav::BitDepth::F32, false)).unwrap();
}

#[test]
fn take_playheads_follow_key_and_rate_and_stop_at_eof() {
    let tmp = Scratch::new("take-rate");
    sample_file(&tmp.0, "take.wav", 0.5);
    let mut p = project();
    p.tracks[0].clips[0].notes.truncate(1);
    let dev = "dawn/graph";
    apply(&mut p, json!({"cmd":"set_device","device":dev,"code":"out = take(1)","sample":"take.wav","params":{"attack":0}}));
    let o = options(&p);
    let once = render(&p, &tmp.0, &o).frames;
    assert!(once[400][0] > 0.1 && once[704][0] == 0.);
    p.tracks[0].clips[0].notes[0].pitch = 72;
    let fast = render(&p, &tmp.0, &o).frames;
    assert_eq!(fast[180], once[180]);
    assert_eq!(fast[400], [0., 0.]);
    apply(&mut p, json!({"cmd":"set_device","device":dev,"code":"out = take(.5) - take(1)"}));
    let both = render(&p, &tmp.0, &o).frames;
    assert_eq!(both[180], [0., 0.]);
    assert_eq!(both[400], once[400]);
    assert_eq!(both[704], [0., 0.]);
    assert!(apply_command(&mut p, &json!({"cmd":"add_device","kind":"graph_fx","track":"dawn","code":"out=take(1)"})).is_err());
}

#[test]
fn take_zones_follow_velocity_round_robin_and_replacement() {
    let tmp = Scratch::new("take-map");
    sample_file(&tmp.0, "a.wav", 0.5);
    sample_file(&tmp.0, "b.wav", -0.5);
    sample_file(&tmp.0, "c.wav", 0.125);
    let mut p = project();
    p.tracks[0].clips.clear();
    p.tempo = 120.;
    apply(
        &mut p,
        json!({"cmd":"add_clip","track":"dawn","start":0,"length":1,"notes":[[60,0,0.1,100],[60,0.25,0.1,100],[60,0.5,0.1,60],[60,0.75,0.1,100]]}),
    );
    apply(
        &mut p,
        json!({"cmd":"set_device","device":"dawn/graph","code":"out=take(1)","params":{"attack":0},"zones":[
            {"path":"a.wav","root":60,"vel_lo":80},{"path":"b.wav","root":60,"vel_lo":80},
            {"path":"c.wav","root":60,"vel_hi":79}
        ]}),
    );
    let o = options(&p);
    let x = render(&p, &tmp.0, &o).frames;
    assert!(x[200][0] > 0.1 && x[3200][0] < -0.1);
    assert!(x[6200][0] > 0. && x[6200][0] < 0.05 && x[9200][0] < -0.1);
    assert_eq!(render(&p, &tmp.0, &o).frames, x);
    p.tracks[0].instrument.as_mut().unwrap().zones[0].gain_db = -6.;
    let y = render(&p, &tmp.0, &o);
    assert!((y.frames[200][0] / x[200][0] - 0.5012).abs() < 0.001);
    assert_eq!(y.frames[3200], x[3200]);
}

#[test]
fn changed_take_bytes_invalidate_only_readers_including_fx() {
    let tmp = Scratch::new("take-pcm");
    let mut p = project();
    apply(&mut p, json!({"cmd":"set_device","device":"dawn/graph","code":"a=take(1)\nb=osc(hz)*.11\nout=a+b","zones":["test.wav"]}));
    apply(&mut p, json!({"cmd":"add_device","track":"dawn","kind":"graph_fx","code":"out=tanh(input)"}));
    let o = options(&p);
    let missing = render(&p, &tmp.0, &o);
    sample_file(&tmp.0, "test.wav", 0.5);
    let a = render(&p, &tmp.0, &o);
    assert_ne!(a.frames, missing.frames);
    let warm = render(&p, &tmp.0, &o);
    assert_eq!(warm.frames, a.frames);
    sample_file(&tmp.0, "test.wav", -0.5);
    let file = fs::File::options().write(true).open(tmp.0.join("test.wav")).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(123)).unwrap();
    let b = render(&p, &tmp.0, &o);
    assert_ne!(a.frames, b.frames);
    assert_eq!(render(&p, &tmp.0, &o).frames, b.frames);
}

#[test]
fn invalid_programs_are_atomic_and_undoable() {
    let temp = Scratch::new("commands");
    let mut s = Store::open(&temp.0).unwrap();
    s.apply(&[json!({"cmd":"add_track","name":"Glass","instrument":"graph"})], "me", "add", false, None).unwrap();
    let old = s.project.clone();
    for code in [
        "no_out = 1",
        "out = other",
        "out = out",
        "a=b\nb=a\nout=1",
        "out=1\nout=2",
        "hz=1\nout=hz",
        "out=osc(2,2)",
        "out=input",
        "out=sin(λ)",
        "out=()",
        "out=1;",
        "out=system(2)",
    ] {
        let err = s
            .apply(
                &[json!({"cmd":"set_track","track":"glass","mute":true}), json!({"cmd":"set_device","device":"glass/graph","code":code})],
                "me",
                "bad",
                false,
                None,
            )
            .unwrap_err();
        assert_eq!(err.index, 1, "{code}");
        assert_eq!(*s.project, *old);
    }
    let edit = json!({"cmd":"set_device","device":"glass/graph","code":PATCH});
    s.apply(&[edit], "me", "edit", false, None).unwrap();
    assert_eq!(Store::open(&temp.0).unwrap().project.find_device("glass/graph").unwrap().1.code.as_deref(), Some(PATCH));
    s.undo("me", false).unwrap();
    assert_eq!(s.project.tracks, old.tracks);
    s.redo("me").unwrap();
    assert_eq!(s.project.find_device("glass/graph").unwrap().1.code.as_deref(), Some(PATCH));
}

#[test]
fn diamond_shares_one_state_and_fx_reads_each_channel() {
    let mut p = project();
    apply(
        &mut p,
        json!({"cmd":"set_device","device":"dawn/graph","code":"out = (a - b)\na = split + split\nb = 2*split\nsplit = noise() + osc(hz)"}),
    );
    let o = options(&p);
    assert!(cold(&p, &o).iter().all(|f| *f == [0., 0.]));
    apply(&mut p, json!({"cmd":"set_device","device":"dawn/graph","code":"out = osc(hz) * .3"}));
    let dry = cold(&p, &o);
    assert!(dry.iter().any(|f| f[0].abs() > 0.08));
    apply(&mut p, json!({"cmd":"add_device","track":"dawn","kind":"graph_fx","code":"out = ch * input * (1 + 2 * 3 - 6)"}));
    for (a, b) in dry.iter().zip(cold(&p, &o)) {
        assert_eq!([-a[0], a[1]], b);
    }
}

#[test]
fn incremental_branch_merge_and_control_invalidation() {
    let temp = Scratch::new("branch");
    let mut p = project();
    let o = options(&p);
    let first = render(&p, &temp.0, &o);
    let again = render(&p, &temp.0, &o);
    assert_eq!(again.frames, first.frames);
    apply(&mut p, json!({"cmd":"set_device","device":"dawn/graph","code":PATCH.replace("osc(hz)","saw(hz)")}));
    let b = render(&p, &temp.0, &o);
    assert_ne!(b.frames, first.frames);
    assert_eq!(b.frames, cold(&p, &o));
    apply(&mut p, json!({"cmd":"set_automation","track":"dawn","target":"dawn/graph:m1","points":[[0,0],[1,1]]}));
    let auto = render(&p, &temp.0, &o);
    assert_eq!(auto.frames, cold(&p, &o));
    assert_ne!(auto.frames, b.frames);
    p.tracks[0].clips[0].notes[0].pitch += 2;
    let n = render(&p, &temp.0, &o);
    assert_eq!(n.frames, cold(&p, &o));
    let o2 = RenderOpts { oversample: 2, ..o };
    let os = render(&p, &temp.0, &o2);
    assert_eq!(os.frames, cold(&p, &o2));
}

#[test]
fn routed_fx_and_sidechain_invalidate_only_their_readers() {
    let temp = Scratch::new("routes");
    let mut p = project();
    apply(&mut p, json!({"cmd":"add_track","name":"Sum","kind":"bus"}));
    apply(&mut p, json!({"cmd":"set_track","track":"dawn","output":"sum"}));
    apply(&mut p, json!({"cmd":"add_track","name":"Bell","instrument":"graph","code":"out = .3*osc(hz)"}));
    apply(&mut p, json!({"cmd":"add_clip","track":"bell","start":0,"length":1,"notes":[["A4",0,0.8,100]]}));
    apply(
        &mut p,
        json!({"cmd":"add_device","kind":"graph_fx","track":"sum","sidechain":"bell","code":"wet = tanh(input)\nrim = key * .4\nout = wet + rim"}),
    );
    assert!(apply_command(&mut p, &json!({"cmd":"set_send","track":"bell","target":"sum"})).is_ok());
    apply(&mut p, json!({"cmd":"remove_send","track":"bell","target":"sum"}));
    assert!(apply_command(&mut p, &json!({"cmd":"add_device","kind":"graph_fx","track":"bell","sidechain":"sum"})).is_err());
    let o = options(&p);
    let a = render(&p, &temp.0, &o);
    p.tracks[0].volume_db = -12.;
    let b = render(&p, &temp.0, &o);
    assert_ne!(b.frames, a.frames);
    assert_eq!(b.frames, cold(&p, &o));
    apply(&mut p, json!({"cmd":"set_device","device":"bell/graph","params":{"level":-9}}));
    let c = render(&p, &temp.0, &o);
    assert_ne!(b.frames, c.frames);
    assert_eq!(c.frames, cold(&p, &o));
}

#[test]
fn edits_propagate_during_a_held_note_without_resetting_phase() {
    let mut p = project();
    let mut a = Engine::new(48000., PathBuf::new());
    let mut b = Engine::new(48000., PathBuf::new());
    for e in [&mut a, &mut b] {
        e.sync(Arc::new(p.clone()));
        e.live_note("dawn", 63, 110, true);
        e.process(&mut [[0.; 2]; 311]);
    }
    apply(&mut p, json!({"cmd":"set_device","device":"dawn/graph","code":PATCH.replace(".2 * (branch + other)",".4 * (branch + other)")}));
    a.sync(Arc::new(p));
    let mut x = [[0.; 2]; 1000];
    let mut y = x;
    a.process(&mut x);
    b.process(&mut y);
    assert!(x.iter().any(|f| f[0].abs() > 0.02));
    for (i, j) in x.iter().zip(y) {
        assert_eq!(i[0], 2. * j[0]);
    }
}
