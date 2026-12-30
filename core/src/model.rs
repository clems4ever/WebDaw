//! The project document. Everything here is plain data and serialises to JSON.

use crate::time::{Meter, PPQ};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub name: String,
    #[serde(default)]
    pub revision: u64,
    pub tempo: f64,
    pub time_sig: [u32; 2],
    pub sample_rate: u32,
    /// Song length in ticks (used as the default render range and loop end).
    pub length: i64,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Instrument,
    Audio,
    Bus,
    Master,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub kind: TrackKind,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub volume_db: f64,
    #[serde(default)]
    pub pan: f64,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    /// Bus track id this track feeds; None means the master.
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub sends: Vec<Send>,
    #[serde(default)]
    pub instrument: Option<Device>,
    #[serde(default)]
    pub effects: Vec<Device>,
    #[serde(default)]
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub automation: Vec<AutomationLane>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Send {
    pub target: String,
    pub gain_db: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Device {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub params: BTreeMap<String, f64>,
    #[serde(default)]
    pub bypass: bool,
    /// Track id whose signal keys this device (compressor sidechain).
    #[serde(default)]
    pub sidechain: Option<String>,
    /// Audio file path for the sampler, relative to the project folder.
    #[serde(default)]
    pub sample: Option<String>,
    /// Multi-sample map for the sampler. When non-empty it replaces `sample`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zones: Vec<Zone>,
    /// Saved plugin state restored before the params are applied, as a file relative to the
    /// project folder (CLAP plugins; written when a patch is loaded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Name of the patch `state` came from, for display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    /// A native graph / graph_fx program. No filesystem or host code access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// One sample in a sampler's key/velocity map. Zones that overlap are played in rotation
/// (round robin).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Zone {
    /// WAV path relative to the project folder.
    pub path: String,
    /// MIDI note at which the file plays at its recorded pitch.
    pub root: u8,
    /// Key range, inclusive.
    pub lo: u8,
    pub hi: u8,
    /// Velocity range, inclusive.
    pub vel_lo: u8,
    pub vel_hi: u8,
    #[serde(default)]
    pub gain_db: f64,
    /// Fine tune in cents.
    #[serde(default)]
    pub tune: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Clip {
    pub id: String,
    pub name: String,
    /// Start on the timeline, ticks.
    pub start: i64,
    /// Length on the timeline, ticks.
    pub length: i64,
    /// If set, the clip content repeats every `loop_length` ticks within `length`.
    #[serde(default)]
    pub loop_length: Option<i64>,
    #[serde(default)]
    pub notes: Vec<Note>,
    #[serde(default)]
    pub audio: Option<AudioRef>,
    /// A muted clip stays on the timeline but makes no sound (used when comping takes).
    #[serde(default)]
    pub muted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioRef {
    /// Path relative to the project folder.
    pub path: String,
    /// Offset into the file, seconds.
    #[serde(default)]
    pub offset: f64,
    #[serde(default)]
    pub gain_db: f64,
    /// Semitones of repitch (resampling; changes speed).
    #[serde(default)]
    pub transpose: f64,
    /// Time-stretch ratio with pitch preserved: 2.0 plays twice as long, 0.5 twice as fast.
    #[serde(default = "one")]
    pub stretch: f64,
    /// Fade lengths in seconds at the clip edges.
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Note {
    pub pitch: u8,
    /// Ticks from the clip start.
    pub start: i64,
    pub length: i64,
    pub velocity: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AutomationLane {
    /// "volume", "pan", or "<device id>:<param>".
    pub target: String,
    pub points: Vec<AutoPoint>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct AutoPoint {
    pub time: i64,
    pub value: f64,
    /// If true the value holds until the next point instead of ramping.
    #[serde(default)]
    pub hold: bool,
}

impl AutomationLane {
    pub fn value_at(&self, tick: f64) -> Option<f64> {
        let p = &self.points;
        if p.is_empty() {
            return None;
        }
        if tick <= p[0].time as f64 {
            return Some(p[0].value);
        }
        let last = p[p.len() - 1];
        if tick >= last.time as f64 {
            return Some(last.value);
        }
        let idx = p.partition_point(|q| (q.time as f64) <= tick);
        let a = p[idx - 1];
        let b = p[idx];
        if a.hold || b.time == a.time {
            return Some(a.value);
        }
        let f = (tick - a.time as f64) / (b.time - a.time) as f64;
        Some(a.value + (b.value - a.value) * f)
    }
}

impl Project {
    pub fn new(name: &str) -> Project {
        Project {
            name: name.to_string(),
            revision: 0,
            tempo: 120.0,
            time_sig: [4, 4],
            sample_rate: 48000,
            length: 8 * 4 * PPQ,
            tracks: vec![Track::new("master", "Master", TrackKind::Master)],
        }
    }

    pub fn meter(&self) -> Meter {
        Meter { num: self.time_sig[0], den: self.time_sig[1] }
    }

    pub fn track(&self, id: &str) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: &str) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    pub fn master(&self) -> &Track {
        self.tracks.iter().find(|t| t.kind == TrackKind::Master).expect("project has a master track")
    }

    pub fn find_clip(&self, id: &str) -> Option<(&Track, &Clip)> {
        for t in &self.tracks {
            if let Some(c) = t.clips.iter().find(|c| c.id == id) {
                return Some((t, c));
            }
        }
        None
    }

    pub fn find_device(&self, id: &str) -> Option<(&Track, &Device)> {
        for t in &self.tracks {
            if let Some(d) = t.devices().find(|d| d.id == id) {
                return Some((t, d));
            }
        }
        None
    }

    /// End of the last clip, in ticks.
    pub fn content_end(&self) -> i64 {
        self.tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.start + c.length).max().unwrap_or(0)
    }

    /// Every file the project refers to, relative to its folder, each once: clips' audio,
    /// samplers' samples and zones, and saved plugin states. What a client without the folder
    /// (the browser) has to fetch before the project sounds complete.
    pub fn files(&self) -> Vec<String> {
        let mut v: Vec<String> = vec![];
        let mut add = |p: &str| {
            if !v.iter().any(|x| x == p) {
                v.push(p.to_string());
            }
        };
        for t in &self.tracks {
            for c in &t.clips {
                if let Some(a) = &c.audio {
                    add(&a.path);
                }
            }
            for d in t.devices() {
                d.sample.iter().chain(d.zones.iter().map(|z| &z.path)).chain(d.state.iter()).for_each(|p| add(p));
            }
        }
        v
    }

    pub fn all_ids(&self) -> Vec<String> {
        let mut v = vec![];
        for t in &self.tracks {
            v.push(t.id.clone());
            for d in t.devices() {
                v.push(d.id.clone());
            }
            for c in &t.clips {
                v.push(c.id.clone());
            }
        }
        v
    }
}

impl Track {
    pub fn new(id: &str, name: &str, kind: TrackKind) -> Track {
        Track {
            id: id.to_string(),
            name: name.to_string(),
            kind,
            color: String::new(),
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            output: None,
            sends: vec![],
            instrument: None,
            effects: vec![],
            clips: vec![],
            automation: vec![],
        }
    }

    pub fn devices(&self) -> impl Iterator<Item = &Device> {
        self.instrument.iter().chain(self.effects.iter())
    }

    pub fn devices_mut(&mut self) -> impl Iterator<Item = &mut Device> {
        self.instrument.iter_mut().chain(self.effects.iter_mut())
    }
}

pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push('x');
    }
    out
}

/// Make `base` unique against `taken` by appending -2, -3, ...
pub fn unique_id(base: &str, taken: &[String]) -> String {
    if !taken.iter().any(|t| t == base) {
        return base.to_string();
    }
    let mut n = 2;
    loop {
        let cand = format!("{base}-{n}");
        if !taken.contains(&cand) {
            return cand;
        }
        n += 1;
    }
}

/// Suggest the closest known id for an error message.
pub fn suggest<'a>(needle: &str, hay: impl Iterator<Item = &'a String>) -> Option<String> {
    let mut best: Option<(usize, &String)> = None;
    for h in hay {
        let d = edit_distance(needle, h);
        if best.map(|b| d < b.0).unwrap_or(true) {
            best = Some((d, h));
        }
    }
    best.filter(|(d, h)| *d <= (h.len().max(needle.len()) / 2).max(2)).map(|(_, h)| h.clone())
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}
