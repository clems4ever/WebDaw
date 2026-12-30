//! Slice edits are real project edits; listening to alternatives is not.
mod common;
use common::project;
use daw::commands::apply_command;
use daw::dsp::Frame;
use daw::model::Project;
use daw::files::Dir;
use daw::monitor;
use daw::render::preview;
use std::sync::Arc;
use daw::store::Store;
use serde_json::{json, Value};
use std::path::Path;

fn song() -> Project {
    project(json!([
        {"cmd":"set_project","length":8},
        {"cmd":"add_track","name":"Lead","preset":"pluck","pan":-1},
        {"cmd":"add_clip","track":"lead","start":0,"length":8,"loop":2,"notes":"C4 1.1.0 1/8; D4 1.1.480 1/8; E4 1.2.0 1/8; G4 1.2.480 1/8"},
        {"cmd":"set_automation","track":"lead","target":"volume","points":[[0,-12],[8,-6]]},
        {"cmd":"add_track","name":"Pad","pan":1},
        {"cmd":"add_clip","track":"pad","start":0,"length":8,"notes":"C3 1.1.0 2b"},
        {"cmd":"add_device","track":"master","kind":"limiter","params":{"gain":0}}
    ]))
}

fn take(n: u8, tone: bool, melody: bool) -> Value {
    json!({"cmd":"vary_slice","tracks":["lead"],"from":2.25,"to":4.25,"tone":tone,"melody":melody,"seed":42,"variant":n})
}

fn listen(p: &Project, range: std::ops::Range<usize>) -> Vec<Frame> {
    let mut frames = vec![];
    preview(p.clone().into(), Path::new("."), range, |block| {
        frames.extend_from_slice(block);
        true
    });
    frames
}

#[test]
fn melody_changes_only_complete_notes_in_the_selected_loop_iteration() {
    let original = song();
    let mut p = original.clone();
    apply_command(&mut p, &take(2, false, true)).unwrap();
    let t = p.track("lead").unwrap();
    let c = &t.clips[0];
    assert_eq!(c.loop_length, None);
    assert_eq!(c.notes.len(), 16);
    let mut changes = 0;
    for (i, n) in c.notes.iter().enumerate() {
        let mut old = original.track("lead").unwrap().clips[0].notes[i % 4];
        old.start += (i / 4) as i64 * 1920;
        if n.pitch != old.pitch {
            assert!((5..=7).contains(&i), "changed a note outside or crossing the slice");
            changes += 1;
            old.pitch = n.pitch;
        }
        assert_eq!(*n, old);
    }
    assert!(changes > 0);
    assert!(t.effects.is_empty());
    assert_eq!(t.automation, original.track("lead").unwrap().automation);
    assert_eq!(p.track("pad"), original.track("pad"));
}

#[test]
fn tone_is_neutral_outside_the_slice_and_does_not_replace_existing_automation() {
    let original = song();
    let mut p = original.clone();
    apply_command(&mut p, &take(1, true, false)).unwrap();
    let t = p.track("lead").unwrap();
    assert_eq!(t.clips, original.track("lead").unwrap().clips);
    assert_eq!(t.automation[0], original.track("lead").unwrap().automation[0]);
    assert_eq!(t.effects[0].kind, "eq");
    for lane in &t.automation[1..] {
        assert_eq!(lane.value_at(2.25 * 960.0), Some(0.0));
        assert_ne!(lane.value_at(3.0 * 960.0), Some(0.0));
        assert_eq!(lane.value_at(4.25 * 960.0), Some(0.0));
    }
    let a = listen(&original, 0..192000);
    let b = listen(&p, 0..192000);
    assert!(a[..54000] == b[..54000]);
    assert!(a[54000..102000] != b[54000..102000]);
    // Allow the filter state to decay below the precision of the browser PCM.
    let residual = a[120000..]
        .iter()
        .flatten()
        .zip(b[120000..].iter().flatten())
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f64::max);
    assert!(residual < 1e-12, "post-slice residual {residual}");
}

#[test]
fn mixed_previews_match_the_committed_song_and_are_one_undo_step() {
    let dir = std::env::temp_dir().join(format!("daw-slice-{}", std::process::id()));
    let mut store = Store::open(&dir).unwrap();
    store.project = song().into();
    let original = store.project.clone();
    let mut previews = vec![];
    for n in 1..=4 {
        let mut copy = (*original).clone();
        apply_command(&mut copy, &take(n, true, true)).unwrap();
        let mix = listen(&copy, 54000..102000);
        assert_eq!(mix.len(), 48000);
        // The pad in the right channel began before the slice. A seek or a solo
        // render would leave it silent, and restarting it would lose its envelope.
        assert!(mix.iter().any(|f| f[1].abs() > 0.001));
        assert!(!previews.contains(&mix));
        previews.push(mix);
    }
    assert_eq!(store.project.revision, 0);
    let cmd = take(3, true, true);
    store.apply(std::slice::from_ref(&cmd), "human", "take", false, Some(0)).unwrap();
    let full = listen(&store.project, 0..192000);
    assert!(previews[2] == full[54000..102000], "chosen preview differs from the committed mix");
    assert_eq!(store.history.len(), 1);
    assert!(store.apply(&[cmd], "human", "stale", false, Some(0)).is_err());
    assert_eq!(Store::open(&dir).unwrap().project.tracks, store.project.tracks);
    store.undo("human", false).unwrap();
    assert_eq!(store.project.tracks, original.tracks);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn agent_contour_and_eq_are_scoped_data_not_commands() {
    let mut cmd = take(1, true, true);
    cmd["idea"] = json!({"steps":[1,-1,2],"eq":[-3,1,4]});
    let mut p = song();
    apply_command(&mut p, &cmd).unwrap();
    let lead = p.track("lead").unwrap();
    let notes = &lead.clips[0].notes;
    assert_eq!(notes[5..8].iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![64,62,74]);
    assert_eq!(lead.automation[1].value_at(3.0 * 960.0), Some(-3.0));
    assert_eq!(lead.automation[3].value_at(3.0 * 960.0), Some(4.0));
    assert_eq!(p.track("pad"), song().track("pad"));
    for invalid in [
        json!({"steps":[1],"eq":[-3,1,4],"tracks":["pad"]}),
        json!({"steps":[1],"eq":[-3,1,13]}),
        json!({"steps":[],"eq":[-3,1,4]}),
        json!({"steps":[-9],"eq":[-3,1,4]}),
        json!({"steps":[1]}),
    ] {
        cmd["idea"] = invalid;
        assert!(apply_command(&mut song(), &cmd).is_err());
    }
}

#[test]
fn late_preview_has_bounded_lead_in_and_chases_a_held_note() {
    let long = project(json!([
        {"cmd":"set_project","length":720},
        {"cmd":"add_track","name":"Held"},
        {"cmd":"add_clip","track":"held","start":0,"length":720,"loop":32,"notes":"C4 1.1.0 6b"}
    ]));
    let mut warm = 0;
    let mut frames = vec![];
    // Beat 660 is 10 seconds into the most recent 16 second loop at 120 BPM.
    let start = 660 * 24000;
    preview(long.into(), Path::new("."), start..start + 48000, |block| {
        if block.is_empty() { warm += 1; }
        frames.extend_from_slice(block);
        true
    });
    assert!(warm <= 25, "processed {warm} blocks before a late slice");
    assert_eq!(frames.len(), 48000);
    assert!(frames.iter().flatten().any(|s| s.abs() > 0.001), "held pad was lost");
}

/// The Full mix's private auditions, as the browser's engine makes them (`daw::monitor`).
fn audition(p: &Project, body: Value) -> Result<Vec<Frame>, String> {
    let req = monitor::request(p, &body)?;
    let mut preview = monitor::Preview::new(&req, Arc::new(Dir(".".into())));
    assert_eq!(preview.frames, req.frames.len());
    let mut out = vec![];
    while let Some(block) = preview.next_block() {
        out.extend_from_slice(block);
    }
    Ok(out)
}

#[test]
fn monitor_ranges_and_compact_peaks_are_revision_checked() {
    let score = song();
    for (a, b) in [(-1, 1), (4, 4), (5, 2), (1, 9)] {
        assert!(monitor::request(&score, &json!({"revision":0,"from":a,"to":b})).is_err(), "{a}..{b}");
    }
    assert!(monitor::request(&score, &json!({"revision":1,"mode":"pcm"})).unwrap_err().contains("changed"));
    assert!(monitor::request(&score, &json!({"revision":0,"mode":"loud"})).is_err());
    assert!(monitor::request(&score, &json!({"revision":0,"from":1})).is_err(), "both ends or neither");
    let req = monitor::request(&score, &json!({"revision":0,"from":3.75,"to":4.375,"mode":"live"})).unwrap();
    assert_eq!(req.mode, monitor::Mode::Pcm, "live is played as it arrives: the same audio");
    assert_eq!(req.frames.len(), 15000);
    let samples = audition(&score, json!({"revision":0,"from":3.75,"to":4.375})).unwrap();
    assert_eq!(samples.len(), 15000);
    // the overview: a peak per 128 frames, however the blocks fall
    let mut peaks = vec![];
    let mut bins = monitor::Peaks::default();
    for (i, chunk) in samples.chunks(1000).enumerate() {
        bins.push(chunk, (i + 1) * 1000 >= samples.len(), &mut peaks);
    }
    let expected: Vec<f32> = samples.chunks(monitor::STRIDE).map(|c| c.iter().fold(0.0f32, |m, f| m.max(f[0].abs().max(f[1].abs()) as f32))).collect();
    assert_eq!(peaks, expected);
}

#[test]
fn source_maps_and_multi_solo_use_real_signal_and_do_not_change_the_mixer() {
    let mut p = song();
    apply_command(&mut p, &json!({"cmd":"add_track","name":"Rest"})).unwrap();
    apply_command(&mut p, &json!({"cmd":"add_clip","track":"rest","start":0,"length":8,"notes":"C4 2.4.0 1/8"})).unwrap();
    let req = monitor::request(&p, &json!({"revision":0,"mode":"sources","from":1,"to":3})).unwrap();
    let rows = monitor::sources(&req, Arc::new(Dir(".".into())));
    assert_eq!(rows.len(), 2, "the silent source is left out: {:?}", rows.keys());
    for id in ["lead", "pad"] {
        assert_eq!(rows[id].len(), 1024);
        assert!(rows[id].contains(&255));
    }
    let clips: Vec<Vec<Frame>> = [json!([]), json!(["lead"]), json!(["pad"]), json!(["lead", "pad"])]
        .into_iter()
        .map(|solo| audition(&p, json!({"revision":0,"from":1,"to":3,"solo":solo})).unwrap())
        .collect();
    assert_eq!(clips[0], clips[3]);
    // lead is panned hard left, pad hard right
    for (i, ch) in [(1, 0), (2, 1)] {
        assert!(clips[i].iter().any(|f| f[ch].abs() > 0.001));
        assert!(clips[i].iter().all(|f| f[1 - ch].abs() < 1e-6));
    }
    assert!(p.tracks.iter().all(|t| !t.solo && !t.mute));
    for bad in ["master", "missing"] {
        assert!(audition(&p, json!({"revision":0,"solo":[bad]})).is_err());
    }
    // sources need a slice of the original; solo is for audio
    assert!(monitor::request(&p, &json!({"revision":0,"mode":"sources"})).is_err());
    assert!(monitor::request(&p, &json!({"revision":0,"mode":"peaks","solo":["lead"]})).is_err());
}

#[test]
fn rejects_invalid_or_inapplicable_requests() {
    for (key, value) in [
        ("variant", json!(0)),
        ("variant", json!(9)),
        ("from", json!(5)),
        ("to", json!(9)),
        ("tracks", json!([])),
        ("tracks", json!(["master"])),
        ("tracks", json!(["pad"])),
        ("melody", json!(false)),
    ] {
        let mut cmd = take(1, false, true);
        cmd[key] = value;
        assert!(apply_command(&mut song(), &cmd).is_err(), "accepted {cmd}");
    }
}
