//! The command bus. Every change to a project, from the UI or an agent, is one of these.

use crate::devices;
use crate::model::*;
use crate::time::*;
use serde::Serialize;
use serde_json::{json, Map, Value};

#[derive(Clone, Debug, Serialize)]
pub struct FieldDoc {
    pub name: &'static str,
    pub ty: &'static str,
    pub required: bool,
    pub desc: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommandDoc {
    pub cmd: &'static str,
    pub desc: &'static str,
    pub fields: Vec<FieldDoc>,
    pub example: &'static str,
}

fn f(name: &'static str, ty: &'static str, required: bool, desc: &'static str) -> FieldDoc {
    FieldDoc { name, ty, required, desc }
}

pub fn command_docs() -> Vec<CommandDoc> {
    let c = |cmd, desc, fields, example| CommandDoc { cmd, desc, fields, example };
    vec![
        c("set_project", "Change project settings.", vec![
            f("name", "string", false, "Project name"),
            f("tempo", "number", false, "BPM, 20..400"),
            f("time_sig", "string", false, "e.g. \"4/4\""),
            f("length", "duration", false, "Song length, e.g. \"32b\""),
        ], r#"{"cmd":"set_project","tempo":100,"length":"32b"}"#),
        c("add_track", "Add a track. Instrument tracks get an instrument device; bus tracks receive other tracks via `output` or sends.", vec![
            f("name", "string", true, "Display name; the id is derived from it (\"Lead Synth\" -> lead-synth)"),
            f("kind", "string", false, "instrument (default), audio or bus"),
            f("instrument", "string", false, "Instrument kind for instrument tracks: synth (default), drums, sampler, or an installed clap:<id> instrument"),
            f("sample", "string", false, "Sampler: one WAV path"),
            f("zones", "array|object", false, "Sampler: multi-sample map, see add_device"),
            f("preset", "string", false, "Instrument preset name (see describe device:<kind>)"),
            f("patch", "string", false, "A CLAP plugin's own preset: a name from describe \"patches:<kind>\" (e.g. \"Basses/Attack Bass\", or just the last part when unambiguous) or a path to one of its preset files. Loads the whole sound; params given alongside are applied on top"),
            f("params", "object", false, "Instrument param overrides"),
            f("volume_db", "number", false, "Fader, dB"),
            f("pan", "number", false, "-1 (left) .. 1 (right)"),
            f("output", "string", false, "Bus track id to route into; default master"),
            f("color", "string", false, "CSS colour"),
            f("index", "integer", false, "Position in the track list"),
        ], r#"{"cmd":"add_track","name":"Bass","instrument":"synth","preset":"saw_bass","volume_db":-6}"#),
        c("remove_track", "Delete a track and everything on it.", vec![f("track", "id", true, "Track id")], r#"{"cmd":"remove_track","track":"bass"}"#),
        c("set_track", "Change track settings.", vec![
            f("track", "id", true, "Track id"),
            f("name", "string", false, "Display name (the id does not change)"),
            f("volume_db", "number", false, "Fader, -70..12 dB"),
            f("pan", "number", false, "-1..1"),
            f("mute", "bool", false, ""),
            f("solo", "bool", false, ""),
            f("output", "string|null", false, "Bus id, or null for master"),
            f("color", "string", false, "CSS colour"),
            f("index", "integer", false, "Move to this position in the track list"),
        ], r#"{"cmd":"set_track","track":"bass","volume_db":-8,"pan":0.1}"#),
        c("add_device", "Add an effect to a track's chain, or replace the track's instrument.", vec![
            f("track", "id", true, "Track id (use \"master\" for the master chain)"),
            f("kind", "string", true, "Device kind (see describe devices)"),
            f("preset", "string", false, "Preset name"),
            f("patch", "string", false, "A CLAP plugin's own preset: a name from describe \"patches:<kind>\" (e.g. \"Basses/Attack Bass\", or just the last part when unambiguous) or a path to one of its preset files. Loads the whole sound; params given alongside are applied on top"),
            f("params", "object", false, "Param overrides; enum params accept labels, e.g. {\"mode\":\"tube\"}"),
            f("sidechain", "string", false, "Track id that keys this device (compressor)"),
            f("sample", "string", false, "WAV path relative to the project folder (sampler)"),
            f("zones", "array|object", false, "Sampler key/velocity map: an array of zones, or {\"folder\":\"samples/piano\",\"match\":\"optional text\"} to map every WAV in a folder. A zone is a path string or {path, root, lo, hi, vel_lo, vel_hi, layer, gain_db, tune}. Root note and velocity layer are read from file names (C3, F#2, vl2, v3, pp..fff) when not given; key ranges split halfway between roots and velocity layers share 1..127 evenly; zones that overlap alternate (round robin). null or [] clears"),
            f("index", "integer", false, "Position in the effect chain; default end"),
        ], r#"{"cmd":"add_device","track":"pad","kind":"compressor","preset":"pump","sidechain":"drums"}"#),
        c("remove_device", "Remove a device.", vec![f("device", "id", true, "Device id, e.g. pad/reverb")], r#"{"cmd":"remove_device","device":"pad/reverb"}"#),
        c("set_device", "Change device params or settings.", vec![
            f("device", "id", true, "Device id"),
            f("params", "object", false, "Params to change"),
            f("preset", "string", false, "Load a preset first (resets other params to defaults)"),
            f("patch", "string|null", false, "A CLAP plugin's own preset: a name from describe \"patches:<kind>\" (e.g. \"Basses/Attack Bass\", or just the last part when unambiguous) or a path to one of its preset files. Loads the whole sound; params given alongside are applied on top; null returns to the plugin's starting sound"),
            f("bypass", "bool", false, ""),
            f("sidechain", "string|null", false, "Key track id"),
            f("sample", "string|null", false, "Sample path"),
            f("zones", "array|object|null", false, "Sampler key/velocity map: an array of zones, or {\"folder\":\"samples/piano\",\"match\":\"optional text\"} to map every WAV in a folder. A zone is a path string or {path, root, lo, hi, vel_lo, vel_hi, layer, gain_db, tune}. Root note and velocity layer are read from file names (C3, F#2, vl2, v3, pp..fff) when not given; key ranges split halfway between roots and velocity layers share 1..127 evenly; zones that overlap alternate (round robin). null or [] clears"),
            f("index", "integer", false, "Move within the effect chain"),
        ], r#"{"cmd":"set_device","device":"bass/synth","params":{"cutoff":900,"resonance":0.3}}"#),
        c("set_send", "Send a track's post-fader signal to a bus. Sets the level if the send exists.", vec![
            f("track", "id", true, "Source track"),
            f("target", "id", true, "Bus track id"),
            f("gain_db", "number", false, "Send level, default -12"),
        ], r#"{"cmd":"set_send","track":"lead","target":"reverb-bus","gain_db":-10}"#),
        c("remove_send", "Remove a send.", vec![f("track", "id", true, ""), f("target", "id", true, "")], r#"{"cmd":"remove_send","track":"lead","target":"reverb-bus"}"#),
        c("add_clip", "Add a MIDI clip to an instrument track. Give notes as text, as objects, or as a step pattern.", vec![
            f("track", "id", true, "Track id"),
            f("start", "position", true, "Timeline position: \"bar.beat.tick\" (1-based) or beats as a number"),
            f("length", "duration", true, "e.g. \"4b\", \"1/2\", or beats"),
            f("name", "string", false, "Clip name; the id is <track>/<name>"),
            f("loop", "duration", false, "Repeat the first `loop` of content across the clip, e.g. write 1 bar and set length \"8b\", loop \"1b\""),
            f("notes", "notes", false, "Text: \"C2 1.1.0 1/8 v100; E2 1.2.0 1/8\" (pitch, position in clip, length, optional velocity; chords as C3+E3+G3). Or objects: [{\"pitch\":\"C2\",\"start\":0,\"length\":0.5,\"velocity\":100}]"),
            f("pattern", "object", false, "Step sequencer rows: {\"step\":\"1/16\",\"kick\":\"x...x...x...x...\",\"hat\":\"..x...x...x...x.\"}. x = hit, X = accent, o = ghost, anything else = rest. Keys are pitches or drum names."),
        ], r#"{"cmd":"add_clip","track":"drums","start":"1.1.0","length":"8b","loop":"1b","pattern":{"kick":"x...x...x...x...","snare":"....x.......x..."}}"#),
        c("remove_clip", "Delete a clip.", vec![f("clip", "id", true, "Clip id")], r#"{"cmd":"remove_clip","clip":"bass/verse"}"#),
        c("split_clip", "Cut a clip in two at a timeline position. A looped clip is flattened into plain notes first. Use with set_clip muted to comp takes.", vec![
            f("clip", "id", true, "Clip id"),
            f("at", "position", true, "Timeline position inside the clip"),
        ], r#"{"cmd":"split_clip","clip":"vocals/take1","at":"7.1.0"}"#),
        c("trim_clip", "Move the left edge of a clip while its content and its end stay where they are on the timeline: a later start cuts the beginning off (notes before it are removed, audio starts further into the file), an earlier start adds room in front. A looped clip is flattened into plain notes first.", vec![
            f("clip", "id", true, "Clip id"),
            f("start", "position", true, "New start, before the clip's end. An audio clip cannot start before its file does"),
        ], r#"{"cmd":"trim_clip","clip":"vocals/take1","start":"5.3.0"}"#),
        c("set_clip", "Move, resize, rename, mute or re-loop a clip; for audio clips also gain, offset, transpose, stretch and fades.", vec![
            f("clip", "id", true, "Clip id"),
            f("start", "position", false, ""),
            f("length", "duration", false, ""),
            f("name", "string", false, ""),
            f("loop", "duration|null", false, "null removes looping"),
            f("track", "id", false, "Move the clip to another track"),
            f("muted", "bool", false, "A muted clip stays in place but is silent"),
            f("gain_db", "number", false, "Audio clips only"),
            f("offset", "number", false, "Audio clips only: seconds to skip at the start of the file"),
            f("transpose", "number", false, "Audio clips only: semitones (changes speed)"),
            f("stretch", "number", false, "Audio clips only: time-stretch ratio 0.25..4, pitch preserved. The clip length is not changed"),
            f("fade_in", "number", false, "Audio clips only: seconds"),
            f("fade_out", "number", false, "Audio clips only: seconds"),
        ], r#"{"cmd":"set_clip","clip":"bass/verse","start":"9.1.0"}"#),
        c("duplicate_clip", "Copy a clip to another position (and optionally another track).", vec![
            f("clip", "id", true, "Source clip"),
            f("start", "position", true, "Where the copy starts"),
            f("track", "id", false, "Target track; default same track"),
            f("name", "string", false, "Name of the copy"),
            f("transpose", "integer", false, "Semitones to shift the copy's notes"),
        ], r#"{"cmd":"duplicate_clip","clip":"bass/verse","start":"9.1.0"}"#),
        c("paste_clip", "Insert a clip from its full data, as read from the project (cut, copy and paste).", vec![
            f("track", "id", true, "Target track, of the kind the clip needs"),
            f("start", "position", true, "Where the pasted clip starts"),
            f("data", "object", true, "A clip object as it appears in the project; its id and start are ignored"),
        ], r#"{"cmd":"paste_clip","track":"bass","start":"9.1.0","data":{"name":"verse","length":3840,"notes":[{"pitch":33,"start":0,"length":480,"velocity":100}]}}"#),
        c("add_notes", "Add notes to a clip.", vec![
            f("clip", "id", true, "Clip id"),
            f("notes", "notes", false, "Same formats as add_clip"),
            f("pattern", "object", false, "Same as add_clip"),
        ], r#"{"cmd":"add_notes","clip":"lead/hook","notes":"E4 1.1.0 1/4; G4 1.2.0 1/4; B4 1.3.0 1/2"}"#),
        c("set_notes", "Replace all notes in a clip.", vec![
            f("clip", "id", true, "Clip id"),
            f("notes", "notes", false, "Same formats as add_clip"),
            f("pattern", "object", false, "Same as add_clip"),
        ], r#"{"cmd":"set_notes","clip":"lead/hook","notes":"E4 1.1.0 1/4"}"#),
        c("remove_notes", "Remove notes from a clip, filtered by pitch and/or range. No filter removes all.", vec![
            f("clip", "id", true, "Clip id"),
            f("pitch", "pitch", false, "Only this pitch"),
            f("from", "position", false, "Notes starting at or after this position in the clip"),
            f("to", "position", false, "Notes starting before this position in the clip"),
        ], r#"{"cmd":"remove_notes","clip":"drums/beat","pitch":"hat"}"#),
        c("edit_notes", "Transform notes in a clip: transpose, velocity, quantize, shift, length. Filter as in remove_notes.", vec![
            f("clip", "id", true, "Clip id"),
            f("pitch", "pitch", false, "Only this pitch"),
            f("from", "position", false, ""),
            f("to", "position", false, ""),
            f("transpose", "integer", false, "Semitones"),
            f("velocity", "integer", false, "Set velocity 1..127"),
            f("velocity_scale", "number", false, "Multiply velocity"),
            f("quantize", "duration", false, "Snap starts to this grid, e.g. \"1/16\""),
            f("shift", "duration", false, "Move notes later (negative number of beats moves earlier)"),
            f("length", "duration", false, "Set note length"),
            f("length_scale", "number", false, "Multiply note length (e.g. 0.5 for staccato)"),
        ], r#"{"cmd":"edit_notes","clip":"lead/hook","transpose":12}"#),
        c("set_automation", "Set an automation lane on a track (replaces the lane). Values ramp linearly between points.", vec![
            f("track", "id", true, "Track id"),
            f("target", "string", true, "\"volume\" (dB), \"pan\", or \"<device id>:<param>\" e.g. \"pad/filter:cutoff\""),
            f("points", "array", true, "[[position, value], ...] or [{\"time\":..,\"value\":..,\"hold\":true}]"),
        ], r#"{"cmd":"set_automation","track":"pad","target":"pad/synth:cutoff","points":[["1.1.0",300],["9.1.0",4000]]}"#),
        c("clear_automation", "Remove an automation lane.", vec![f("track", "id", true, ""), f("target", "string", true, "")], r#"{"cmd":"clear_automation","track":"pad","target":"volume"}"#),
        c("add_audio_clip", "Place a WAV file on an audio track. The file must be inside the project folder.", vec![
            f("track", "id", true, "Audio track id"),
            f("path", "string", true, "WAV path relative to the project folder"),
            f("start", "position", true, ""),
            f("length", "duration", false, "Default: the file's length"),
            f("offset", "number", false, "Seconds to skip at the start of the file"),
            f("gain_db", "number", false, ""),
            f("transpose", "number", false, "Semitones (changes speed)"),
            f("stretch", "number", false, "Time-stretch ratio 0.25..4 with pitch preserved (2 = twice as long)"),
            f("fade_in", "number", false, "Seconds"),
            f("fade_out", "number", false, "Seconds"),
            f("name", "string", false, ""),
        ], r#"{"cmd":"add_audio_clip","track":"vocals","path":"audio/take1.wav","start":"5.1.0"}"#),
    ]
}

// ------------------------------------------------------------------- helpers

type R<T> = Result<T, String>;

fn obj(cmd: &Value) -> R<&Map<String, Value>> {
    cmd.as_object().ok_or_else(|| "each command must be a JSON object with a \"cmd\" field".to_string())
}

fn check_keys(o: &Map<String, Value>, doc: &CommandDoc) -> R<()> {
    for k in o.keys() {
        if k == "cmd" || k.starts_with("__") {
            continue;
        }
        if !doc.fields.iter().any(|f| f.name == k) {
            let names: Vec<String> = doc.fields.iter().map(|f| f.name.to_string()).collect();
            let hint = suggest(k, names.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
            return Err(format!("{} has no field \"{}\"{}. Fields: {}", doc.cmd, k, hint, names.join(", ")));
        }
    }
    for fd in &doc.fields {
        if fd.required && !o.contains_key(fd.name) {
            return Err(format!("{} requires \"{}\" ({}). Example: {}", doc.cmd, fd.name, fd.ty, doc.example));
        }
    }
    Ok(())
}

fn get_str<'a>(o: &'a Map<String, Value>, k: &str) -> R<&'a str> {
    o.get(k).and_then(|v| v.as_str()).ok_or_else(|| format!("\"{k}\" must be a string"))
}

fn opt_str<'a>(o: &'a Map<String, Value>, k: &str) -> R<Option<&'a str>> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("\"{k}\" must be a string")),
    }
}

fn opt_f64(o: &Map<String, Value>, k: &str, min: f64, max: f64) -> R<Option<f64>> {
    match o.get(k) {
        None => Ok(None),
        Some(v) => {
            let x = v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).ok_or_else(|| format!("\"{k}\" must be a number"))?;
            if x < min || x > max {
                return Err(format!("\"{k}\" = {x} is out of range {min}..{max}"));
            }
            Ok(Some(x))
        }
    }
}

fn opt_bool(o: &Map<String, Value>, k: &str) -> R<Option<bool>> {
    match o.get(k) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("\"{k}\" must be true or false")),
    }
}

fn track_idx(p: &Project, id: &str) -> R<usize> {
    p.tracks.iter().position(|t| t.id == id).ok_or_else(|| {
        let ids: Vec<String> = p.tracks.iter().map(|t| t.id.clone()).collect();
        let hint = suggest(id, ids.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
        format!("track \"{id}\" not found{hint}. Tracks: {}", ids.join(", "))
    })
}

/// The notes a clip plays, with its loop written out.
fn flat_notes(clip: &Clip) -> Vec<Note> {
    let loop_len = clip.loop_length.filter(|l| *l > 0).unwrap_or(clip.length);
    let mut flat = vec![];
    let mut base = 0;
    while base < clip.length {
        for n in &clip.notes {
            let s = base + n.start;
            if n.start >= loop_len || s >= clip.length {
                break;
            }
            flat.push(Note { start: s, length: n.length.min(clip.length - s), ..*n });
        }
        base += loop_len;
    }
    flat
}

fn clip_loc(p: &Project, id: &str) -> R<(usize, usize)> {
    for (ti, t) in p.tracks.iter().enumerate() {
        if let Some(ci) = t.clips.iter().position(|c| c.id == id) {
            return Ok((ti, ci));
        }
    }
    let ids: Vec<String> = p.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.id.clone())).collect();
    let hint = suggest(id, ids.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
    let list = if ids.len() <= 40 { format!(" Clips: {}", ids.join(", ")) } else { String::new() };
    Err(format!("clip \"{id}\" not found{hint}.{list}"))
}

/// Returns (track index, None for the instrument slot or Some(effect index)).
fn device_loc(p: &Project, id: &str) -> R<(usize, Option<usize>)> {
    for (ti, t) in p.tracks.iter().enumerate() {
        if t.instrument.as_ref().map(|d| d.id == id).unwrap_or(false) {
            return Ok((ti, None));
        }
        if let Some(i) = t.effects.iter().position(|d| d.id == id) {
            return Ok((ti, Some(i)));
        }
    }
    let ids: Vec<String> = p.tracks.iter().flat_map(|t| t.devices().map(|d| d.id.clone())).collect();
    let hint = suggest(id, ids.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
    Err(format!("device \"{id}\" not found{hint}. Devices: {}", ids.join(", ")))
}

fn device_at(p: &mut Project, loc: (usize, Option<usize>)) -> &mut Device {
    match loc.1 {
        None => p.tracks[loc.0].instrument.as_mut().unwrap(),
        Some(i) => &mut p.tracks[loc.0].effects[i],
    }
}

fn make_device(p: &Project, track_id: &str, kind: &str, o: &Map<String, Value>) -> R<Device> {
    let spec = devices::spec(kind).ok_or_else(|| {
        let kinds: Vec<String> = devices::kinds().iter().map(|s| s.to_string()).collect();
        let hint = suggest(kind, kinds.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
        format!("unknown device kind \"{kind}\"{hint}. Kinds: {}", kinds.join(", "))
    })?;
    let mut d = Device { id: unique_id(&format!("{track_id}/{}", if kind.starts_with("clap:") { plugin_short_name(kind) } else { kind.to_string() }), &p.all_ids()), kind: kind.to_string(), params: spec.defaults(), bypass: false, sidechain: None, sample: None, zones: vec![], state: None, patch: None };
    apply_device_fields(p, &mut d, o)?;
    Ok(d)
}

fn apply_device_fields(p: &Project, d: &mut Device, o: &Map<String, Value>) -> R<()> {
    let spec = devices::spec(&d.kind).ok_or("unknown device kind")?;
    if let Some(name) = opt_str(o, "preset")? {
        let preset = spec.presets.iter().find(|pr| pr.0 == name).ok_or_else(|| {
            let names: Vec<&str> = spec.presets.iter().map(|pr| pr.0).collect();
            format!("{} has no preset \"{}\". Presets: {}", d.kind, name, if names.is_empty() { "(none)".to_string() } else { names.join(", ") })
        })?;
        d.params = spec.defaults();
        for (k, v) in &preset.1 {
            d.params.insert(k.to_string(), *v);
        }
    }
    if o.contains_key("patch") {
        if let Some(e) = o.get("__patch_error").and_then(|e| e.as_str()) {
            return Err(e.to_string());
        }
        match o.get("patch") {
            Some(Value::Null) => {
                // back to the plugin's own starting state
                if d.state.take().is_some() {
                    d.params = spec.defaults();
                }
                d.patch = None;
            }
            Some(Value::String(_)) => {
                // the store loads the patch in the plugin and hands over what it produced
                let loaded = o.get("__patch").and_then(|v| v.as_object()).ok_or("a patch can only be loaded by a running server or `daw call`: it needs the plugin")?;
                let state = loaded.get("state").and_then(|v| v.as_str()).ok_or("patch state missing")?;
                d.state = Some(safe_path(state)?);
                d.patch = loaded.get("name").and_then(|v| v.as_str()).map(|s| s.to_string());
                d.params = spec.defaults();
                if let Some(values) = loaded.get("params").and_then(|v| v.as_object()) {
                    for (k, v) in values {
                        if let (Some(ps), Some(x)) = (spec.param(k), v.as_f64()) {
                            d.params.insert(k.clone(), x.clamp(ps.min, ps.max));
                        }
                    }
                }
            }
            _ => return Err("\"patch\" must be a patch name, a preset file path, or null".into()),
        }
    }
    if let Some(params) = o.get("params") {
        let params = params.as_object().ok_or("\"params\" must be an object of name: value")?;
        for (k, v) in params {
            let x = spec.resolve(k, v)?;
            d.params.insert(k.clone(), x);
        }
    }
    if let Some(b) = opt_bool(o, "bypass")? {
        d.bypass = b;
    }
    if o.contains_key("sidechain") {
        d.sidechain = match opt_str(o, "sidechain")? {
            Some(t) => {
                track_idx(p, t)?;
                Some(t.to_string())
            }
            None => None,
        };
    }
    if o.contains_key("sample") {
        d.sample = opt_str(o, "sample")?.map(safe_path).transpose()?;
    }
    if let Some(z) = o.get("zones") {
        if d.kind != "sampler" {
            return Err(format!("\"zones\" applies to the sampler; {} is a {}", d.id, d.kind));
        }
        d.zones = parse_zones(z)?;
    }
    Ok(())
}

/// Root note and velocity layer encoded in a sample file name, e.g. "FMPiano_C3_vl2.wav".
pub fn parse_sample_name(path: &str) -> (Option<u8>, Option<u32>) {
    let name = path.rsplit('/').next().unwrap_or(path);
    let stem = name.rsplit_once('.').map(|x| x.0).unwrap_or(name);
    let mut root = None;
    let mut layer = None;
    for tok in stem.split(|c: char| !(c.is_ascii_alphanumeric() || c == '#')) {
        let t = tok.to_ascii_lowercase();
        let b = t.as_bytes();
        // note name: letter, optional accidental, one octave digit
        let is_note = (b.len() == 2 || b.len() == 3) && (b'a'..=b'g').contains(&b[0]) && b[b.len() - 1].is_ascii_digit() && (b.len() == 2 || b[1] == b'#' || b[1] == b'b' || b[1] == b's');
        if is_note && root.is_none() {
            let fixed = format!("{}{}", t[..1].to_ascii_uppercase(), t[1..].replace('s', "#"));
            root = parse_pitch(&fixed).ok();
            continue;
        }
        let num = |p: &str| t.strip_prefix(p).filter(|r| !r.is_empty() && r.bytes().all(|c| c.is_ascii_digit())).and_then(|r| r.parse::<u32>().ok());
        if let Some(n) = num("vl").or_else(|| num("vel")).or_else(|| num("v")) {
            layer = Some(n);
        } else if let Some(i) = ["ppp", "pp", "p", "mp", "mf", "f", "ff", "fff"].iter().position(|d| *d == t) {
            layer = Some(i as u32);
        } else if let Some(i) = ["soft", "medium", "loud"].iter().position(|d| *d == t) {
            layer = Some(i as u32);
        }
    }
    (root, layer)
}

/// The WAV files in a project folder (optionally only those whose name contains `filter`),
/// as project-relative paths in name order.
pub fn folder_zones(project_dir: &std::path::Path, folder: &str, filter: Option<&str>) -> R<Vec<String>> {
    let folder = safe_path(folder)?;
    let rd = std::fs::read_dir(project_dir.join(&folder)).map_err(|e| format!("cannot read folder \"{folder}\": {e}"))?;
    let want = filter.map(|f| f.to_ascii_lowercase());
    let mut names: Vec<String> = rd.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.to_ascii_lowercase().ends_with(".wav") && want.as_ref().map(|w| n.to_ascii_lowercase().contains(w)).unwrap_or(true)).collect();
    names.sort();
    if names.is_empty() {
        return Err(format!("no matching .wav files in \"{folder}\""));
    }
    Ok(names.into_iter().map(|n| format!("{folder}/{n}")).collect())
}

fn parse_zones(v: &Value) -> R<Vec<Zone>> {
    let list = match v {
        Value::Null => return Ok(vec![]),
        Value::Array(a) => a,
        Value::Object(o) if o.contains_key("folder") => {
            // the store resolves the folder; what it found wrong comes back here
            return Err(o.get("__error").and_then(|e| e.as_str()).unwrap_or("a zones folder can only be resolved by a running server or `daw call`; pass an array of zones here").to_string());
        }
        _ => return Err("\"zones\" must be an array of zones, {\"folder\":...}, or null".into()),
    };
    if list.len() > 512 {
        return Err("at most 512 zones".into());
    }
    struct Raw {
        path: String,
        root: u8,
        lo: Option<u8>,
        hi: Option<u8>,
        vel: (Option<u8>, Option<u8>),
        layer: Option<u32>,
        gain_db: f64,
        tune: f64,
    }
    let pitch = |o: &Map<String, Value>, k: &str| -> R<Option<u8>> {
        match o.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => parse_pitch(s).map(Some),
            Some(Value::Number(n)) => n.as_u64().filter(|n| *n <= 127).map(|n| Some(n as u8)).ok_or_else(|| format!("zone \"{k}\" must be a note name or 0..127")),
            Some(_) => Err(format!("zone \"{k}\" must be a note name or 0..127")),
        }
    };
    let mut raw = vec![];
    for item in list {
        let empty = Map::new();
        let (path, o) = match item {
            Value::String(s) => (s.as_str(), &empty),
            Value::Object(o) => (o.get("path").and_then(|p| p.as_str()).ok_or("each zone needs a \"path\"")?, o),
            _ => return Err("each zone must be a path string or an object with \"path\"".into()),
        };
        const KEYS: [&str; 9] = ["path", "root", "lo", "hi", "vel_lo", "vel_hi", "layer", "gain_db", "tune"];
        if let Some(bad) = o.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return Err(format!("zone has no field \"{bad}\". Fields: {}", KEYS.join(", ")));
        }
        let path = safe_path(path)?;
        let (name_root, name_layer) = parse_sample_name(&path);
        let vel = |k: &str| opt_f64(o, k, 1.0, 127.0).map(|v| v.map(|x| x.round() as u8));
        raw.push(Raw {
            root: pitch(o, "root")?.or(name_root).unwrap_or(60),
            lo: pitch(o, "lo")?,
            hi: pitch(o, "hi")?,
            vel: (vel("vel_lo")?, vel("vel_hi")?),
            layer: opt_f64(o, "layer", 0.0, 1000.0)?.map(|l| l as u32).or(name_layer),
            gain_db: opt_f64(o, "gain_db", -60.0, 36.0)?.unwrap_or(0.0),
            tune: opt_f64(o, "tune", -100.0, 100.0)?.unwrap_or(0.0),
            path,
        });
    }
    // velocity: zones without an explicit range share 1..127 evenly by layer, softest first
    let mut layers: Vec<u32> = raw.iter().filter(|r| r.vel == (None, None)).filter_map(|r| r.layer).collect();
    layers.sort();
    layers.dedup();
    let vels: Vec<(u8, u8)> = raw
        .iter()
        .map(|r| match (r.vel, r.layer.and_then(|l| layers.iter().position(|x| *x == l))) {
            ((None, None), Some(i)) if layers.len() > 1 => ((i * 127 / layers.len() + 1) as u8, ((i + 1) * 127 / layers.len()) as u8),
            ((lo, hi), _) => (lo.unwrap_or(1), hi.unwrap_or(127)),
        })
        .collect();
    // keys: within one velocity range, split halfway between neighbouring roots
    let mut zones = vec![];
    for (i, r) in raw.iter().enumerate() {
        let mut roots: Vec<u8> = raw.iter().zip(&vels).filter(|(o, v)| **v == vels[i] && o.lo.is_none() && o.hi.is_none()).map(|(o, _)| o.root).collect();
        roots.sort();
        roots.dedup();
        let (auto_lo, auto_hi) = match roots.iter().position(|x| *x == r.root) {
            Some(k) => (if k == 0 { 0 } else { (roots[k - 1] as u16 + r.root as u16) as u8 / 2 + 1 }, if k + 1 == roots.len() { 127 } else { ((r.root as u16 + roots[k + 1] as u16) / 2) as u8 }),
            None => (0, 127),
        };
        let (lo, hi) = match (r.lo, r.hi) {
            (None, None) => (auto_lo, auto_hi),
            (lo, hi) => (lo.unwrap_or(0), hi.unwrap_or(127)),
        };
        let (vel_lo, vel_hi) = vels[i];
        if lo > hi || vel_lo > vel_hi {
            return Err(format!("zone {} has an empty range (keys {lo}..{hi}, velocity {vel_lo}..{vel_hi})", r.path));
        }
        zones.push(Zone { path: r.path.clone(), root: r.root, lo, hi, vel_lo, vel_hi, gain_db: r.gain_db, tune: r.tune });
    }
    Ok(zones)
}

/// Project-relative paths only: no absolute paths and no "..".
pub fn safe_path(s: &str) -> R<String> {
    let s = s.trim().replace('\\', "/");
    if s.is_empty() || s.starts_with('/') || s.split('/').any(|part| part == ".." || part.is_empty()) || s.contains(':') {
        return Err(format!("path \"{s}\" must be relative to the project folder, without \"..\""));
    }
    Ok(s)
}

fn would_cycle(p: &Project, from: &str, to: &str) -> bool {
    // does `to` already feed (directly or not) into `from`?
    let mut stack = vec![to.to_string()];
    let mut seen = vec![];
    while let Some(id) = stack.pop() {
        if id == from {
            return true;
        }
        if seen.contains(&id) {
            continue;
        }
        seen.push(id.clone());
        if let Some(t) = p.track(&id) {
            if let Some(o) = &t.output {
                stack.push(o.clone());
            }
            for s in &t.sends {
                stack.push(s.target.clone());
            }
        }
    }
    false
}

fn check_bus(p: &Project, from: &str, target: &str) -> R<()> {
    let ti = track_idx(p, target)?;
    if p.tracks[ti].kind != TrackKind::Bus {
        return Err(format!("\"{target}\" is not a bus track; create one with add_track kind \"bus\""));
    }
    if target == from || would_cycle(p, from, target) {
        return Err(format!("routing \"{from}\" into \"{target}\" would create a feedback loop"));
    }
    Ok(())
}

pub fn parse_notes(v: &Value, m: Meter) -> R<Vec<Note>> {
    let mut out = vec![];
    match v {
        Value::String(s) => {
            for line in s.split([';', '\n']) {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let tok: Vec<&str> = line.split_whitespace().collect();
                if tok.len() < 3 {
                    return Err(format!("note \"{line}\" needs pitch, position and length, e.g. \"C2 1.1.0 1/8 v100\""));
                }
                // text positions are always bar.beat.tick relative to the clip start ("1.1.0" = clip start)
                let start = parse_pos_str(tok[1], m)?;
                let length = parse_dur_str(tok[2], m)?;
                let mut vel = 100u8;
                if let Some(t) = tok.get(3) {
                    let n = t.trim_start_matches('v');
                    vel = n.parse::<u8>().map_err(|_| format!("invalid velocity \"{t}\" in \"{line}\"; use v1..v127"))?.clamp(1, 127);
                }
                for ps in tok[0].split('+') {
                    out.push(Note { pitch: parse_pitch(ps)?, start, length, velocity: vel });
                }
            }
        }
        Value::Array(items) => {
            for it in items {
                match it {
                    Value::String(_) => out.extend(parse_notes(it, m)?),
                    Value::Array(a) if a.len() >= 3 => {
                        let vel = a.get(3).and_then(|x| x.as_u64()).unwrap_or(100).clamp(1, 127) as u8;
                        out.push(Note { pitch: pitch_from_value(&a[0])?, start: note_pos(&a[1], m)?, length: parse_dur(&a[2], m)?, velocity: vel });
                    }
                    Value::Object(o) => {
                        let pitch = pitch_from_value(o.get("pitch").ok_or("note object needs \"pitch\"")?)?;
                        let start = note_pos(o.get("start").ok_or("note object needs \"start\"")?, m)?;
                        let length = parse_dur(o.get("length").ok_or("note object needs \"length\"")?, m)?;
                        let vel = o.get("velocity").and_then(|x| x.as_u64()).unwrap_or(100).clamp(1, 127) as u8;
                        out.push(Note { pitch, start, length, velocity: vel });
                    }
                    _ => return Err(format!("invalid note {it}; use \"C2 1.1.0 1/8\" or {{\"pitch\":\"C2\",\"start\":0,\"length\":0.5}}")),
                }
            }
        }
        _ => return Err("\"notes\" must be a string or an array".to_string()),
    }
    for n in &out {
        if n.start < 0 || n.length <= 0 {
            return Err(format!("note {} has a negative start or zero length", pitch_name(n.pitch)));
        }
    }
    Ok(out)
}

fn note_pos(v: &Value, m: Meter) -> R<i64> {
    parse_pos(v, m)
}

fn parse_pattern(v: &Value, m: Meter) -> R<Vec<Note>> {
    let o = v.as_object().ok_or("\"pattern\" must be an object like {\"step\":\"1/16\",\"kick\":\"x...x...\"}")?;
    let step = match o.get("step") {
        Some(s) => parse_dur(s, m)?,
        None => PPQ / 4,
    };
    if step <= 0 {
        return Err("pattern step must be positive".into());
    }
    let mut out = vec![];
    for (k, row) in o {
        if k == "step" {
            continue;
        }
        let pitch = parse_pitch(k)?;
        let row = row.as_str().ok_or_else(|| format!("pattern row \"{k}\" must be a string like \"x...x...\""))?;
        let mut i = 0;
        for ch in row.chars() {
            if ch.is_whitespace() || ch == '|' {
                continue;
            }
            let vel = match ch {
                'x' => Some(100),
                'X' => Some(127),
                'o' => Some(60),
                _ => None,
            };
            if let Some(velocity) = vel {
                out.push(Note { pitch, start: i * step, length: step, velocity });
            }
            i += 1;
        }
    }
    Ok(out)
}

fn notes_from(o: &Map<String, Value>, m: Meter) -> R<Vec<Note>> {
    let mut notes = vec![];
    if let Some(v) = o.get("notes") {
        notes.extend(parse_notes(v, m)?);
    }
    if let Some(v) = o.get("pattern") {
        notes.extend(parse_pattern(v, m)?);
    }
    Ok(notes)
}

fn sort_notes(notes: &mut Vec<Note>) {
    notes.sort_by(|a, b| a.start.cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    notes.dedup_by(|a, b| a.start == b.start && a.pitch == b.pitch);
}

fn note_filter(o: &Map<String, Value>, m: Meter) -> R<impl Fn(&Note) -> bool> {
    let pitch = match o.get("pitch") {
        Some(v) => Some(pitch_from_value(v)?),
        None => None,
    };
    let from = match o.get("from") {
        Some(v) => Some(parse_pos(v, m)?),
        None => None,
    };
    let to = match o.get("to") {
        Some(v) => Some(parse_pos(v, m)?),
        None => None,
    };
    Ok(move |n: &Note| pitch.map(|p| n.pitch == p).unwrap_or(true) && from.map(|f| n.start >= f).unwrap_or(true) && to.map(|t| n.start < t).unwrap_or(true))
}

const COLORS: [&str; 10] = ["#ff5fa2", "#5fd4ff", "#ffb347", "#9d7bff", "#5fffb0", "#ff6b6b", "#ffe66d", "#4ecdc4", "#c77dff", "#7bd389"];

// ---------------------------------------------------------------- apply one

/// Apply one command to the project. Returns a small result object (ids created etc.).
pub fn apply_command(p: &mut Project, cmd: &Value) -> R<Value> {
    let o = obj(cmd)?;
    let name = o.get("cmd").and_then(|v| v.as_str()).ok_or("command is missing the \"cmd\" field")?;
    let docs = command_docs();
    let doc = docs.iter().find(|d| d.cmd == name).ok_or_else(|| {
        let names: Vec<String> = docs.iter().map(|d| d.cmd.to_string()).collect();
        let hint = suggest(name, names.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
        format!("unknown command \"{name}\"{hint}. Commands: {}", names.join(", "))
    })?;
    check_keys(o, doc)?;
    let m = p.meter();

    match name {
        "set_project" => {
            if let Some(n) = opt_str(o, "name")? {
                p.name = n.to_string();
            }
            if let Some(t) = opt_f64(o, "tempo", 20.0, 400.0)? {
                p.tempo = t;
            }
            if let Some(ts) = opt_str(o, "time_sig")? {
                let (a, b) = ts.split_once('/').ok_or("time_sig must look like \"4/4\"")?;
                let a: u32 = a.trim().parse().map_err(|_| "time_sig must look like \"4/4\"")?;
                let b: u32 = b.trim().parse().map_err(|_| "time_sig must look like \"4/4\"")?;
                if !(1..=32).contains(&a) || ![1, 2, 4, 8, 16].contains(&b) {
                    return Err("time_sig numerator must be 1..32 and denominator 1, 2, 4, 8 or 16".into());
                }
                p.time_sig = [a, b];
            }
            if let Some(l) = o.get("length") {
                let l = parse_dur(l, p.meter())?;
                if l <= 0 {
                    return Err("length must be positive".into());
                }
                p.length = l;
            }
            Ok(json!({}))
        }
        "add_track" => {
            let tname = get_str(o, "name")?;
            let kind = match opt_str(o, "kind")?.unwrap_or("instrument") {
                "instrument" => TrackKind::Instrument,
                "audio" => TrackKind::Audio,
                "bus" => TrackKind::Bus,
                other => return Err(format!("track kind \"{other}\" is not valid; use instrument, audio or bus")),
            };
            let id = unique_id(&slugify(tname), &p.all_ids());
            let mut t = Track::new(&id, tname, kind);
            t.color = opt_str(o, "color")?.map(|s| s.to_string()).unwrap_or_else(|| COLORS[p.tracks.len() % COLORS.len()].to_string());
            if let Some(v) = opt_f64(o, "volume_db", -70.0, 12.0)? {
                t.volume_db = v;
            }
            if let Some(v) = opt_f64(o, "pan", -1.0, 1.0)? {
                t.pan = v;
            }
            if let Some(out) = opt_str(o, "output")? {
                if out != "master" {
                    check_bus(p, &id, out)?;
                    t.output = Some(out.to_string());
                }
            }
            if kind == TrackKind::Instrument {
                let ik = opt_str(o, "instrument")?.unwrap_or("synth");
                let spec = devices::spec(ik).filter(|s| s.instrument).ok_or_else(|| format!("\"{ik}\" is not an instrument; use synth, drums, sampler or an installed clap:<id> instrument"))?;
                let mut sub = Map::new();
                for k in ["preset", "patch", "__patch", "__patch_error", "params", "sample", "zones"] {
                    if let Some(v) = o.get(k) {
                        sub.insert(k.to_string(), v.clone());
                    }
                }
                let mut d = Device { id: format!("{id}/{}", if ik.starts_with("clap:") { plugin_short_name(ik) } else { ik.to_string() }), kind: spec.kind.to_string(), params: spec.defaults(), bypass: false, sidechain: None, sample: None, zones: vec![], state: None, patch: None };
                apply_device_fields(p, &mut d, &sub)?;
                t.instrument = Some(d);
            } else if o.contains_key("instrument") || o.contains_key("preset") || o.contains_key("patch") || o.contains_key("params") {
                return Err("instrument, preset, patch and params only apply to instrument tracks".into());
            }
            // keep the master last
            let master_pos = p.tracks.iter().position(|t| t.kind == TrackKind::Master).unwrap_or(p.tracks.len());
            let idx = match o.get("index").and_then(|v| v.as_u64()) {
                Some(i) => (i as usize).min(master_pos),
                None => master_pos,
            };
            p.tracks.insert(idx, t);
            Ok(json!({ "track": id }))
        }
        "remove_track" => {
            let id = get_str(o, "track")?;
            let ti = track_idx(p, id)?;
            if p.tracks[ti].kind == TrackKind::Master {
                return Err("the master track cannot be removed".into());
            }
            p.tracks.remove(ti);
            for t in p.tracks.iter_mut() {
                if t.output.as_deref() == Some(id) {
                    t.output = None;
                }
                t.sends.retain(|s| s.target != id);
                for d in t.devices_mut() {
                    if d.sidechain.as_deref() == Some(id) {
                        d.sidechain = None;
                    }
                }
            }
            Ok(json!({}))
        }
        "set_track" => {
            let id = get_str(o, "track")?.to_string();
            let ti = track_idx(p, &id)?;
            if o.contains_key("output") {
                let out = opt_str(o, "output")?.filter(|s| *s != "master");
                if p.tracks[ti].kind == TrackKind::Master {
                    return Err("the master track has no output".into());
                }
                if let Some(out) = out {
                    check_bus(p, &id, out)?;
                }
                p.tracks[ti].output = out.map(|s| s.to_string());
            }
            let vol = opt_f64(o, "volume_db", -70.0, 12.0)?;
            let pan = opt_f64(o, "pan", -1.0, 1.0)?;
            let mute = opt_bool(o, "mute")?;
            let solo = opt_bool(o, "solo")?;
            let t = &mut p.tracks[ti];
            if let Some(n) = opt_str(o, "name")? {
                t.name = n.to_string();
            }
            if let Some(c) = opt_str(o, "color")? {
                t.color = c.to_string();
            }
            if let Some(v) = vol {
                t.volume_db = v;
            }
            if let Some(v) = pan {
                t.pan = v;
            }
            if let Some(v) = mute {
                t.mute = v;
            }
            if let Some(v) = solo {
                t.solo = v;
            }
            if let Some(i) = o.get("index").and_then(|v| v.as_u64()) {
                if p.tracks[ti].kind == TrackKind::Master {
                    return Err("the master track cannot be moved".into());
                }
                let t = p.tracks.remove(ti);
                let master_pos = p.tracks.iter().position(|t| t.kind == TrackKind::Master).unwrap_or(p.tracks.len());
                p.tracks.insert((i as usize).min(master_pos), t);
            }
            Ok(json!({}))
        }
        "add_device" => {
            let tid = get_str(o, "track")?.to_string();
            let ti = track_idx(p, &tid)?;
            let kind = get_str(o, "kind")?;
            let d = make_device(p, &tid, kind, o)?;
            let id = d.id.clone();
            let spec = devices::spec(kind).unwrap();
            let t = &mut p.tracks[ti];
            if spec.instrument {
                if t.kind != TrackKind::Instrument {
                    return Err(format!("\"{kind}\" is an instrument and \"{tid}\" is not an instrument track"));
                }
                t.instrument = Some(d);
            } else {
                let idx = o.get("index").and_then(|v| v.as_u64()).map(|i| (i as usize).min(t.effects.len())).unwrap_or(t.effects.len());
                t.effects.insert(idx, d);
            }
            Ok(json!({ "device": id }))
        }
        "remove_device" => {
            let id = get_str(o, "device")?;
            let (ti, slot) = device_loc(p, id)?;
            match slot {
                None => return Err("a track's instrument cannot be removed; replace it with add_device or remove the track".into()),
                Some(i) => {
                    p.tracks[ti].effects.remove(i);
                }
            }
            let prefix = format!("{id}:");
            p.tracks[ti].automation.retain(|l| !l.target.starts_with(&prefix));
            Ok(json!({}))
        }
        "set_device" => {
            let id = get_str(o, "device")?;
            let loc = device_loc(p, id)?;
            let mut d = device_at(p, loc).clone();
            apply_device_fields(p, &mut d, o)?;
            *device_at(p, loc) = d;
            if let (Some(i), Some(from)) = (o.get("index").and_then(|v| v.as_u64()), loc.1) {
                let fx = &mut p.tracks[loc.0].effects;
                let d = fx.remove(from);
                let to = (i as usize).min(fx.len());
                fx.insert(to, d);
            }
            Ok(json!({}))
        }
        "set_send" => {
            let tid = get_str(o, "track")?.to_string();
            let ti = track_idx(p, &tid)?;
            let target = get_str(o, "target")?.to_string();
            if p.tracks[ti].kind == TrackKind::Master {
                return Err("the master track cannot send".into());
            }
            check_bus(p, &tid, &target)?;
            let gain = opt_f64(o, "gain_db", -70.0, 12.0)?.unwrap_or(-12.0);
            let t = &mut p.tracks[ti];
            match t.sends.iter_mut().find(|s| s.target == target) {
                Some(s) => s.gain_db = gain,
                None => t.sends.push(Send { target, gain_db: gain }),
            }
            Ok(json!({}))
        }
        "remove_send" => {
            let ti = track_idx(p, get_str(o, "track")?)?;
            let target = get_str(o, "target")?;
            let before = p.tracks[ti].sends.len();
            p.tracks[ti].sends.retain(|s| s.target != target);
            if p.tracks[ti].sends.len() == before {
                return Err(format!("no send to \"{target}\" on this track"));
            }
            Ok(json!({}))
        }
        "add_clip" => {
            let tid = get_str(o, "track")?.to_string();
            let ti = track_idx(p, &tid)?;
            if p.tracks[ti].kind != TrackKind::Instrument {
                return Err(format!("\"{tid}\" is not an instrument track; MIDI clips need one (use add_audio_clip for audio tracks)"));
            }
            let start = parse_pos(&o["start"], m)?;
            let length = parse_dur(&o["length"], m)?;
            if start < 0 || length <= 0 {
                return Err("clip start must be >= 0 and length > 0".into());
            }
            let loop_length = match o.get("loop") {
                Some(Value::Null) | None => None,
                Some(v) => Some(parse_dur(v, m)?).filter(|l| *l > 0),
            };
            let cname = opt_str(o, "name")?.unwrap_or("clip");
            let id = unique_id(&format!("{tid}/{}", slugify(cname)), &p.all_ids());
            let mut notes = notes_from(o, m)?;
            sort_notes(&mut notes);
            let content = loop_length.unwrap_or(length);
            let outside = notes.iter().filter(|n| n.start >= content).count();
            let count = notes.len();
            p.tracks[ti].clips.push(Clip { id: id.clone(), name: cname.to_string(), start, length, loop_length, notes, audio: None, muted: false });
            p.tracks[ti].clips.sort_by_key(|c| c.start);
            let mut res = json!({ "clip": id, "notes": count });
            if outside > 0 {
                res["warning"] = json!(format!("{outside} note(s) start after the clip's {} and will not play", if loop_length.is_some() { "loop length" } else { "length" }));
            }
            Ok(res)
        }
        "split_clip" => {
            let (ti, ci) = clip_loc(p, get_str(o, "clip")?)?;
            let at = parse_pos(&o["at"], m)?;
            let clip = p.tracks[ti].clips[ci].clone();
            if at <= clip.start || at >= clip.start + clip.length {
                return Err(format!("split point {} is not inside clip \"{}\" ({} to {})", format_pos(at, m), clip.id, format_pos(clip.start, m), format_pos(clip.start + clip.length, m)));
            }
            let cut = at - clip.start;
            let mut left = clip.clone();
            let mut right = clip.clone();
            left.length = cut;
            right.start = at;
            right.length = clip.length - cut;
            if let (Some(la), Some(ra)) = (left.audio.as_mut(), right.audio.as_mut()) {
                let secs = cut as f64 / PPQ as f64 * 60.0 / p.tempo;
                ra.offset += secs * 2f64.powf(ra.transpose / 12.0) / ra.stretch;
                ra.fade_in = 0.0;
                la.fade_out = 0.0;
            } else {
                let flat = flat_notes(&clip);
                left.loop_length = None;
                right.loop_length = None;
                left.notes = flat.iter().filter(|n| n.start < cut).map(|n| Note { length: n.length.min(cut - n.start), ..*n }).collect();
                right.notes = flat.iter().filter(|n| n.start >= cut).map(|n| Note { start: n.start - cut, ..*n }).collect();
            }
            let tid = p.tracks[ti].id.clone();
            right.id = unique_id(&format!("{tid}/{}", slugify(&clip.name)), &p.all_ids());
            let ids = json!({ "left": left.id, "right": right.id });
            p.tracks[ti].clips[ci] = left;
            p.tracks[ti].clips.push(right);
            p.tracks[ti].clips.sort_by_key(|c| c.start);
            Ok(ids)
        }
        "trim_clip" => {
            let (ti, ci) = clip_loc(p, get_str(o, "clip")?)?;
            let mut at = parse_pos(&o["start"], m)?;
            let clip = &mut p.tracks[ti].clips[ci];
            let end = clip.start + clip.length;
            if at < 0 || at >= end {
                return Err(format!("the new start {} must be before the end of clip \"{}\" ({})", format_pos(at, m), clip.id, format_pos(end, m)));
            }
            if let Some(a) = clip.audio.as_mut() {
                // seconds of the file per tick of the timeline
                let rate = 60.0 / p.tempo / PPQ as f64 * 2f64.powf(a.transpose / 12.0) / a.stretch;
                // the clip cannot start before the file does
                let earliest = clip.start - (a.offset / rate).floor() as i64;
                at = at.max(earliest);
                a.offset = (a.offset + (at - clip.start) as f64 * rate).max(0.0);
            } else {
                let cut = at - clip.start;
                if clip.loop_length.is_some() {
                    clip.notes = flat_notes(clip);
                    clip.loop_length = None;
                }
                clip.notes.retain(|n| n.start >= cut);
                for n in clip.notes.iter_mut() {
                    n.start -= cut;
                }
            }
            clip.start = at;
            clip.length = end - at;
            let res = json!({ "clip": clip.id, "start": format_pos(at, m) });
            p.tracks[ti].clips.sort_by_key(|c| c.start);
            Ok(res)
        }
        "remove_clip" => {
            let (ti, ci) = clip_loc(p, get_str(o, "clip")?)?;
            p.tracks[ti].clips.remove(ci);
            Ok(json!({}))
        }
        "set_clip" => {
            let (ti, ci) = clip_loc(p, get_str(o, "clip")?)?;
            let mut clip = p.tracks[ti].clips[ci].clone();
            if let Some(v) = o.get("start") {
                clip.start = parse_pos(v, m)?;
            }
            if let Some(v) = o.get("length") {
                clip.length = parse_dur(v, m)?;
            }
            if clip.start < 0 || clip.length <= 0 {
                return Err("clip start must be >= 0 and length > 0".into());
            }
            if let Some(n) = opt_str(o, "name")? {
                clip.name = n.to_string();
            }
            if let Some(v) = o.get("loop") {
                clip.loop_length = if v.is_null() { None } else { Some(parse_dur(v, m)?).filter(|l| *l > 0) };
            }
            if let Some(b) = opt_bool(o, "muted")? {
                clip.muted = b;
            }
            let audio_fields = [("gain_db", -70.0, 24.0), ("offset", 0.0, 36000.0), ("transpose", -48.0, 48.0), ("stretch", 0.25, 4.0), ("fade_in", 0.0, 600.0), ("fade_out", 0.0, 600.0)];
            for (k, lo, hi) in audio_fields {
                let Some(v) = opt_f64(o, k, lo, hi)? else { continue };
                let Some(a) = clip.audio.as_mut() else { return Err(format!("\"{k}\" applies to audio clips; \"{}\" is a note clip", clip.id)) };
                match k {
                    "gain_db" => a.gain_db = v,
                    "offset" => a.offset = v,
                    "transpose" => a.transpose = v,
                    "stretch" => a.stretch = v,
                    "fade_in" => a.fade_in = v,
                    _ => a.fade_out = v,
                }
            }
            let mut dest = ti;
            if let Some(t) = opt_str(o, "track")? {
                dest = track_idx(p, t)?;
                let need = if clip.audio.is_some() { TrackKind::Audio } else { TrackKind::Instrument };
                if p.tracks[dest].kind != need {
                    return Err(format!("clip cannot move to \"{t}\": wrong track kind"));
                }
            }
            p.tracks[ti].clips.remove(ci);
            p.tracks[dest].clips.push(clip);
            p.tracks[dest].clips.sort_by_key(|c| c.start);
            Ok(json!({}))
        }
        "duplicate_clip" => {
            let (ti, ci) = clip_loc(p, get_str(o, "clip")?)?;
            let mut clip = p.tracks[ti].clips[ci].clone();
            clip.start = parse_pos(&o["start"], m)?;
            if clip.start < 0 {
                return Err("clip start must be >= 0".into());
            }
            let mut dest = ti;
            if let Some(t) = opt_str(o, "track")? {
                dest = track_idx(p, t)?;
                let need = if clip.audio.is_some() { TrackKind::Audio } else { TrackKind::Instrument };
                if p.tracks[dest].kind != need {
                    return Err(format!("clip cannot be copied to \"{t}\": wrong track kind"));
                }
            }
            if let Some(n) = opt_str(o, "name")? {
                clip.name = n.to_string();
            }
            if let Some(st) = opt_f64(o, "transpose", -127.0, 127.0)? {
                for n in clip.notes.iter_mut() {
                    n.pitch = (n.pitch as i64 + st as i64).clamp(0, 127) as u8;
                }
            }
            let dest_id = p.tracks[dest].id.clone();
            clip.id = unique_id(&format!("{dest_id}/{}", slugify(&clip.name)), &p.all_ids());
            let id = clip.id.clone();
            p.tracks[dest].clips.push(clip);
            p.tracks[dest].clips.sort_by_key(|c| c.start);
            Ok(json!({ "clip": id }))
        }
        "paste_clip" => {
            let tid = get_str(o, "track")?.to_string();
            let ti = track_idx(p, &tid)?;
            let mut data = o.get("data").and_then(|v| v.as_object()).cloned().ok_or("\"data\" must be a clip object")?;
            data.entry("id").or_insert(json!(""));
            data.insert("start".into(), json!(0));
            let mut clip: Clip = serde_json::from_value(Value::Object(data)).map_err(|e| format!("\"data\" is not a clip: {e}"))?;
            clip.start = parse_pos(&o["start"], m)?;
            if clip.start < 0 || clip.length <= 0 {
                return Err("clip start must be >= 0 and length > 0".into());
            }
            let need = if clip.audio.is_some() { TrackKind::Audio } else { TrackKind::Instrument };
            if p.tracks[ti].kind != need {
                return Err(format!("clip cannot be pasted on \"{tid}\": wrong track kind"));
            }
            if let Some(a) = clip.audio.as_mut() {
                a.path = safe_path(&a.path)?;
                clip.notes.clear();
                clip.loop_length = None;
                let ok = |v: f64, lo: f64, hi: f64| v.is_finite() && v >= lo && v <= hi;
                if !(ok(a.offset, 0.0, 36000.0) && ok(a.gain_db, -70.0, 24.0) && ok(a.transpose, -48.0, 48.0) && ok(a.stretch, 0.25, 4.0) && ok(a.fade_in, 0.0, 600.0) && ok(a.fade_out, 0.0, 600.0)) {
                    return Err("audio clip settings are out of range".into());
                }
            }
            if clip.loop_length.is_some_and(|l| l <= 0) || clip.notes.iter().any(|n| n.start < 0 || n.length <= 0 || n.pitch > 127 || n.velocity > 127) {
                return Err("clip notes or loop length are out of range".into());
            }
            if clip.name.trim().is_empty() {
                clip.name = "clip".into();
            }
            clip.id = unique_id(&format!("{tid}/{}", slugify(&clip.name)), &p.all_ids());
            let id = clip.id.clone();
            p.tracks[ti].clips.push(clip);
            p.tracks[ti].clips.sort_by_key(|c| c.start);
            Ok(json!({ "clip": id }))
        }
        "add_notes" | "set_notes" => {
            let (ti, ci) = clip_loc(p, get_str(o, "clip")?)?;
            let notes = notes_from(o, m)?;
            let clip = &mut p.tracks[ti].clips[ci];
            if clip.audio.is_some() {
                return Err("this is an audio clip; it has no notes".into());
            }
            if name == "set_notes" {
                clip.notes.clear();
            }
            clip.notes.extend(notes);
            sort_notes(&mut clip.notes);
            Ok(json!({ "notes": clip.notes.len() }))
        }
        "remove_notes" => {
            let (ti, ci) = clip_loc(p, get_str(o, "clip")?)?;
            let filt = note_filter(o, m)?;
            let clip = &mut p.tracks[ti].clips[ci];
            let before = clip.notes.len();
            clip.notes.retain(|n| !filt(n));
            Ok(json!({ "removed": before - clip.notes.len(), "notes": clip.notes.len() }))
        }
        "edit_notes" => {
            let (ti, ci) = clip_loc(p, get_str(o, "clip")?)?;
            let filt = note_filter(o, m)?;
            let transpose = opt_f64(o, "transpose", -127.0, 127.0)?.map(|v| v as i64);
            let velocity = opt_f64(o, "velocity", 1.0, 127.0)?;
            let vscale = opt_f64(o, "velocity_scale", 0.0, 10.0)?;
            let quant = match o.get("quantize") {
                Some(v) => Some(parse_dur(v, m)?).filter(|q| *q > 0),
                None => None,
            };
            let shift = match o.get("shift") {
                Some(v) => Some(parse_dur(v, m)?),
                None => None,
            };
            let length = match o.get("length") {
                Some(v) => Some(parse_dur(v, m)?).filter(|q| *q > 0),
                None => None,
            };
            let lscale = opt_f64(o, "length_scale", 0.01, 100.0)?;
            let clip = &mut p.tracks[ti].clips[ci];
            let mut changed = 0;
            for n in clip.notes.iter_mut().filter(|n| filt(n)) {
                changed += 1;
                if let Some(t) = transpose {
                    n.pitch = (n.pitch as i64 + t).clamp(0, 127) as u8;
                }
                if let Some(v) = velocity {
                    n.velocity = v as u8;
                }
                if let Some(s) = vscale {
                    n.velocity = ((n.velocity as f64 * s).round() as i64).clamp(1, 127) as u8;
                }
                if let Some(q) = quant {
                    n.start = ((n.start as f64 / q as f64).round() as i64) * q;
                }
                if let Some(s) = shift {
                    n.start = (n.start + s).max(0);
                }
                if let Some(l) = length {
                    n.length = l;
                }
                if let Some(s) = lscale {
                    n.length = ((n.length as f64 * s).round() as i64).max(1);
                }
            }
            sort_notes(&mut clip.notes);
            Ok(json!({ "changed": changed }))
        }
        "set_automation" => {
            let tid = get_str(o, "track")?.to_string();
            let ti = track_idx(p, &tid)?;
            let target = get_str(o, "target")?.to_string();
            let range = automation_range(p, ti, &target)?;
            let pts = o["points"].as_array().ok_or("\"points\" must be an array of [position, value]")?;
            let mut points = vec![];
            for pt in pts {
                let (time, value, hold) = match pt {
                    Value::Array(a) if a.len() >= 2 => (parse_pos(&a[0], m)?, &a[1], a.get(2).and_then(|h| h.as_bool()).unwrap_or(false)),
                    Value::Object(po) => (
                        parse_pos(po.get("time").ok_or("automation point needs \"time\"")?, m)?,
                        po.get("value").ok_or("automation point needs \"value\"")?,
                        po.get("hold").and_then(|h| h.as_bool()).unwrap_or(false),
                    ),
                    _ => return Err(format!("invalid automation point {pt}; use [position, value]")),
                };
                let value = match &range {
                    AutoRange::Plain(lo, hi) => {
                        let x = value.as_f64().ok_or("automation value must be a number")?;
                        if x < *lo || x > *hi {
                            return Err(format!("automation value {x} is out of range {lo}..{hi} for \"{target}\""));
                        }
                        x
                    }
                    AutoRange::Param(kind, param) => devices::spec(kind).unwrap().resolve(param, value)?,
                };
                points.push(AutoPoint { time, value, hold });
            }
            if points.is_empty() {
                return Err("automation needs at least one point; use clear_automation to remove a lane".into());
            }
            points.sort_by_key(|p| p.time);
            let t = &mut p.tracks[ti];
            t.automation.retain(|l| l.target != target);
            t.automation.push(AutomationLane { target, points });
            Ok(json!({}))
        }
        "clear_automation" => {
            let ti = track_idx(p, get_str(o, "track")?)?;
            let target = get_str(o, "target")?;
            let before = p.tracks[ti].automation.len();
            p.tracks[ti].automation.retain(|l| l.target != target);
            if p.tracks[ti].automation.len() == before {
                let lanes: Vec<&str> = p.tracks[ti].automation.iter().map(|l| l.target.as_str()).collect();
                return Err(format!("no automation lane \"{target}\" on this track. Lanes: {}", if lanes.is_empty() { "(none)".into() } else { lanes.join(", ") }));
            }
            Ok(json!({}))
        }
        "add_audio_clip" => {
            // handled by the store, which knows the project folder; here we only validate shape
            let tid = get_str(o, "track")?.to_string();
            let ti = track_idx(p, &tid)?;
            if p.tracks[ti].kind != TrackKind::Audio {
                return Err(format!("\"{tid}\" is not an audio track; create one with add_track kind \"audio\""));
            }
            let path = safe_path(get_str(o, "path")?)?;
            let start = parse_pos(&o["start"], m)?;
            let length = match o.get("length") {
                Some(v) => parse_dur(v, m)?,
                None => o.get("__file_ticks").and_then(|v| v.as_i64()).unwrap_or(4 * PPQ),
            };
            if start < 0 || length <= 0 {
                return Err("clip start must be >= 0 and length > 0".into());
            }
            let stem = path.rsplit('/').next().unwrap_or("audio").trim_end_matches(".wav");
            let cname = opt_str(o, "name")?.unwrap_or(stem).to_string();
            let id = unique_id(&format!("{tid}/{}", slugify(&cname)), &p.all_ids());
            let audio = AudioRef {
                path,
                offset: opt_f64(o, "offset", 0.0, 36000.0)?.unwrap_or(0.0),
                gain_db: opt_f64(o, "gain_db", -70.0, 24.0)?.unwrap_or(0.0),
                transpose: opt_f64(o, "transpose", -48.0, 48.0)?.unwrap_or(0.0),
                stretch: opt_f64(o, "stretch", 0.25, 4.0)?.unwrap_or(1.0),
                fade_in: opt_f64(o, "fade_in", 0.0, 600.0)?.unwrap_or(0.0),
                fade_out: opt_f64(o, "fade_out", 0.0, 600.0)?.unwrap_or(0.0),
            };
            p.tracks[ti].clips.push(Clip { id: id.clone(), name: cname, start, length, loop_length: None, notes: vec![], audio: Some(audio), muted: false });
            p.tracks[ti].clips.sort_by_key(|c| c.start);
            Ok(json!({ "clip": id }))
        }
        _ => Err(format!("command \"{name}\" is documented but not implemented")),
    }
}

enum AutoRange {
    Plain(f64, f64),
    Param(String, String),
}

fn automation_range(p: &Project, ti: usize, target: &str) -> R<AutoRange> {
    match target {
        "volume" => Ok(AutoRange::Plain(-70.0, 12.0)),
        "pan" => Ok(AutoRange::Plain(-1.0, 1.0)),
        _ => {
            let (dev, param) = target.rsplit_once(':').ok_or_else(|| format!("automation target \"{target}\" must be \"volume\", \"pan\" or \"<device id>:<param>\""))?;
            let t = &p.tracks[ti];
            let d = t.devices().find(|d| d.id == dev).ok_or_else(|| {
                let ids: Vec<&str> = t.devices().map(|d| d.id.as_str()).collect();
                format!("device \"{dev}\" is not on track \"{}\". Devices here: {}", t.id, ids.join(", "))
            })?;
            let spec = devices::spec(&d.kind).ok_or("unknown device kind")?;
            // validates the param name and gives a helpful error
            spec.resolve(param, &json!(spec.param(param).map(|s| s.default).unwrap_or(0.0)))?;
            Ok(AutoRange::Param(d.kind.clone(), param.to_string()))
        }
    }
}

/// The short name a plugin's device ids use ("clap:com.vendor.super-synth" -> "super-synth").
fn plugin_short_name(kind: &str) -> String {
    #[cfg(feature = "native")]
    return crate::clap_host::short_name(kind);
    #[cfg(not(feature = "native"))]
    return kind.rsplit(['.', ':']).next().unwrap_or(kind).to_string();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut Project, cmds: Value) -> Vec<Value> {
        cmds.as_array().unwrap().iter().map(|c| apply_command(p, c).unwrap_or_else(|e| panic!("{c}: {e}"))).collect()
    }

    #[test]
    fn build_small_project() {
        let mut p = Project::new("t");
        let r = run(
            &mut p,
            json!([
                {"cmd":"set_project","tempo":100},
                {"cmd":"add_track","name":"Bass","preset":"saw_bass"},
                {"cmd":"add_track","name":"Drums","instrument":"drums"},
                {"cmd":"add_track","name":"Verb","kind":"bus"},
                {"cmd":"add_clip","track":"bass","start":"1.1.0","length":"2b","notes":"C2 1.1.0 1/8; C2 1.2.0 1/8 v80; E2+G2 2.1.0 1/4"},
                {"cmd":"add_clip","track":"drums","start":1,"length":"4b","loop":"1b","pattern":{"kick":"x...x...x...x...","hat":"..x...x...x...x."}},
                {"cmd":"add_device","track":"bass","kind":"compressor","preset":"pump","sidechain":"drums"},
                {"cmd":"set_send","track":"bass","target":"verb","gain_db":-9},
                {"cmd":"set_device","device":"bass/synth","params":{"osc1_wave":"square","cutoff":500}},
                {"cmd":"set_automation","track":"bass","target":"bass/synth:cutoff","points":[["1.1.0",200],["3.1.0",2000]]},
            ]),
        );
        assert_eq!(r[1]["track"], "bass");
        assert_eq!(r[4]["clip"], "bass/clip");
        assert_eq!(p.tracks.last().unwrap().kind, TrackKind::Master);
        let (_, c) = p.find_clip("bass/clip").unwrap();
        assert_eq!(c.notes.len(), 4);
        assert_eq!(c.notes[1].start, 960);
        let (_, d) = p.find_clip("drums/clip").unwrap();
        assert_eq!(d.notes.len(), 8);
        assert_eq!(d.start, 960);
        assert_eq!(p.track("bass").unwrap().instrument.as_ref().unwrap().params["osc1_wave"], 1.0);
    }

    #[test]
    fn helpful_errors() {
        let mut p = Project::new("t");
        run(&mut p, json!([{"cmd":"add_track","name":"Bass"}]));
        let e = apply_command(&mut p, &json!({"cmd":"set_track","track":"bas","volume_db":-3})).unwrap_err();
        assert!(e.contains("did you mean \"bass\""), "{e}");
        let e = apply_command(&mut p, &json!({"cmd":"set_track","track":"bass","volume":-3})).unwrap_err();
        assert!(e.contains("volume_db"), "{e}");
        let e = apply_command(&mut p, &json!({"cmd":"set_device","device":"bass/synth","params":{"cutof":100}})).unwrap_err();
        assert!(e.contains("cutoff"), "{e}");
        let e = apply_command(&mut p, &json!({"cmd":"add_trak","name":"x"})).unwrap_err();
        assert!(e.contains("add_track"), "{e}");
    }

    #[test]
    fn routing_cycles_rejected() {
        let mut p = Project::new("t");
        run(&mut p, json!([{"cmd":"add_track","name":"A","kind":"bus"},{"cmd":"add_track","name":"B","kind":"bus","output":"a"}]));
        assert!(apply_command(&mut p, &json!({"cmd":"set_track","track":"a","output":"b"})).is_err());
    }
}
