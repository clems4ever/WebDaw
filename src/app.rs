//! Shared server state for one open project: the song, who is connected, the shared transport,
//! and renders handed to a browser.
//!
//! The server makes no sound. Every listener's browser plays the song with its own engine; the
//! server keeps the transport they share (playing or not, where, the loop) and tells them all
//! when it moves, so they stay in step. When an agent wants to hear the song, an open editor of
//! the project renders it and sends the result back (`render_in_browser`).

use crate::dsp::Frame;
use crate::model::Project;
use crate::render::{RenderOpts, Rendered};
use crate::store::{ApplyError, Store};
use crate::time::PPQ;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// The transport every listener follows: whether the song plays, from which tick since when,
/// and the loop. The position is worked out from the clock, as each browser's engine does.
#[derive(Clone, Debug, Serialize)]
pub struct Transport {
    pub playing: bool,
    /// The position at `since` (the current one while stopped).
    pub tick: f64,
    pub loop_range: Option<(i64, i64)>,
    #[serde(skip)]
    pub since: Instant,
    /// Bumped by every change, so a scheduled stop at the end of the song can tell it is stale.
    #[serde(skip)]
    pub generation: u64,
}

impl Default for Transport {
    fn default() -> Self {
        Transport { playing: false, tick: 0.0, loop_range: None, since: Instant::now(), generation: 0 }
    }
}

impl Transport {
    /// Where the playhead is now, for a project at `tempo` that ends at `end`: it wraps round
    /// the loop, and without one it stops at the end of the song.
    pub fn at(&self, tempo: f64, end: f64) -> (bool, f64) {
        if !self.playing {
            return (false, self.tick);
        }
        let t = self.tick + self.since.elapsed().as_secs_f64() * tempo / 60.0 * PPQ as f64;
        match self.loop_range {
            Some((a, b)) if b > a && t >= b as f64 => (true, a as f64 + (t - a as f64) % (b - a) as f64),
            None if t >= end => (false, end),
            _ => (true, t),
        }
    }
}

/// A change to the shared transport.
#[derive(Clone, Debug)]
pub enum Move {
    Play,
    /// Stop; when already stopped, back to the start.
    Stop,
    Seek(f64),
    Loop(Option<(i64, i64)>),
}

type JobResult = Result<(Vec<Frame>, u32), String>;

/// One open project: its song, its live playback, and the clients connected to it.
pub struct App {
    /// The project's id (its folder name under `<data>/projects/`).
    pub id: String,
    /// Where its API lives, e.g. `/api/projects/<id>`: links handed to clients start with it.
    pub base: String,
    pub store: Mutex<Store>,
    pub dir: PathBuf,
    /// JSON events for every connected client.
    pub events: broadcast::Sender<String>,
    pub transport: Mutex<Transport>,
    /// WebSocket clients connected now (the project is not closed while there are any).
    pub clients: AtomicUsize,
    /// Connected editors that can render (their socket sessions, the latest last).
    pub renderers: Mutex<Vec<u64>>,
    /// Renders handed to a browser, waiting for its result.
    jobs: Mutex<HashMap<String, mpsc::Sender<JobResult>>>,
    next_job: AtomicU64,
    /// Where comments are posted (see `web::post_comment`). None until one is configured.
    pub webhook: Mutex<Option<String>>,
    /// The latest comments sent from this project, kept so they can be listed and reacted to.
    /// Saved in the project's `.comments.json` (see `save_comments`).
    pub comments: Mutex<Vec<Value>>,
    /// Slice proposals live beside the project, outside the edit/undo history.
    pub(crate) branches: Mutex<crate::web::branches::Book>,
    /// Base address for this project's keyed comment and branch callbacks.
    pub hooks_url: String,
}

/// A webhook address as given by a person: trimmed, and http(s) only. Empty means "none".
pub fn check_webhook(url: &str) -> Result<Option<String>, String> {
    let url = url.trim();
    if url.is_empty() {
        return Ok(None);
    }
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    match rest {
        Some(r) if !r.is_empty() && !r.starts_with('/') && url.len() <= 2000 && !url.chars().any(|c| c.is_whitespace() || c.is_control()) => Ok(Some(url.to_string())),
        _ => Err(format!("\"{}\" is not a webhook address: it must look like https://example.com/hook", url.chars().take(80).collect::<String>())),
    }
}

const COMMENTS_FILE: &str = ".comments.json";
/// One saved song per comment (`<comment id>.json`): the state it was in when the comment was
/// made, which "revert" puts back.
const CHECKPOINTS_DIR: &str = ".checkpoints";

/// The comments saved by an earlier run of the server; none if the file is missing or unreadable.
fn load_comments(dir: &std::path::Path) -> Vec<Value> {
    let saved = std::fs::read_to_string(dir.join(COMMENTS_FILE)).ok().and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok());
    saved.unwrap_or_default().into_iter().filter(|c| c["id"].is_string() && c["text"].is_string()).collect()
}

impl App {
    /// Open a project. `public_url` is this server's address as its users reach it (for links
    /// handed to webhook receivers); the project's webhook is read from its `.webhook` file.
    pub fn new(id: &str, store: Store, public_url: &str) -> Arc<App> {
        let (events, _) = broadcast::channel(512);
        let dir = store.dir.clone();
        let comments = load_comments(&dir);
        // a file that no longer holds an address is ignored: the UI can set a new one
        let webhook = std::fs::read_to_string(dir.join(".webhook")).ok().and_then(|u| check_webhook(&u).ok().flatten());
        let app = Arc::new(App {
            id: id.to_string(),
            base: format!("/api/projects/{id}"),
            store: Mutex::new(store),
            branches: Mutex::new(crate::web::branches::Book::open(&dir)),
            dir,
            events,
            transport: Mutex::new(Transport::default()),
            clients: AtomicUsize::new(0),
            renderers: Mutex::new(vec![]),
            jobs: Mutex::new(HashMap::new()),
            next_job: AtomicU64::new(1),
            webhook: Mutex::new(webhook),
            comments: Mutex::new(comments),
            hooks_url: format!("{}/hooks/projects/{id}", public_url.trim_end_matches('/')),
        });
        app
    }

    pub fn project(&self) -> Arc<Project> {
        self.store.lock().unwrap().project.clone()
    }

    /// The song's tempo and where it ends (in ticks), which the transport needs.
    fn timing(&self) -> (f64, f64) {
        let p = self.project();
        (p.tempo, p.length.max(p.content_end()) as f64)
    }

    /// The transport as it is now (position worked out from the clock).
    pub fn transport_now(&self) -> Transport {
        let (tempo, end) = self.timing();
        let mut t = self.transport.lock().unwrap().clone();
        let (playing, tick) = t.at(tempo, end);
        t.playing = playing;
        t.tick = tick;
        t
    }

    /// Move the shared transport and tell every listener; `by` is the socket session of the
    /// editor that moved it, if one did (its own engine has moved already).
    pub fn move_transport(self: &Arc<Self>, m: Move, by: Option<u64>) {
        let (tempo, end) = self.timing();
        let state = {
            let mut t = self.transport.lock().unwrap();
            let (playing, tick) = t.at(tempo, end);
            t.tick = tick;
            t.playing = playing;
            match m {
                Move::Play => {
                    // at the end of the song (and not looping) it would stop at once: from the top
                    if t.loop_range.is_none() && t.tick >= end {
                        t.tick = 0.0;
                    }
                    t.playing = true;
                }
                Move::Stop if !t.playing => t.tick = 0.0,
                Move::Stop => t.playing = false,
                Move::Seek(x) => t.tick = x.max(0.0),
                Move::Loop(r) => t.loop_range = r.filter(|(a, b)| b > a),
            }
            t.since = Instant::now();
            t.generation += 1;
            t.clone()
        };
        self.emit_transport(&state, by);
        // without a loop, the song stops at its end for everyone at once
        if state.playing && state.loop_range.is_none() {
            let left = (end - state.tick).max(0.0) / (tempo / 60.0 * PPQ as f64);
            let (app, generation) = (self.clone(), state.generation);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f64(left + 0.05));
                let stopped = {
                    let mut t = app.transport.lock().unwrap();
                    if t.generation != generation || !t.playing {
                        return;
                    }
                    let (tempo, end) = app.timing();
                    let (playing, tick) = t.at(tempo, end);
                    if playing {
                        return; // the song grew meanwhile; the next change schedules again
                    }
                    t.playing = false;
                    t.tick = tick;
                    t.since = Instant::now();
                    t.generation += 1;
                    t.clone()
                };
                app.emit_transport(&stopped, None);
            });
        }
    }

    fn emit_transport(&self, t: &Transport, by: Option<u64>) {
        self.emit(json!({"type": "transport", "playing": t.playing, "tick": t.tick, "loop": t.loop_range, "by": by}));
    }

    /// Render in a browser: the latest connected editor of this project renders `opts` with its
    /// engine and sends the result back (see `finish_job`). The server itself makes no sound.
    pub fn render_in_browser(&self, opts: &RenderOpts) -> Result<Rendered, String> {
        let session = self.renderers.lock().unwrap().last().copied().ok_or_else(|| {
            "nothing can render: audio is made in the browser, and no one has this project open in Web DAW right now. Open it (any contributor's open editor renders for agents), then try again".to_string()
        })?;
        let id = format!("r{}", self.next_job.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel();
        self.jobs.lock().unwrap().insert(id.clone(), tx);
        self.emit(json!({
            // the revision to render: the editor waits until it has it (an edit just made reaches
            // it over the socket a moment later; rendering the one before would mislead)
            "type": "render_job", "id": id, "session": session, "revision": self.project().revision,
            "from": opts.from, "to": opts.to, "tail": opts.tail, "oversample": opts.oversample,
            "sample_rate": opts.sample_rate, "tracks": opts.tracks, "dry_master": opts.dry_master,
        }));
        let result = rx.recv_timeout(Duration::from_secs(300));
        self.jobs.lock().unwrap().remove(&id);
        match result {
            Ok(Ok((frames, sample_rate))) => Ok(Rendered { frames, sample_rate }),
            Ok(Err(e)) => Err(format!("the browser could not render: {e}")),
            Err(_) => Err("the browser asked to render did not answer in time (it may have been closed)".into()),
        }
    }

    /// A browser's answer to a render job. False if there is no such job (finished, or unknown).
    pub fn finish_job(&self, id: &str, result: JobResult) -> bool {
        match self.jobs.lock().unwrap().remove(id) {
            Some(tx) => tx.send(result).is_ok(),
            None => false,
        }
    }

    /// Change the webhook address and remember it in the project's `.webhook` file ("" clears it).
    pub fn set_webhook(&self, url: &str) -> Result<Option<String>, String> {
        let url = check_webhook(url)?;
        let file = self.dir.join(".webhook");
        let saved = match &url {
            Some(u) => std::fs::write(&file, u).map(|_| {
                // the address is often a secret in itself (Slack, Discord…)
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
                }
            }),
            None => match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        };
        saved.map_err(|e| format!("cannot save {}: {e}", file.display()))?;
        *self.webhook.lock().unwrap() = url.clone();
        Ok(url)
    }

    /// Write the comments to the project's `.comments.json`, so that they outlive the server.
    /// The file holds each comment's reaction key, hence its mode. A failure is only reported:
    /// the comment itself has been delivered by then.
    pub fn save_comments(&self) {
        // written under the lock, so that two saves cannot land in the wrong order
        let list = self.comments.lock().unwrap();
        let (file, tmp) = (self.dir.join(COMMENTS_FILE), self.dir.join(format!("{COMMENTS_FILE}.tmp")));
        let written = std::fs::write(&tmp, serde_json::to_vec_pretty(&*list).unwrap_or_default()).and_then(|_| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            std::fs::rename(&tmp, &file)
        });
        if let Err(e) = written {
            eprintln!("cannot save {}: {e}", file.display());
        }
    }

    /// Where a comment's checkpoint is kept; None for an id that could not be a comment's.
    fn checkpoint_file(&self, comment: &str) -> Option<std::path::PathBuf> {
        let plain = !comment.is_empty() && comment.len() <= 64 && comment.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        plain.then(|| self.dir.join(CHECKPOINTS_DIR).join(format!("{comment}.json")))
    }

    /// Save the song as it is when a comment is made. False if it could not be written: the
    /// comment is still delivered, it just cannot be reverted.
    pub fn save_checkpoint(&self, comment: &str, project: &Project) -> bool {
        let Some(file) = self.checkpoint_file(comment) else { return false };
        let written = std::fs::create_dir_all(self.dir.join(CHECKPOINTS_DIR)).and_then(|_| std::fs::write(&file, serde_json::to_vec(project).unwrap_or_default()));
        if let Err(e) = &written {
            eprintln!("cannot save {}: {e}", file.display());
        }
        written.is_ok()
    }

    pub fn load_checkpoint(&self, comment: &str) -> Option<Project> {
        serde_json::from_slice(&std::fs::read(self.checkpoint_file(comment)?).ok()?).ok()
    }

    pub fn remove_checkpoint(&self, comment: &str) {
        if let Some(file) = self.checkpoint_file(comment) {
            let _ = std::fs::remove_file(file);
        }
    }

    /// Put the song back to a saved state, as one undoable step.
    pub fn restore(&self, saved: Project, actor: &str, label: &str) -> Result<Value, String> {
        let mut store = self.store.lock().unwrap();
        let r = store.restore(saved, actor, label)?;
        let item = store.history.last().cloned();
        let (cu, cr) = (store.can_undo(), store.can_redo());
        drop(store);
        self.emit(json!({"type": "project", "revision": r["revision"], "history": item, "can_undo": cu, "can_redo": cr}));
        Ok(r)
    }

    pub fn emit(&self, v: Value) {
        let _ = self.events.send(v.to_string());
    }

    pub fn apply(&self, commands: &[Value], actor: &str, label: &str, dry_run: bool, expected: Option<u64>) -> Result<Value, ApplyError> {
        let mut store = self.store.lock().unwrap();
        let r = store.apply(commands, actor, label, dry_run, expected)?;
        if !dry_run {
            let item = store.history.last().cloned();
            let (cu, cr) = (store.can_undo(), store.can_redo());
            drop(store);
            self.emit(json!({"type": "project", "revision": r["revision"], "history": item, "can_undo": cu, "can_redo": cr}));
        }
        Ok(r)
    }

    pub fn undo(&self, actor: &str, any: bool) -> Result<Value, String> {
        let mut store = self.store.lock().unwrap();
        let r = store.undo(actor, any)?;
        let item = store.history.last().cloned();
        let (cu, cr) = (store.can_undo(), store.can_redo());
        drop(store);
        self.emit(json!({"type": "project", "revision": r["revision"], "history": item, "can_undo": cu, "can_redo": cr}));
        Ok(r)
    }

    pub fn redo(&self, actor: &str) -> Result<Value, String> {
        let mut store = self.store.lock().unwrap();
        let r = store.redo(actor)?;
        let item = store.history.last().cloned();
        let (cu, cr) = (store.can_undo(), store.can_redo());
        drop(store);
        self.emit(json!({"type": "project", "revision": r["revision"], "history": item, "can_undo": cu, "can_redo": cr}));
        Ok(r)
    }
}
