//! The agent tool set. MCP, REST and the CLI all call these same functions.

use crate::analyze;
use crate::app::{App, Move};
use crate::image;
use crate::model::*;
use crate::render::RenderOpts;
use crate::summary;
use crate::time::*;
use crate::wav::{self, BitDepth};
use serde_json::{json, Value};
use std::sync::Arc;

pub struct ToolOut {
    pub text: String,
    pub json: Option<Value>,
    pub image: Option<Vec<u8>>,
}

impl ToolOut {
    fn text(s: impl Into<String>) -> ToolOut {
        ToolOut { text: s.into(), json: None, image: None }
    }
}

pub type ToolResult = Result<ToolOut, String>;

pub fn tool_list() -> Value {
    let pos = "Position: \"bar.beat.tick\" (1-based, e.g. \"5.1.0\") or beats from 0 as a number.";
    json!([
        {
            "name": "get_project",
            "description": "Compact text summary of the whole project: tempo, tracks, devices (non-default params), sends, automation and clips, with the stable ids used by every other tool. Start here.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "read",
            "description": "Full detail for one entity by id: a track (\"bass\"), a device with all params and ranges (\"bass/synth\"), or a clip with its notes as text (\"bass/verse\").",
            "inputSchema": {"type": "object", "properties": {"id": {"type": "string", "description": "Track, device or clip id"}}, "required": ["id"], "additionalProperties": false}
        },
        {
            "name": "describe",
            "description": "Documentation on demand. Topics: \"overview\" (model, time and pitch formats, command list), \"commands\", \"devices\", a command name (e.g. \"add_clip\") for its fields and an example, or \"device:<kind>\" (e.g. \"device:synth\") for params and presets.",
            "inputSchema": {"type": "object", "properties": {"topic": {"type": "string"}}, "additionalProperties": false}
        },
        {
            "name": "apply",
            "description": "Apply a batch of commands as one transaction and one undo step: all succeed or nothing changes. Each command is an object with a \"cmd\" field. On failure the error names the failing command index and how to fix it. Returns the new revision and one result per command (created ids).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "commands": {"type": "array", "items": {"type": "object"}, "description": "e.g. [{\"cmd\":\"add_track\",\"name\":\"Bass\",\"preset\":\"saw_bass\"}]. See describe commands."},
                    "label": {"type": "string", "description": "Short description shown in the undo history"},
                    "dry_run": {"type": "boolean", "description": "Validate without changing anything"},
                    "expected_revision": {"type": "integer", "description": "Fail if the project has changed since this revision"}
                },
                "required": ["commands"],
                "additionalProperties": false
            }
        },
        {
            "name": "undo",
            "description": "Undo your own most recent change. Fails if someone else has changed the project since, unless all=true (which undoes the latest change by anyone).",
            "inputSchema": {"type": "object", "properties": {"all": {"type": "boolean"}}, "additionalProperties": false}
        },
        {
            "name": "redo",
            "description": "Redo the most recently undone change.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "transport",
            "description": format!("Control the transport everyone with the project open follows (each plays the song in their browser): play, stop, seek, set or clear the loop. {pos}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["play", "stop", "seek", "loop", "status"]},
                    "position": {"description": "For play/seek"},
                    "from": {"description": "Loop start (action=loop)"},
                    "to": {"description": "Loop end (action=loop); omit both to clear the loop"}
                },
                "required": ["action"],
                "additionalProperties": false
            }
        },
        {
            "name": "render",
            "description": format!("Bounce the project (or a range, or stems) offline to a file in the project's renders/ folder, faster than real time, and return the path plus loudness and peak statistics. Deterministic: the same project renders the same file. The server makes no sound: an open Web DAW editor of the project renders it with its engine, so someone must have the project open. {pos}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": {"description": "Start position; default song start"},
                    "to": {"description": "End position; default song end"},
                    "tracks": {"type": "array", "items": {"type": "string"}, "description": "Only these tracks (a stem); default all"},
                    "name": {"type": "string", "description": "File name without extension; default the project name"},
                    "format": {"type": "string", "enum": ["wav", "flac", "mp3"], "description": "Default wav (flac/mp3 need ffmpeg on the server)"},
                    "bit_depth": {"type": "string", "enum": ["16", "24", "32f"], "description": "Default 24; 16 and 24 are dithered"},
                    "sample_rate": {"type": "integer", "description": "Default the project's rate"},
                    "oversample": {"type": "integer", "enum": [1, 2, 4], "description": "Run the engine at this multiple of the sample rate; default 2, or 1 when the project hosts CLAP plugins, which can sound different away from the live rate"},
                    "tail": {"type": "number", "description": "Seconds of reverb/delay tail after the end; default 2"},
                    "dry_master": {"type": "boolean", "description": "Bypass master effects"}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analyze",
            "description": format!("Listen without ears (rendered by an open Web DAW editor of the project, as for render): render a range (optionally only some tracks) and report integrated LUFS, true peak, RMS, crest factor, clipping, stereo correlation, six-band spectral balance, estimated key, and plain-language warnings. Set image to also get a spectrogram or waveform picture. {pos}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": {"description": "Start position; default song start"},
                    "to": {"description": "End position; default song end"},
                    "tracks": {"type": "array", "items": {"type": "string"}, "description": "Only these tracks; default the full mix"},
                    "image": {"type": "string", "enum": ["none", "spectrogram", "waveform"]}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "screenshot",
            "description": "A picture of the arrangement (all tracks and clips on the timeline), or of one clip's piano roll when `clip` is given.",
            "inputSchema": {"type": "object", "properties": {"clip": {"type": "string", "description": "Clip id for a piano-roll picture"}}, "additionalProperties": false}
        }
    ])
}

fn arg_obj(args: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    static EMPTY: std::sync::OnceLock<serde_json::Map<String, Value>> = std::sync::OnceLock::new();
    match args {
        Value::Object(o) => Ok(o),
        Value::Null => Ok(EMPTY.get_or_init(serde_json::Map::new)),
        _ => Err("tool arguments must be a JSON object".into()),
    }
}

fn track_list(o: &serde_json::Map<String, Value>, p: &Project) -> Result<Vec<String>, String> {
    let mut tracks = vec![];
    if let Some(v) = o.get("tracks") {
        let arr = v.as_array().ok_or("\"tracks\" must be an array of track ids")?;
        for t in arr {
            let id = t.as_str().ok_or("\"tracks\" must be an array of track ids")?;
            if p.track(id).is_none() {
                let ids: Vec<String> = p.tracks.iter().map(|t| t.id.clone()).collect();
                let hint = suggest(id, ids.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
                return Err(format!("track \"{id}\" not found{hint}. Tracks: {}", ids.join(", ")));
            }
            tracks.push(id.to_string());
        }
    }
    Ok(tracks)
}

fn range(o: &serde_json::Map<String, Value>, p: &Project) -> Result<(i64, i64), String> {
    let m = p.meter();
    let from = match o.get("from") {
        Some(v) if !v.is_null() => parse_pos(v, m)?,
        _ => 0,
    };
    let to = match o.get("to") {
        Some(v) if !v.is_null() => parse_pos(v, m)?,
        _ => p.length.max(p.content_end()),
    };
    if to <= from {
        return Err(format!("range end {} must be after start {}", format_pos(to, m), format_pos(from, m)));
    }
    let secs = ticks_to_seconds((to - from) as f64, p.tempo);
    if secs > 1800.0 {
        return Err("range is longer than 30 minutes".into());
    }
    Ok((from, to))
}

fn stats_text(a: &analyze::Analysis) -> String {
    let bands: Vec<String> = a.bands.iter().map(|b| format!("{} {:.1}", b.name, b.db)).collect();
    let mut s = format!(
        "duration {:.2}s | integrated {:.1} LUFS (short-term max {:.1}, range {:.1}) | true peak {:.2} dBTP | sample peak {:.2} dBFS | RMS {:.1} dB | crest {:.1} dB\nstereo correlation {:.2} | clipped samples {} | spectral centroid {:.0} Hz | key estimate {} (confidence {:.2})\nband balance, dB relative to total: {}\n",
        a.duration_s, a.lufs_integrated, a.lufs_short_term_max, a.loudness_range_db, a.true_peak_db, a.peak_db, a.rms_db, a.crest_db, a.stereo_correlation, a.clipped_samples, a.spectral_centroid_hz, a.key_estimate, a.key_confidence, bands.join(", ")
    );
    for n in &a.notes {
        s.push_str(&format!("note: {n}\n"));
    }
    s
}

pub fn call(app: &Arc<App>, name: &str, args: &Value, actor: &str) -> ToolResult {
    let o = arg_obj(args)?;
    match name {
        "get_project" => {
            let p = app.project();
            Ok(ToolOut { text: summary::project_summary(&p), json: None, image: None })
        }
        "read" => {
            let id = o.get("id").and_then(|v| v.as_str()).ok_or("read needs \"id\" (a track, device or clip id)")?;
            let p = app.project();
            if let Some(t) = p.track(id) {
                return Ok(ToolOut::text(summary::track_text(&p, t)));
            }
            if let Some((t, c)) = p.find_clip(id) {
                return Ok(ToolOut::text(summary::clip_text(&p, t, c)));
            }
            if let Some((_, d)) = p.find_device(id) {
                return Ok(ToolOut::text(summary::device_text(d)));
            }
            let ids = p.all_ids();
            let hint = suggest(id, ids.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
            Err(format!("nothing has the id \"{id}\"{hint}. Call get_project to list ids."))
        }
        "describe" => {
            let topic = o.get("topic").and_then(|v| v.as_str()).unwrap_or("overview");
            summary::describe(topic).map(ToolOut::text)
        }
        "apply" => {
            let commands = o.get("commands").and_then(|v| v.as_array()).ok_or("apply needs \"commands\": an array of command objects")?;
            let label = o.get("label").and_then(|v| v.as_str()).unwrap_or("");
            let dry = o.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
            let exp = o.get("expected_revision").and_then(|v| v.as_u64());
            match app.apply(commands, actor, label, dry, exp) {
                Ok(v) => {
                    let mut text = if dry { format!("dry run ok ({} commands valid, nothing changed)\n", commands.len()) } else { format!("ok, revision {}\n", v["revision"]) };
                    if let Some(rs) = v["results"].as_array() {
                        for (i, r) in rs.iter().enumerate() {
                            if r.as_object().map(|m| !m.is_empty()).unwrap_or(false) {
                                text.push_str(&format!("{}: {}\n", i, r));
                            }
                        }
                    }
                    Ok(ToolOut { text, json: Some(v), image: None })
                }
                Err(e) => Err(format!("command {} failed: {}\nNothing was changed.", e.index, e.message)),
            }
        }
        "undo" => {
            let all = o.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
            let v = app.undo(actor, all)?;
            Ok(ToolOut { text: format!("{} (revision {})", v["undone"].as_str().unwrap_or("undone"), v["revision"]), json: Some(v), image: None })
        }
        "redo" => {
            let v = app.redo(actor)?;
            Ok(ToolOut { text: format!("{} (revision {})", v["redone"].as_str().unwrap_or("redone"), v["revision"]), json: Some(v), image: None })
        }
        "transport" => {
            let p = app.project();
            let m = p.meter();
            let action = o.get("action").and_then(|v| v.as_str()).ok_or("transport needs \"action\": play, stop, seek, loop or status")?;
            // the editor that made the move, when one did: it has moved its own engine already
            let by = o.get("session").and_then(|v| v.as_u64());
            match action {
                "play" => {
                    if let Some(v) = o.get("position").filter(|v| !v.is_null()) {
                        app.move_transport(Move::Seek(parse_pos(v, m)? as f64), by);
                    }
                    app.move_transport(Move::Play, by);
                }
                "stop" => app.move_transport(Move::Stop, by),
                "seek" => {
                    let v = o.get("position").ok_or("seek needs \"position\"")?;
                    app.move_transport(Move::Seek(parse_pos(v, m)? as f64), by);
                }
                "loop" => match (o.get("from").filter(|v| !v.is_null()), o.get("to").filter(|v| !v.is_null())) {
                    (Some(a), Some(b)) => {
                        let (a, b) = (parse_pos(a, m)?, parse_pos(b, m)?);
                        if b <= a {
                            return Err("loop end must be after loop start".into());
                        }
                        app.move_transport(Move::Loop(Some((a, b))), by);
                    }
                    (None, None) => app.move_transport(Move::Loop(None), by),
                    _ => return Err("loop needs both \"from\" and \"to\", or neither to clear it".into()),
                },
                "status" => {}
                other => return Err(format!("unknown transport action \"{other}\"; use play, stop, seek, loop or status")),
            }
            let t = app.transport_now();
            let lp = t.loop_range.map(|(a, b)| format!("{}..{}", format_pos(a, m), format_pos(b, m))).unwrap_or_else(|| "off".into());
            // each open web UI plays the song itself, following this transport
            let listeners = app.clients.load(std::sync::atomic::Ordering::Relaxed);
            let note = if listeners == 0 { " Nobody has the project open in Web DAW right now, so nobody hears it; render and analyze need an open editor too." } else { "" };
            Ok(ToolOut::text(format!("{} at {} | loop {} | {} listener(s).{}", if t.playing { "playing" } else { "stopped" }, format_pos(t.tick as i64, m), lp, listeners, note)))
        }
        "render" => {
            let p = app.project();
            let (from, to) = range(o, &p)?;
            let tracks = track_list(o, &p)?;
            let os = o.get("oversample").and_then(|v| v.as_u64()).map(|v| v as usize).unwrap_or_else(|| crate::render::default_oversample(&p));
            if ![1, 2, 4].contains(&os) {
                return Err("oversample must be 1, 2 or 4".into());
            }
            let sr = match o.get("sample_rate").and_then(|v| v.as_u64()) {
                Some(s) if (8000..=192000).contains(&s) => Some(s as u32),
                Some(s) => return Err(format!("sample_rate {s} is out of range 8000..192000")),
                None => None,
            };
            let depth_s = o.get("bit_depth").map(|v| v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string())).unwrap_or_else(|| "24".into());
            let depth = BitDepth::parse(&depth_s).ok_or("bit_depth must be \"16\", \"24\" or \"32f\"")?;
            let format = o.get("format").and_then(|v| v.as_str()).unwrap_or("wav");
            if !["wav", "flac", "mp3"].contains(&format) {
                return Err("format must be wav, flac or mp3".into());
            }
            let tail = o.get("tail").and_then(|v| v.as_f64()).unwrap_or(2.0).clamp(0.0, 30.0);
            let opts = RenderOpts { from, to, tail, oversample: os, sample_rate: sr, tracks: tracks.clone(), dry_master: o.get("dry_master").and_then(|v| v.as_bool()).unwrap_or(false) };
            let started = std::time::Instant::now();
            let r = app.render_in_browser(&opts)?;
            let elapsed = started.elapsed().as_secs_f64();
            let default_name = if tracks.is_empty() { crate::model::slugify(&p.name) } else { format!("{}-{}", crate::model::slugify(&p.name), tracks.join("+").replace('/', "-")) };
            let name = crate::model::slugify(o.get("name").and_then(|v| v.as_str()).unwrap_or(&default_name));
            let dir = app.dir.join("renders");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let wav_path = dir.join(format!("{name}.wav"));
            let bytes = wav::encode(&r.frames, r.sample_rate, depth, true);
            std::fs::write(&wav_path, &bytes).map_err(|e| format!("cannot write {}: {e}", wav_path.display()))?;
            let mut file = format!("{name}.wav");
            if format != "wav" {
                let out = dir.join(format!("{name}.{format}"));
                let mut cmd = std::process::Command::new("ffmpeg");
                cmd.arg("-y").arg("-loglevel").arg("error").arg("-i").arg(&wav_path);
                if format == "mp3" {
                    cmd.args(["-codec:a", "libmp3lame", "-b:a", "320k"]);
                }
                cmd.arg(&out);
                match cmd.output() {
                    Ok(res) if res.status.success() => file = format!("{name}.{format}"),
                    Ok(res) => return Err(format!("ffmpeg failed converting to {format}: {}. The WAV is at renders/{name}.wav", String::from_utf8_lossy(&res.stderr).trim())),
                    Err(_) => return Err(format!("ffmpeg is not installed on the server, so {format} is unavailable. The WAV is at renders/{name}.wav")),
                }
            }
            let a = analyze::analyze(&r.frames, r.sample_rate);
            let m = p.meter();
            let audio_secs = r.frames.len() as f64 / r.sample_rate as f64;
            let text = format!(
                "rendered {}..{} to renders/{} ({} Hz, {}, {}x oversampled) in {:.2}s ({:.0}x real time)\nfile: {}\nurl: {}/renders/{}\n{}",
                format_pos(from, m),
                format_pos(to, m),
                file,
                r.sample_rate,
                if format == "mp3" { "320 kbps".to_string() } else { format!("{depth_s}-bit") },
                os,
                elapsed,
                audio_secs / elapsed.max(1e-6),
                dir.join(&file).display(),
                app.base,
                file,
                stats_text(&a)
            );
            let url = format!("{}/renders/{file}", app.base);
            app.emit(json!({"type": "render", "file": file, "url": url, "actor": actor}));
            Ok(ToolOut { text, json: Some(json!({"file": file, "url": url, "path": dir.join(&file).display().to_string(), "seconds": elapsed, "analysis": a})), image: None })
        }
        "analyze" => {
            let p = app.project();
            let (from, to) = range(o, &p)?;
            let tracks = track_list(o, &p)?;
            let opts = RenderOpts { from, to, tail: 0.0, oversample: 1, sample_rate: None, tracks: tracks.clone(), dry_master: false };
            let r = app.render_in_browser(&opts)?;
            let a = analyze::analyze(&r.frames, r.sample_rate);
            let m = p.meter();
            let scope = if tracks.is_empty() { "full mix".to_string() } else { format!("tracks {}", tracks.join(", ")) };
            let text = format!("analysis of {} {}..{}\n{}", scope, format_pos(from, m), format_pos(to, m), stats_text(&a));
            let image = match o.get("image").and_then(|v| v.as_str()).unwrap_or("none") {
                "spectrogram" => Some(image::spectrogram(&r.frames, r.sample_rate as f64, 1000, 420)),
                "waveform" => Some(image::waveform(&r.frames, 1000, 300)),
                "none" => None,
                other => return Err(format!("image must be none, spectrogram or waveform, not \"{other}\"")),
            };
            Ok(ToolOut { text, json: Some(serde_json::to_value(&a).unwrap_or(Value::Null)), image })
        }
        "screenshot" => {
            let p = app.project();
            match o.get("clip").and_then(|v| v.as_str()) {
                Some(id) => {
                    let (t, c) = p.find_clip(id).ok_or_else(|| format!("clip \"{id}\" not found; call get_project to list clip ids"))?;
                    Ok(ToolOut { text: format!("piano roll of {id} ({} notes)", c.notes.len()), json: None, image: Some(image::piano_roll(&p, c, &t.color, 1000, 420)) })
                }
                None => Ok(ToolOut { text: format!("arrangement of \"{}\" ({} tracks)", p.name, p.tracks.len()), json: None, image: Some(image::arrangement(&p, 1200)) }),
            }
        }
        other => {
            let names: Vec<String> = tool_list().as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
            let hint = suggest(other, names.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
            Err(format!("unknown tool \"{other}\"{hint}. Tools: {}", names.join(", ")))
        }
    }
}
