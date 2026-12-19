// Starting or moving playback into the middle of notes: the notes already sounding there are
// heard at once (chased), as in any DAW, instead of silence until the next note begins. This is
// what a reload that resumes mid-song, or any seek, relies on.
use daw::commands::apply_command;
use daw::engine::Engine;
use daw::model::Project;
use serde_json::json;
use std::sync::Arc;

const BAR: f64 = 3840.0;

fn project() -> Project {
    let mut p = Project::new("chase");
    for c in [
        json!({"cmd":"add_track","name":"Pad","params":{"attack":0.001,"sustain":1.0,"release":0.01}}),
        json!({"cmd":"add_clip","track":"pad","start":"1.1.0","length":"4b","notes":"C4+E4 1.1.0 4/1"}),
        json!({"cmd":"add_track","name":"Drums","instrument":"drums"}),
        json!({"cmd":"add_clip","track":"drums","start":"1.1.0","length":"4b","notes":"C2 1.1.0 4/1"}),
    ] {
        apply_command(&mut p, &c).unwrap();
    }
    p.revision = 1;
    p
}

fn peak(e: &mut Engine, n: usize) -> f64 {
    let mut buf = vec![[0.0; 2]; n];
    e.process(&mut buf);
    buf.iter().map(|f| f[0].abs().max(f[1].abs())).fold(0.0, f64::max)
}

fn solo(mut p: Project, id: &str) -> Project {
    for t in p.tracks.iter_mut() {
        t.solo = t.id == id;
    }
    p
}

#[test]
fn starting_mid_note_plays_the_held_note_at_once() {
    let mut e = Engine::new(48000.0, std::env::temp_dir());
    e.sync(Arc::new(solo(project(), "pad")));
    e.seek(BAR * 2.0); // in the middle of the four-bar chord
    e.set_playing(true);
    assert!(peak(&mut e, 128) > 0.01, "the chord sounds from the first block");
    assert!(peak(&mut e, 4800) > 0.05);
}

#[test]
fn moving_while_playing_keeps_held_notes_sounding() {
    let mut e = Engine::new(48000.0, std::env::temp_dir());
    e.sync(Arc::new(solo(project(), "pad")));
    e.set_playing(true);
    peak(&mut e, 9600);
    e.seek(BAR * 3.0);
    assert!(peak(&mut e, 128) > 0.01, "still sounding right after the seek");
    // past the end of the chord there is nothing to chase
    e.seek(BAR * 4.0 + 960.0);
    peak(&mut e, 9600);
    assert!(peak(&mut e, 4800) < 1e-3);
}

#[test]
fn drum_hits_and_stopped_playback_are_not_chased() {
    let mut e = Engine::new(48000.0, std::env::temp_dir());
    e.sync(Arc::new(solo(project(), "drums")));
    e.seek(BAR * 2.0);
    e.set_playing(true);
    assert!(peak(&mut e, 4800) < 1e-4, "a kick that began two bars ago is not replayed late");
    // seeking while stopped plays nothing, until playback starts
    let mut e = Engine::new(48000.0, std::env::temp_dir());
    e.sync(Arc::new(solo(project(), "pad")));
    e.seek(BAR * 2.0);
    assert!(peak(&mut e, 4800) < 1e-4);
    e.set_playing(true);
    assert!(peak(&mut e, 4800) > 0.05);
}

#[test]
fn a_render_from_the_middle_of_a_note_includes_it() {
    let p = solo(project(), "pad");
    let opts = daw::render::RenderOpts { from: (BAR * 2.0) as i64, to: (BAR * 3.0) as i64, tail: 0.0, oversample: 1, sample_rate: None, tracks: vec![], dry_master: false };
    let r = daw::render::render(&p, &std::env::temp_dir(), &opts);
    let first = r.frames[..480].iter().map(|f| f[0].abs()).fold(0.0, f64::max);
    assert!(first > 0.01, "the held chord is in the render from its first samples: {first}");
}
