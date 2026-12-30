//! Compact text views of the project, written for agents: dense, stable ids, no noise.

use crate::devices::{self, fmt_num};
use crate::model::*;
use crate::time::*;

pub fn project_summary(p: &Project) -> String {
    let m = p.meter();
    let mut s = String::new();
    s.push_str(&format!(
        "project \"{}\" rev {} | {} BPM | {}/{} | {} Hz | length {} ({} bars)\n",
        p.name,
        p.revision,
        fmt_num(p.tempo),
        p.time_sig[0],
        p.time_sig[1],
        p.sample_rate,
        format_pos(p.length, m),
        p.length / m.ticks_per_bar()
    ));
    for t in &p.tracks {
        let kind = match t.kind {
            TrackKind::Instrument => "instrument",
            TrackKind::Audio => "audio",
            TrackKind::Bus => "bus",
            TrackKind::Master => "master",
        };
        let mut flags = String::new();
        if t.mute {
            flags.push_str(" MUTED");
        }
        if t.solo {
            flags.push_str(" SOLO");
        }
        let out = t.output.as_ref().map(|o| format!(" -> {o}")).unwrap_or_default();
        s.push_str(&format!("\ntrack {} [{}] vol {} dB pan {}{}{}\n", t.id, kind, fmt_num(t.volume_db), fmt_num(t.pan), out, flags));
        for d in t.devices() {
            let mut extra = String::new();
            if d.bypass {
                extra.push_str(" BYPASSED");
            }
            if let Some(k) = &d.sidechain {
                extra.push_str(&format!(" sidechain={k}"));
            }
            if let Some(k) = &d.sample {
                extra.push_str(&format!(" sample={k}"));
            }
            if let Some(k) = &d.patch {
                extra.push_str(&format!(" patch=\"{k}\""));
            }
            if !d.zones.is_empty() {
                extra.push_str(&format!(" zones={}", d.zones.len()));
            }
            let diff = changed_params(d);
            let diff = if diff.is_empty() { String::new() } else { format!(" ({diff})") };
            s.push_str(&format!("  device {}{}{}\n", d.id, extra, diff));
        }
        for sd in &t.sends {
            s.push_str(&format!("  send -> {} {} dB\n", sd.target, fmt_num(sd.gain_db)));
        }
        for l in &t.automation {
            let first = l.points.first().unwrap();
            let last = l.points.last().unwrap();
            s.push_str(&format!(
                "  automation {} : {} point(s), {} @ {} .. {} @ {}\n",
                l.target,
                l.points.len(),
                fmt_num(first.value),
                format_pos(first.time, m),
                fmt_num(last.value),
                format_pos(last.time, m)
            ));
        }
        for c in &t.clips {
            let lp = c.loop_length.map(|l| format!(" loop {}", format_dur(l, m))).unwrap_or_default();
            let content = match &c.audio {
                Some(a) => format!("audio {}", a.path),
                None => format!("{} notes{}", c.notes.len(), note_range(c)),
            };
            s.push_str(&format!("  clip {} @ {} len {}{} : {}\n", c.id, format_pos(c.start, m), format_dur(c.length, m), lp, content));
        }
    }
    s
}

fn note_range(c: &Clip) -> String {
    if c.notes.is_empty() {
        return String::new();
    }
    let lo = c.notes.iter().map(|n| n.pitch).min().unwrap();
    let hi = c.notes.iter().map(|n| n.pitch).max().unwrap();
    format!(" ({}..{})", pitch_name(lo), pitch_name(hi))
}

/// Params that differ from the device's defaults, as "name=value, ...".
fn changed_params(d: &Device) -> String {
    let Some(spec) = devices::spec(&d.kind) else { return String::new() };
    let mut out = vec![];
    for ps in &spec.params {
        if let Some(v) = d.params.get(ps.name) {
            let from = ps.default;
            if (v - from).abs() > 1e-9 {
                out.push(format!("{}={}", ps.name, spec.display(ps.name, *v)));
            }
        }
    }
    out.join(", ")
}

pub fn clip_text(p: &Project, track: &Track, c: &Clip) -> String {
    let m = p.meter();
    let mut s = format!("clip {} on track {} @ {} len {}", c.id, track.id, format_pos(c.start, m), format_dur(c.length, m));
    if let Some(l) = c.loop_length {
        s.push_str(&format!(" loop {}", format_dur(l, m)));
    }
    s.push('\n');
    if let Some(a) = &c.audio {
        s.push_str(&format!("audio {} offset {}s gain {} dB transpose {} stretch {} fade_in {}s fade_out {}s{}\n", a.path, fmt_num(a.offset), fmt_num(a.gain_db), fmt_num(a.transpose), fmt_num(a.stretch), fmt_num(a.fade_in), fmt_num(a.fade_out), if c.muted { " MUTED" } else { "" }));
        return s;
    }
    s.push_str("notes (pitch position length velocity; position is bar.beat.tick from the clip start):\n");
    let drums = track.instrument.as_ref().map(|d| d.kind == "drums").unwrap_or(false);
    for n in &c.notes {
        let name = if drums { DRUM_NAMES.iter().find(|d| d.1 == n.pitch).map(|d| d.0.to_string()).unwrap_or_else(|| pitch_name(n.pitch)) } else { pitch_name(n.pitch) };
        s.push_str(&format!("{} {} {} v{}\n", name, format_pos(n.start, m), format_dur(n.length, m), n.velocity));
    }
    s
}

pub fn device_text(d: &Device) -> String {
    let mut s = format!("device {} kind {}{}\n", d.id, d.kind, if d.bypass { " BYPASSED" } else { "" });
    if let Some(k) = &d.sidechain {
        s.push_str(&format!("sidechain {k}\n"));
    }
    if let Some(k) = &d.sample {
        s.push_str(&format!("sample {k}\n"));
    }
    if let Some(k) = &d.patch {
        s.push_str(&format!("patch {k}\n"));
    }
    if let Some(code) = &d.code {
        s.push_str(&format!("code:\n{code}\n"));
    }
    for z in &d.zones {
        s.push_str(&format!("zone {} root {} keys {}..{} velocity {}..{}{}\n", z.path, crate::time::pitch_name(z.root), crate::time::pitch_name(z.lo), crate::time::pitch_name(z.hi), z.vel_lo, z.vel_hi, if z.gain_db != 0.0 { format!(" gain {} dB", fmt_num(z.gain_db)) } else { String::new() }));
    }
    if let Some(spec) = devices::spec(&d.kind) {
        for ps in &spec.params {
            let v = d.params.get(ps.name).copied().unwrap_or(ps.default);
            let range = if ps.options.is_empty() { format!("{}..{} {}", fmt_num(ps.min), fmt_num(ps.max), ps.unit) } else { ps.options.join("|") };
            s.push_str(&format!("{} = {}   [{}] {}\n", ps.name, spec.display(ps.name, v), range.trim(), ps.desc));
        }
    }
    s
}

pub fn track_text(p: &Project, t: &Track) -> String {
    let m = p.meter();
    let mut s = format!("track {} \"{}\" vol {} dB pan {}{}{}\n", t.id, t.name, fmt_num(t.volume_db), fmt_num(t.pan), if t.mute { " MUTED" } else { "" }, if t.solo { " SOLO" } else { "" });
    s.push_str(&format!("output: {}\n", t.output.as_deref().unwrap_or("master")));
    for sd in &t.sends {
        s.push_str(&format!("send -> {} {} dB\n", sd.target, fmt_num(sd.gain_db)));
    }
    for d in t.devices() {
        s.push_str(&format!("device {} ({})\n", d.id, changed_params(d)));
    }
    for l in &t.automation {
        let pts: Vec<String> = l.points.iter().map(|pt| format!("{}={}{}", format_pos(pt.time, m), fmt_num(pt.value), if pt.hold { " hold" } else { "" })).collect();
        s.push_str(&format!("automation {} : {}\n", l.target, pts.join(", ")));
    }
    for c in &t.clips {
        s.push_str(&format!("clip {} @ {} len {} : {}\n", c.id, format_pos(c.start, m), format_dur(c.length, m), if c.audio.is_some() { "audio".to_string() } else { format!("{} notes", c.notes.len()) }));
    }
    s
}

/// Text for `describe`: an overview, a command, the device list, or one device kind.
pub fn describe(topic: &str) -> Result<String, String> {
    let docs = crate::commands::command_docs();
    let topic = topic.trim();
    if topic.is_empty() || topic == "overview" {
        let mut s = String::from(OVERVIEW);
        s.push_str("\nCommands (describe <name> for fields and an example):\n");
        for d in &docs {
            s.push_str(&format!("  {} - {}\n", d.cmd, d.desc));
        }
        s.push_str("\nDevices (describe device:<kind> for params and presets):\n");
        for d in devices::all() {
            s.push_str(&format!("  {} [{}] - {}\n", d.kind, if d.instrument { "instrument" } else { "effect" }, d.desc));
        }
        return Ok(s);
    }
    if topic == "graph_code" {
        return Ok(crate::graph::HELP.to_owned());
    }
    if topic == "devices" {
        let mut s = String::new();
        for d in devices::all() {
            let presets: Vec<&str> = d.presets.iter().map(|p| p.0).collect();
            s.push_str(&format!("{} [{}] - {}{}\n", d.kind, if d.instrument { "instrument" } else { "effect" }, d.desc, if presets.is_empty() { String::new() } else { format!(" Presets: {}.", presets.join(", ")) }));
        }
        return Ok(s);
    }
    if topic == "commands" {
        let mut s = String::new();
        for d in &docs {
            s.push_str(&format!("{} - {}\n  e.g. {}\n", d.cmd, d.desc, d.example));
        }
        return Ok(s);
    }
    let kind = topic.strip_prefix("device:").unwrap_or(topic);
    if let Some(d) = devices::spec(kind) {
        let mut s = format!("{} [{}]\n{}\n\nparams:\n", d.kind, if d.instrument { "instrument" } else { "effect" }, d.desc);
        for ps in &d.params {
            let range = if ps.options.is_empty() { format!("{}..{} {}", fmt_num(ps.min), fmt_num(ps.max), ps.unit) } else { ps.options.join("|") };
            s.push_str(&format!("  {} [{}] default {} - {}\n", ps.name, range.trim(), d.display(ps.name, ps.default), ps.desc));
        }
        if !d.presets.is_empty() {
            s.push_str("\npresets:\n");
            for (name, vals) in &d.presets {
                let v: Vec<String> = vals.iter().map(|(k, x)| format!("{k}={}", d.display(k, *x))).collect();
                s.push_str(&format!("  {} : {}\n", name, v.join(", ")));
            }
        }
        if let Some(code) = crate::graph::default_code(kind) {
            s.push_str(&format!("\nDefault code:\n{code}\n\n{}", crate::graph::HELP));
        }
        return Ok(s);
    }
    if let Some(d) = docs.iter().find(|d| d.cmd == topic) {
        let mut s = format!("{}\n{}\n\nfields:\n", d.cmd, d.desc);
        for fd in &d.fields {
            s.push_str(&format!("  {}{} ({}) {}\n", fd.name, if fd.required { "*" } else { "" }, fd.ty, fd.desc));
        }
        s.push_str(&format!("\n(* = required)\nexample: {}\n", d.example));
        return Ok(s);
    }
    let mut all: Vec<String> = docs.iter().map(|d| d.cmd.to_string()).collect();
    all.extend(devices::kinds().iter().map(|k| format!("device:{k}")));
    all.extend(["overview", "commands", "devices"].iter().map(|s| s.to_string()));
    let hint = suggest(topic, all.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
    Err(format!("no topic \"{topic}\"{hint}. Topics: overview, commands, devices, a command name, or device:<kind>"))
}

pub const OVERVIEW: &str = r#"Web DAW - a digital audio workstation driven by commands.

Model: a project has tracks (instrument, audio, bus, and one master). Instrument tracks hold an
instrument device and MIDI clips; every track has an effect chain, a fader, sends to buses and
automation lanes. Ids are readable and stable: track "bass", device "bass/synth", clip "bass/verse".

Time: positions are "bar.beat.tick" with 1-based bar and beat and 960 ticks per quarter note
("1.1.0" is the start, "5" is the start of bar 5), or a JSON number of beats from 0.
Durations are "1/8", "1/16t" (triplet), "1/4." (dotted), "2b" (bars), or a number of beats.
Pitches are note names with C4 = MIDI 60 ("C#3", "Bb2"), MIDI numbers, or drum names
(kick, snare, clap, hat, ohat, tomlo, tommid, tomhi, crash, ride, rim, cowbell).

Audio: audio tracks hold clips that reference WAV files inside the project folder
(add_audio_clip; upload with POST /api/upload). set_clip adjusts gain, offset, transpose
(resampling), stretch (length change with pitch kept) and fades; split_clip cuts a clip and
set_clip muted silences one piece, which is how takes are comped.

Sound: the server makes no sound. Every listener's browser plays the song with the engine, and
render and analyze are made by an open editor of the project, so someone must have it open.

Workflow: get_project -> apply a batch of commands (one undo step; all or nothing) ->
render and analyze to hear the result -> adjust. Use dry_run to validate a batch first.
"#;
