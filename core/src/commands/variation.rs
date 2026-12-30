//! A preview and a commit run this same command on the same revision. The result
//! is ordinary editable clips, notes and automation, not a flattened replacement mix.
use super::*;
use crate::dsp::Rng;
use std::ops::Range;

// Low shelf, mid bell, high shelf (dB). Each row also has its own pitch contour,
// in steps through the instrument's pitch collection, not chromatic semitones.
const TONES: [[f64; 3]; 8] =
    [[2.5, 1.0, -7.0], [-2.0, 1.5, 5.0], [-3.5, 5.0, -2.0], [1.5, -6.0, 3.0], [-6.0, 3.0, -5.0], [3.0, -3.0, -4.0], [-1.0, -4.0, 5.0], [1.0, 3.5, -10.0]];
const CONTOURS: [[i32; 8]; 8] = [
    [1, 0, 1, 2, 0, 1, 2, 0],
    [-1, 0, -1, -2, 0, -1, -2, 0],
    [2, 1, 0, -1, 0, 1, 0, 2],
    [-2, 0, 1, 0, -1, 0, 1, 2],
    [3, 0, -1, 0, 2, 0, 1, 0],
    [-3, -1, 0, 1, -2, 0, 2, 0],
    [4, 2, 1, 0, -1, 1, 2, 0],
    [-4, -2, 1, 0, 1, -1, 0, -2],
];

// An agent can propose musical edits, but cannot supply arbitrary commands,
// choose other tracks, move the range or change anything on the live project.
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Idea {
    eq: Option<[f64; 3]>,
    steps: Option<Vec<i32>>,
    #[serde(default)]
    clips: Vec<AudioChange>,
}

// A new recording replaces only the source, not its timeline slot, routing or fades.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AudioChange {
    clip: String,
    path: Option<String>,
    offset: Option<f64>,
    gain_db: Option<f64>,
    transpose: Option<f64>,
    stretch: Option<f64>,
}

impl AudioChange {
    fn edit(&self, original: &AudioRef) -> R<AudioRef> {
        let mut a = original.clone();
        if let Some(path) = &self.path {
            a.path = safe_path(path)?;
            if !a.path.starts_with("audio/branches/") || !a.path.ends_with(".wav") {
                return Err("a replacement must be a branch WAV".into());
            }
            // Source offsets and varispeed belong to the old recording.
            a.offset = 0.0;
            a.transpose = 0.0;
            a.stretch = 1.0;
            a.gain_db = 0.0;
        }
        a.offset = self.offset.unwrap_or(a.offset);
        a.transpose = self.transpose.unwrap_or(a.transpose);
        a.stretch = self.stretch.unwrap_or(a.stretch);
        a.gain_db = self.gain_db.unwrap_or(a.gain_db);
        if !(0.0..=36000.0).contains(&a.offset)
            || !(-48.0..=48.0).contains(&a.transpose)
            || !(0.25..=4.0).contains(&a.stretch)
            || !(-70.0..=24.0).contains(&a.gain_db)
        {
            return Err(format!("audio values out of range for {}", self.clip));
        }
        if a == *original {
            return Err(format!("no change to {}", self.clip));
        }
        Ok(a)
    }
}

fn pitched(t: &Track) -> bool {
    t.instrument.as_ref().is_some_and(|d| d.kind != "drums")
}

fn melody(track: &mut Track, range: &Range<i64>, variant: usize, idea: &Idea, rng: &mut Rng) -> R<usize> {
    // Stay in the track's vocabulary. For a drone or a two-note riff add
    // fourths and fifths rather than guessing whether the key is major or minor.
    let mut classes = [false; 12];
    for n in track.clips.iter().filter(|c| !c.muted).flat_map(|c| &c.notes) {
        classes[usize::from(n.pitch) % 12] = true;
    }
    if classes.iter().filter(|&&b| b).count() < 3 {
        for (i, used) in classes.into_iter().enumerate() {
            if used {
                classes[(i + 5) % 12] = true;
                classes[(i + 7) % 12] = true;
            }
        }
    }
    let scale: Vec<u8> = (0..=127).filter(|&n| classes[n as usize % 12]).collect();
    let mut changed = 0;
    let mut onset = None;
    let mut step = 0;
    let mut index = 0;
    for c in track.clips.iter_mut().filter(|c| !c.muted && !c.notes.is_empty() && c.start < range.end && c.start + c.length > range.start) {
        let mut notes = if let Some(len) = c.loop_length.filter(|&l| l > 0) {
            if (c.length / len) as usize > 500_000 / c.notes.len() {
                return Err(format!("{} has too many loop repeats to vary; split the clip first", c.name));
            }
            flat_notes(c)
        } else {
            c.notes.clone()
        };
        let before = changed;
        for n in &mut notes {
            let start = c.start + n.start;
            // Never retrigger a note carried over either boundary. Durations,
            // velocities and rests are kept; a chord moves together as one onset.
            if n.start >= c.length || !range.contains(&start) || start + n.length.min(c.length - n.start) > range.end {
                continue;
            }
            if onset != Some(start) {
                onset = Some(start);
                let contour = idea.steps.as_deref().unwrap_or(&CONTOURS[variant]);
                step = contour[index % contour.len()];
                if idea.steps.is_none() && index > 0 && rng.unit() < 0.3 {
                    step += if rng.unit() < 0.5 { -1 } else { 1 };
                }
                index += 1;
            }
            if step != 0 {
                let i = scale.partition_point(|&p| p < n.pitch) as i32;
                let dest = if (0..scale.len() as i32).contains(&(i + step)) { i + step } else { i - step };
                n.pitch = scale[dest as usize];
                changed += 1;
            }
        }
        if changed != before {
            notes.sort_by_key(|n| (n.start, n.pitch));
            c.notes = notes;
            c.loop_length = None;
        }
    }
    Ok(changed)
}

fn tone(p: &mut Project, ti: usize, range: &Range<i64>, variant: usize, idea: &Idea, rng: &mut Rng) -> R<()> {
    // A separate neutral insert keeps all existing devices and lanes intact.
    // Ramp both edges inside the selection to avoid steps on sustained sounds.
    let mut eq = make_device(p, &p.tracks[ti].id, "eq", &Map::new())?;
    let (a, b) = (range.start, range.end);
    let ramp = (seconds_to_ticks(0.018, p.tempo).round() as i64).min((b - a) / 3);
    let t = &mut p.tracks[ti];
    eq.params.insert("low_freq".into(), 280.0);
    eq.params.insert("mid1_freq".into(), if idea.eq.is_some() { 1100.0 } else { 600.0 + rng.unit() * 1100.0 });
    eq.params.insert("high_freq".into(), 3200.0);
    for (name, gain) in ["low_gain", "mid1_gain", "high_gain"].into_iter().zip(idea.eq.unwrap_or(TONES[variant])) {
        let db = if idea.eq.is_some() { gain } else { gain * (0.85 + rng.unit() * 0.3) };
        let points = [(a, 0.0), (a + ramp, db), (b - ramp, db), (b, 0.0)].into_iter().map(|(time, value)| AutoPoint { time, value, hold: false }).collect();
        t.automation.push(AutomationLane { target: format!("{}:{name}", eq.id), points });
    }
    t.effects.insert(0, eq);
    Ok(())
}

// This can be checked before the agent has chosen a method for the request.
pub fn scope(p: &Project, o: &Map<String, Value>) -> R<(Range<i64>, Vec<usize>)> {
    let range = parse_pos(&o["from"], p.meter())?..parse_pos(&o["to"], p.meter())?;
    if range.start < 0 || range.end > p.length.max(p.content_end()) || range.is_empty() {
        return Err("select a non-empty range within the song".into());
    }
    let mut tracks = vec![];
    for id in o["tracks"].as_array().ok_or("tracks must be an array of track ids")? {
        let ti = track_idx(p, id.as_str().ok_or("expected a track id")?)?;
        let t = &p.tracks[ti];
        if !matches!(t.kind, TrackKind::Instrument | TrackKind::Audio) || t.mute {
            return Err(format!("{} is not an unmuted instrument or audio track", t.name));
        }
        if !tracks.contains(&ti) && t.clips.iter().any(|c| !c.muted && c.start < range.end && c.start + c.length > range.start) {
            tracks.push(ti);
        }
    }
    if tracks.is_empty() {
        return Err("select at least one source with clips in the slice".into());
    }
    Ok((range, tracks))
}

pub(super) fn apply(p: &mut Project, o: &Map<String, Value>) -> R<Value> {
    let (range, tracks) = scope(p, o)?;
    let mut vary_tone = opt_bool(o, "tone")?.unwrap_or(false);
    let mut vary_melody = opt_bool(o, "melody")?.unwrap_or(false);
    let variant = o["variant"].as_u64().filter(|v| (1..=8).contains(v)).ok_or("variant must be an integer from 1 to 8")? as usize - 1;
    let seed = match o.get("seed") {
        None => 0,
        Some(v) => v.as_u64().ok_or("seed must be a non-negative integer")?,
    };
    let mut rng = Rng::new(seed.wrapping_mul(8) + variant as u64);
    let mut idea = Idea::default();
    if let Some(value) = o.get("idea") {
        idea = serde_json::from_value(value.clone()).map_err(|e| format!("invalid variation idea: {e}"))?;
        if !vary_tone && !vary_melody {
            vary_tone = idea.eq.is_some();
            vary_melody = idea.steps.is_some();
        } else if idea.eq.is_some() != vary_tone || idea.steps.is_some() != vary_melody || !idea.clips.is_empty() {
            return Err("provide eq for Tone and steps for Melody, only for the requested changes".into());
        }
        if idea.eq.is_some_and(|eq| eq.iter().any(|g| g.abs() > 12.0) || eq == [0.0; 3]) {
            return Err("eq needs three gains in -12..12 dB, not all zero".into());
        }
        if idea.steps.as_ref().is_some_and(|s| s.len() > 128 || s.iter().any(|v| !(-8..=8).contains(v)) || s.iter().all(|v| *v == 0)) {
            return Err("steps needs 1..128 offsets in -8..8, not all zero".into());
        }
    }
    if !vary_tone && !vary_melody && idea.clips.is_empty() {
        return Err("choose tone, melody or supply an agent proposal".into());
    }
    if vary_tone && range.end - range.start < 3 {
        return Err("select at least three ticks to vary tone".into());
    }
    if idea.clips.len() > 256 {
        return Err("up to 256 audio clips per take".into());
    }
    let mut edited = std::collections::HashSet::new();
    for change in &idea.clips {
        if !edited.insert(&change.clip) {
            return Err(format!("duplicate change to {}", change.clip));
        }
        let clip = p
            .tracks
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| tracks.contains(i))
            .flat_map(|(_, t)| &mut t.clips)
            .find(|c| c.id == change.clip && !c.muted && c.start >= range.start && c.start + c.length <= range.end)
            .ok_or_else(|| format!("{} must be a complete, unmuted clip on a selected track inside this slice", change.clip))?;
        let audio = clip.audio.as_mut().ok_or("only audio clips support recording changes")?;
        *audio = change.edit(audio)?;
    }
    let mut notes = 0;
    for ti in tracks {
        if vary_melody && pitched(&p.tracks[ti]) {
            notes += melody(&mut p.tracks[ti], &range, variant, &idea, &mut rng)?;
        }
        if vary_tone {
            tone(p, ti, &range, variant, &idea, &mut rng)?;
        }
    }
    if vary_melody && notes == 0 {
        return Err("melody needs a complete pitched note inside the slice; expand the range or choose tone".into());
    }
    Ok(json!({"from_tick":range.start, "to_tick":range.end, "notes_changed":notes, "clips_changed":edited.len(), "variant":variant+1}))
}
