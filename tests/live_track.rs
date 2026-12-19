// Dragging a fader or pan is heard at once: the engine adds the preview to what the project
// (or its automation) sets, only for the revision it was made against.
use daw::commands::apply_command;
use daw::engine::Engine;
use daw::model::Project;
use serde_json::json;
use std::sync::Arc;

fn project(cmds: &[serde_json::Value]) -> Project {
    let mut p = Project::new("live");
    for c in cmds {
        apply_command(&mut p, c).unwrap();
    }
    p.revision = 1;
    p
}

fn rms(e: &mut Engine, frames: usize) -> [f64; 2] {
    let mut buf = vec![[0.0; 2]; frames];
    e.process(&mut buf);
    let n = frames as f64;
    [(buf.iter().map(|f| f[0] * f[0]).sum::<f64>() / n).sqrt(), (buf.iter().map(|f| f[1] * f[1]).sum::<f64>() / n).sqrt()]
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// A held organ-like tone on track "lead", playing.
fn playing(p: Project) -> Engine {
    let mut e = Engine::new(48000.0, std::env::temp_dir());
    e.sync(Arc::new(p));
    e.set_playing(true);
    rms(&mut e, 24000); // let the note settle
    e
}

const TONE: [&str; 1] = ["C4 1.1.0 8/1"];

#[test]
fn a_fader_preview_is_heard_at_once_and_ends_with_the_next_revision() {
    let p = project(&[
        json!({"cmd":"add_track","name":"Lead","params":{"attack":0.001,"release":0.01,"sustain":1.0}}),
        json!({"cmd":"add_clip","track":"lead","start":"1.1.0","length":"8b","notes":TONE[0]}),
    ]);
    let mut e = playing(p.clone());
    let before = rms(&mut e, 9600);
    e.live_track("lead", 1, -12.0, 0.0);
    rms(&mut e, 960); // the gain ramps over one block
    let quieter = rms(&mut e, 9600);
    assert!((db(quieter[0]) - db(before[0]) + 12.0).abs() < 0.5, "-12 dB: {:.2} dB", db(quieter[0]) - db(before[0]));
    // pan: hard right empties the left channel
    e.live_track("lead", 1, 0.0, 1.0);
    rms(&mut e, 960);
    let right = rms(&mut e, 9600);
    assert!(right[0] < 1e-6 && right[1] > before[1], "{right:?}");
    // a preview against another revision is stale: ignored
    e.live_track("lead", 7, 24.0, -1.0);
    rms(&mut e, 960);
    let same = rms(&mut e, 9600);
    assert!(same[0] < 1e-6, "the stale preview changed nothing: {same:?}");
    // an unknown track is ignored
    e.live_track("nobody", 1, 6.0, 0.0);
    // the commit makes revision 2 with the dragged value: the preview stops, nothing doubles
    let mut q = p.clone();
    apply_command(&mut q, &json!({"cmd":"set_track","track":"lead","volume_db":-12})).unwrap();
    q.revision = 2;
    e.sync(Arc::new(q));
    rms(&mut e, 960);
    let committed = rms(&mut e, 9600);
    assert!((db(committed[0]) - db(before[0]) + 12.0).abs() < 0.5, "committed -12 dB, centred again: {:.2} dB", db(committed[0]) - db(before[0]));
    assert!((committed[0] - committed[1]).abs() < 1e-9);
}

#[test]
fn on_an_automated_track_the_preview_moves_the_lane() {
    // the lane holds -6 dB; the static -40 dB is not what plays
    let p = project(&[
        json!({"cmd":"add_track","name":"Lead","volume_db":-40,"params":{"attack":0.001,"release":0.01,"sustain":1.0}}),
        json!({"cmd":"add_clip","track":"lead","start":"1.1.0","length":"8b","notes":TONE[0]}),
        json!({"cmd":"set_automation","track":"lead","target":"volume","points":[[0,-6],[32,-6]]}),
    ]);
    let mut e = playing(p.clone());
    let lane = rms(&mut e, 9600);
    e.live_track("lead", 1, 3.0, 0.0);
    rms(&mut e, 960);
    let louder = rms(&mut e, 9600);
    assert!((db(louder[0]) - db(lane[0]) - 3.0).abs() < 0.5, "+3 dB on top of the lane: {:.2}", db(louder[0]) - db(lane[0]));
}
