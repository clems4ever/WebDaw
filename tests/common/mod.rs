//! Helpers shared by the integration tests.
#![allow(dead_code)]

use daw::commands::apply_command;
use daw::model::Project;
use daw::render::RenderOpts;
use serde_json::Value;

/// A project built from commands, failing the test on the first one that does not apply.
pub fn project(cmds: Value) -> Project {
    let mut p = Project::new("test");
    for c in cmds.as_array().unwrap() {
        apply_command(&mut p, c).unwrap_or_else(|e| panic!("{c}: {e}"));
    }
    p
}

pub fn opts() -> RenderOpts {
    RenderOpts { from: 0, to: 3840, tail: 0.25, oversample: 1, sample_rate: None, tracks: vec![], dry_master: false }
}

pub fn peak(frames: &[[f64; 2]]) -> f64 {
    frames.iter().fold(0.0f64, |m, f| m.max(f[0].abs()).max(f[1].abs()))
}
