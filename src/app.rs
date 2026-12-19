//! Shared server state and the live playback thread.

use crate::engine::Engine;
use crate::model::Project;
use crate::store::{ApplyError, Store};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

pub enum Ctl {
    Play,
    Stop,
    Seek(f64),
    Loop(Option<(i64, i64)>),
    Note { track: String, pitch: u8, vel: u8, on: bool },
    Panic,
    /// Devices to watch for the UI: (device id, with spectra).
    Probe(Vec<(String, bool)>),
    /// Set a parameter on the running graph only (heard while a control is dragged).
    Param { device: String, name: String, value: f64 },
    /// Preview a track's fader and pan offsets (dB, pan) against a project revision.
    Track { track: String, revision: u64, volume_db: f64, pan: f64 },
    /// The project is being closed: the playback thread ends.
    Shutdown,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Transport {
    pub playing: bool,
    pub tick: f64,
    pub loop_range: Option<(i64, i64)>,
}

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
    /// Interleaved stereo f32 PCM chunks at the project sample rate.
    pub audio: broadcast::Sender<Arc<Vec<u8>>>,
    ctl: Mutex<mpsc::Sender<Ctl>>,
    pub transport: Mutex<Transport>,
    /// Clients currently receiving audio.
    pub listeners: AtomicUsize,
    /// WebSocket session that last chose the watched devices (0 = none).
    pub probe_owner: std::sync::atomic::AtomicU64,
    /// WebSocket clients connected now (the project is not closed while there are any).
    pub clients: AtomicUsize,
    /// Where comments are posted (see `web::post_comment`). None until one is configured.
    pub webhook: Mutex<Option<String>>,
    /// The latest comments sent from this project, kept so they can be listed and reacted to.
    /// Saved in the project's `.comments.json` (see `save_comments`).
    pub comments: Mutex<Vec<Value>>,
    /// The address the webhook's receiver reacts to a comment at, e.g.
    /// `https://daw.example.com/hooks/projects/<id>/comments`.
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
        let (audio, _) = broadcast::channel(256);
        let (tx, rx) = mpsc::channel();
        let dir = store.dir.clone();
        let comments = load_comments(&dir);
        // a file that no longer holds an address is ignored: the UI can set a new one
        let webhook = std::fs::read_to_string(dir.join(".webhook")).ok().and_then(|u| check_webhook(&u).ok().flatten());
        let app = Arc::new(App {
            id: id.to_string(),
            base: format!("/api/projects/{id}"),
            store: Mutex::new(store),
            dir,
            events,
            audio,
            ctl: Mutex::new(tx),
            transport: Mutex::new(Transport::default()),
            listeners: AtomicUsize::new(0),
            probe_owner: std::sync::atomic::AtomicU64::new(0),
            clients: AtomicUsize::new(0),
            webhook: Mutex::new(webhook),
            comments: Mutex::new(comments),
            hooks_url: format!("{}/hooks/projects/{id}/comments", public_url.trim_end_matches('/')),
        });
        let a = app.clone();
        std::thread::Builder::new().name("playback".into()).spawn(move || playback(a, rx)).expect("spawn playback thread");
        app
    }

    pub fn project(&self) -> Arc<Project> {
        self.store.lock().unwrap().project.clone()
    }

    pub fn send(&self, c: Ctl) {
        let _ = self.ctl.lock().unwrap().send(c);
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

const CHUNK: usize = 480; // 10 ms at 48 kHz

/// Renders audio slightly ahead of real time and broadcasts it to listening clients.
fn playback(app: Arc<App>, rx: mpsc::Receiver<Ctl>) {
    let mut project = app.project();
    let mut sr = project.sample_rate as f64;
    let mut engine = Engine::new(sr, app.dir.clone());
    engine.sync(project.clone());
    let mut buf = vec![[0.0f64; 2]; CHUNK];
    let mut clock = Instant::now();
    let mut produced: u64 = 0;
    let mut last_state = Instant::now();
    let mut idle = true;
    let mut peaks: std::collections::HashMap<String, [f64; 2]> = std::collections::HashMap::new();
    let mut was_playing = false;
    // keep rendering briefly after the last listener leaves or playback stops so tails finish
    let mut quiet_since = Instant::now();
    let mut last_probe = Instant::now();

    loop {
        // control messages
        loop {
            match rx.try_recv() {
                Ok(Ctl::Play) => engine.set_playing(true),
                Ok(Ctl::Stop) => {
                    if !engine.playing {
                        engine.seek(0.0);
                    }
                    engine.set_playing(false);
                }
                Ok(Ctl::Seek(t)) => engine.seek(t.max(0.0)),
                Ok(Ctl::Loop(r)) => engine.loop_range = r,
                Ok(Ctl::Note { track, pitch, vel, on }) => {
                    engine.live_note(&track, pitch, vel, on);
                    quiet_since = Instant::now();
                }
                Ok(Ctl::Panic) => engine.panic(),
                Ok(Ctl::Probe(list)) => engine.set_probes(list),
                Ok(Ctl::Param { device, name, value }) => {
                    engine.live_param(&device, &name, value);
                    quiet_since = Instant::now();
                }
                Ok(Ctl::Track { track, revision, volume_db, pan }) => {
                    engine.live_track(&track, revision, volume_db, pan);
                    quiet_since = Instant::now();
                }
                Ok(Ctl::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        // pick up project changes
        let current = app.project();
        if !Arc::ptr_eq(&current, &project) {
            project = current;
            if (project.sample_rate as f64 - sr).abs() > 0.5 {
                sr = project.sample_rate as f64;
                let (pos_tick, playing, lp) = (engine.position_ticks(), engine.playing, engine.loop_range);
                engine = Engine::new(sr, app.dir.clone());
                engine.sync(project.clone());
                engine.seek(pos_tick);
                engine.loop_range = lp;
                engine.set_playing(playing);
            } else {
                engine.sync(project.clone());
            }
        }
        // stop at the end of the song when not looping
        if engine.playing && engine.loop_range.is_none() {
            let end = project.length.max(project.content_end()) as f64;
            if engine.position_ticks() >= end {
                engine.set_playing(false);
            }
        }
        if engine.playing || was_playing != engine.playing {
            quiet_since = Instant::now();
        }
        was_playing = engine.playing;

        let listeners = app.listeners.load(Ordering::Relaxed);
        let active = listeners > 0 && (engine.playing || quiet_since.elapsed() < Duration::from_secs(12));
        if !active {
            if !idle {
                idle = true;
            }
            publish_state(&app, &engine, &mut peaks, &mut last_state, true);
            // with no listeners the transport still advances silently so agents can drive it
            if engine.playing && listeners == 0 {
                engine.process(&mut buf);
                publish_probes(&app, &mut engine, &mut last_probe);
                std::thread::sleep(Duration::from_secs_f64(CHUNK as f64 / sr));
            } else {
                std::thread::sleep(Duration::from_millis(15));
            }
            continue;
        }
        if idle {
            idle = false;
            clock = Instant::now();
            produced = 0;
        }
        // stay about 40 ms ahead of the wall clock; the browser adds its own jitter buffer
        let target = ((clock.elapsed().as_secs_f64() + 0.04) * sr) as u64;
        if produced >= target {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        if target - produced > (sr as u64) / 2 {
            // fell badly behind (machine suspended, long sync): resynchronise instead of bursting
            clock = Instant::now();
            produced = 0;
        }
        engine.process(&mut buf);
        produced += CHUNK as u64;
        for (id, pk) in engine.meters() {
            let e = peaks.entry(id).or_insert([0.0; 2]);
            e[0] = e[0].max(pk[0]);
            e[1] = e[1].max(pk[1]);
        }
        let mut bytes = Vec::with_capacity(CHUNK * 8);
        for f in buf.iter() {
            bytes.extend_from_slice(&(f[0] as f32).to_le_bytes());
            bytes.extend_from_slice(&(f[1] as f32).to_le_bytes());
        }
        let _ = app.audio.send(Arc::new(bytes));
        publish_state(&app, &engine, &mut peaks, &mut last_state, false);
        publish_probes(&app, &mut engine, &mut last_probe);
    }
}

/// Send what the watched devices measured, about 25 times a second.
fn publish_probes(app: &Arc<App>, engine: &mut Engine, last: &mut Instant) {
    if last.elapsed() < Duration::from_millis(40) {
        return;
    }
    *last = Instant::now();
    let frames = engine.probe_frames();
    if !frames.is_empty() {
        app.emit(json!({"type": "probe", "devices": frames}));
    }
}

fn publish_state(app: &Arc<App>, engine: &Engine, peaks: &mut std::collections::HashMap<String, [f64; 2]>, last: &mut Instant, idle: bool) {
    let interval = if idle { Duration::from_millis(250) } else { Duration::from_millis(50) };
    if last.elapsed() < interval {
        return;
    }
    *last = Instant::now();
    let tick = engine.position_ticks();
    let changed = {
        let mut t = app.transport.lock().unwrap();
        let changed = t.playing != engine.playing || (t.tick - tick).abs() > 0.5 || t.loop_range != engine.loop_range;
        t.playing = engine.playing;
        t.tick = tick;
        t.loop_range = engine.loop_range;
        changed
    };
    if idle && !changed && peaks.is_empty() {
        return;
    }
    let meters: serde_json::Map<String, Value> = peaks.drain().map(|(k, v)| (k, json!([(v[0] * 1000.0).round() / 1000.0, (v[1] * 1000.0).round() / 1000.0]))).collect();
    app.emit(json!({"type": "transport", "playing": engine.playing, "tick": tick, "loop": engine.loop_range, "meters": meters, "sr": engine.sr}));
}
