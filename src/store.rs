//! Project store: transactions, revisions, undo/redo by actor, persistence.

use crate::commands::apply_command;
use crate::model::Project;
use crate::time::{seconds_to_ticks, PPQ};
use anyhow::{anyhow, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Entry {
    actor: String,
    label: String,
    before: Arc<Project>,
    after: Arc<Project>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryItem {
    pub revision: u64,
    pub actor: String,
    pub label: String,
    pub kind: String,
    pub commands: usize,
    pub time: u64,
}

pub struct Store {
    pub project: Arc<Project>,
    pub dir: PathBuf,
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    pub history: Vec<HistoryItem>,
}

#[derive(Debug, Serialize)]
pub struct ApplyError {
    /// Index of the failing command in the batch.
    pub index: usize,
    pub message: String,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Store {
    pub fn open(dir: &Path) -> Result<Store> {
        std::fs::create_dir_all(dir.join("audio"))?;
        std::fs::create_dir_all(dir.join("renders"))?;
        let file = dir.join("project.json");
        let mut project = if file.exists() {
            let text = std::fs::read_to_string(&file)?;
            serde_json::from_str::<Project>(&text).map_err(|e| anyhow!("{} is not a valid project: {e}", file.display()))?
        } else {
            let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("project");
            Project::new(name)
        };
        for d in project.tracks.iter_mut().flat_map(|t| t.devices_mut()) {
            if d.code.is_none() {
                d.code = crate::graph::default_code(&d.kind).map(str::to_owned);
            }
            if let Some(code) = &d.code {
                crate::graph::validate(&d.kind, code).map_err(|e| anyhow!("{}: {e}", d.id))?;
            }
        }
        let store = Store { project: Arc::new(project), dir: dir.to_path_buf(), undo: vec![], redo: vec![], history: vec![] };
        store.save()?;
        Ok(store)
    }

    pub fn save(&self) -> Result<()> {
        let text = serde_json::to_string_pretty(&*self.project)?;
        let tmp = self.dir.join("project.json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, self.dir.join("project.json"))?;
        Ok(())
    }

    /// Apply a batch as one transaction: all commands succeed or nothing changes.
    pub fn apply(&mut self, commands: &[Value], actor: &str, label: &str, dry_run: bool, expected_revision: Option<u64>) -> Result<Value, ApplyError> {
        if let Some(exp) = expected_revision {
            if exp != self.project.revision {
                return Err(ApplyError {
                    index: 0,
                    message: format!(
                        "project is at revision {} but you expected {}; someone else changed it. Call get_project to see the current state, then retry.",
                        self.project.revision, exp
                    ),
                });
            }
        }
        if commands.is_empty() {
            return Err(ApplyError { index: 0, message: "no commands given".into() });
        }
        let mut next = (*self.project).clone();
        let mut results = Vec::with_capacity(commands.len());
        for (index, cmd) in commands.iter().enumerate() {
            let cmd = self.prepare(cmd, &next);
            match apply_command(&mut next, &cmd) {
                Ok(r) => results.push(r),
                Err(message) => return Err(ApplyError { index, message }),
            }
        }
        if dry_run {
            return Ok(json!({ "dry_run": true, "revision": self.project.revision, "results": results }));
        }
        next.revision = self.project.revision + 1;
        let after = Arc::new(next);
        let label = if label.is_empty() { default_label(commands) } else { label.to_string() };
        self.undo.push(Entry { actor: actor.to_string(), label: label.clone(), before: self.project.clone(), after: after.clone() });
        if self.undo.len() > 300 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.project = after;
        self.push_history(actor, &label, "edit", commands.len());
        let _ = self.save();
        Ok(json!({ "revision": self.project.revision, "results": results }))
    }

    /// Fill in details that need the file system (audio clip length from the file).
    fn prepare(&self, cmd: &Value, project: &Project) -> Value {
        if let Some(z) = cmd.get("zones").and_then(|z| z.as_object()) {
            if let Some(folder) = z.get("folder").and_then(|f| f.as_str()) {
                // on failure the command reports why (a missing folder, no WAV files in it)
                let mut cmd = cmd.clone();
                match crate::commands::folder_zones(&self.dir, folder, z.get("match").and_then(|m| m.as_str())) {
                    Ok(paths) => cmd["zones"] = json!(paths),
                    Err(e) => cmd["zones"]["__error"] = json!(e),
                }
                return cmd;
            }
        }
        if cmd.get("cmd").and_then(|c| c.as_str()) != Some("add_audio_clip") || cmd.get("length").is_some() {
            return cmd.clone();
        }
        let mut cmd = cmd.clone();
        if let Some(path) = cmd.get("path").and_then(|p| p.as_str()).and_then(|p| crate::commands::safe_path(p).ok()) {
            if let Ok((frames, sr)) = crate::wav::read(&self.dir.join(&path)) {
                let offset = cmd.get("offset").and_then(|o| o.as_f64()).unwrap_or(0.0);
                let rate = 2f64.powf(cmd.get("transpose").and_then(|o| o.as_f64()).unwrap_or(0.0) / 12.0);
                let stretch = cmd.get("stretch").and_then(|o| o.as_f64()).filter(|s| *s > 0.0).unwrap_or(1.0);
                let secs = ((frames.len() as f64 / sr as f64) - offset).max(0.05) * stretch / rate;
                let ticks = seconds_to_ticks(secs, project.tempo).ceil() as i64;
                cmd["__file_ticks"] = json!(ticks.max(PPQ / 4));
            }
        }
        cmd
    }

    fn push_history(&mut self, actor: &str, label: &str, kind: &str, commands: usize) {
        self.history.push(HistoryItem { revision: self.project.revision, actor: actor.to_string(), label: label.to_string(), kind: kind.to_string(), commands, time: now() });
        if self.history.len() > 500 {
            self.history.remove(0);
        }
    }

    /// Undo the most recent transaction. With `actor`, only that actor's own latest change is
    /// undone, and only if nobody else changed the project after it.
    pub fn undo(&mut self, actor: &str, any: bool) -> Result<Value, String> {
        let Some(top) = self.undo.last() else { return Err("nothing to undo".into()) };
        if !any && top.actor != actor {
            return match self.undo.iter().rev().find(|e| e.actor == actor) {
                Some(mine) => Err(format!(
                    "your last change (\"{}\") is no longer the latest: \"{}\" changed the project after it (\"{}\"). Undo with all=true to undo their change first.",
                    mine.label, top.actor, top.label
                )),
                None => Err(format!("\"{actor}\" has nothing to undo; the latest change is by \"{}\" (\"{}\"). Use all=true to undo it.", top.actor, top.label)),
            };
        }
        let e = self.undo.pop().unwrap();
        let mut p = (*e.before).clone();
        p.revision = self.project.revision + 1;
        self.project = Arc::new(p);
        let label = format!("undo: {}", e.label);
        self.push_history(actor, &label, "undo", 0);
        self.redo.push(e);
        let _ = self.save();
        Ok(json!({ "revision": self.project.revision, "undone": label }))
    }

    pub fn redo(&mut self, actor: &str) -> Result<Value, String> {
        let Some(e) = self.redo.pop() else { return Err("nothing to redo".into()) };
        let mut p = (*e.after).clone();
        p.revision = self.project.revision + 1;
        self.project = Arc::new(p);
        let label = format!("redo: {}", e.label);
        self.push_history(actor, &label, "redo", 0);
        self.undo.push(e);
        let _ = self.save();
        Ok(json!({ "revision": self.project.revision, "redone": label }))
    }

    /// Put the song back to a saved state (a comment's checkpoint) as one step, which undo
    /// takes back like any other.
    pub fn restore(&mut self, saved: Project, actor: &str, label: &str) -> Result<Value, String> {
        let mut p = saved;
        p.revision = self.project.revision;
        if p == *self.project {
            return Err("the song has not changed since then, so there is nothing to revert".into());
        }
        p.revision += 1;
        let after = Arc::new(p);
        self.undo.push(Entry { actor: actor.to_string(), label: label.to_string(), before: self.project.clone(), after: after.clone() });
        if self.undo.len() > 300 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.project = after;
        self.push_history(actor, label, "revert", 0);
        let _ = self.save();
        Ok(json!({ "revision": self.project.revision, "reverted": label }))
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

fn default_label(commands: &[Value]) -> String {
    let first = commands[0].get("cmd").and_then(|c| c.as_str()).unwrap_or("edit");
    if commands.len() == 1 {
        let target = ["track", "clip", "device", "name"].iter().find_map(|k| commands[0].get(*k).and_then(|v| v.as_str()));
        match target {
            Some(t) => format!("{first} {t}"),
            None => first.to_string(),
        }
    } else {
        format!("{first} +{} more", commands.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("daw-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn transactions_undo_and_persistence() {
        let dir = tmp("store");
        let mut s = Store::open(&dir).unwrap();
        s.apply(&[json!({"cmd":"add_track","name":"Bass"})], "human", "", false, None).unwrap();
        assert_eq!(s.project.revision, 1);
        // failing batch changes nothing
        let err = s.apply(&[json!({"cmd":"add_track","name":"Lead"}), json!({"cmd":"set_track","track":"nope"})], "agent", "", false, None).unwrap_err();
        assert_eq!(err.index, 1);
        assert_eq!(s.project.tracks.len(), 2);
        // stale revision is rejected
        assert!(s.apply(&[json!({"cmd":"add_track","name":"Lead"})], "agent", "", false, Some(0)).is_err());
        s.apply(&[json!({"cmd":"add_track","name":"Lead"})], "agent", "", false, Some(1)).unwrap();
        // the human cannot undo past the agent's change without saying so
        assert!(s.undo("human", false).is_err());
        s.undo("agent", false).unwrap();
        assert_eq!(s.project.tracks.len(), 2);
        s.undo("human", false).unwrap();
        assert_eq!(s.project.tracks.len(), 1);
        s.redo("human").unwrap();
        assert_eq!(s.project.tracks.len(), 2);
        // back to a saved state, as one step that undo takes back
        let saved = (*s.project).clone();
        s.apply(&[json!({"cmd":"add_track","name":"Pad"}), json!({"cmd":"add_track","name":"Keys"})], "agent", "", false, None).unwrap();
        assert!(s.restore((*s.project).clone(), "human", "revert").is_err(), "nothing changed");
        let r = s.restore(saved.clone(), "human", "revert to before").unwrap();
        assert_eq!(s.project.tracks.len(), 2);
        assert_eq!(r["revision"], s.project.revision);
        assert_eq!(s.history.last().unwrap().kind, "revert");
        s.undo("human", false).unwrap();
        assert_eq!(s.project.tracks.len(), 4);
        s.restore(saved, "human", "revert to before").unwrap();
        // reload from disk
        let s2 = Store::open(&dir).unwrap();
        assert_eq!(*s2.project, *s.project);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
