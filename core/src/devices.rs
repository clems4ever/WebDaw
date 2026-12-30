//! Device registry: every instrument and effect, its parameters and presets.
//! This one table drives validation, `describe`, the generated UI panels and defaults.

use crate::effects::DELAY_SYNC;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Clone, Debug, Serialize)]
pub struct ParamSpec {
    pub name: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub unit: &'static str,
    /// Labels for enumerated params; the stored value is the index.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<&'static str>,
    pub desc: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceSpec {
    pub kind: &'static str,
    pub instrument: bool,
    pub desc: &'static str,
    pub params: Vec<ParamSpec>,
    pub presets: Vec<(&'static str, Vec<(&'static str, f64)>)>,
}

fn p(name: &'static str, min: f64, max: f64, default: f64, unit: &'static str, desc: &'static str) -> ParamSpec {
    ParamSpec { name, min, max, default, unit, options: vec![], desc }
}

fn e(name: &'static str, options: &[&'static str], default: usize, desc: &'static str) -> ParamSpec {
    ParamSpec { name, min: 0.0, max: (options.len() - 1) as f64, default: default as f64, unit: "", options: options.to_vec(), desc }
}

const WAVES: [&str; 4] = ["saw", "square", "triangle", "sine"];
const FILTERS: [&str; 4] = ["lp", "hp", "bp", "off"];
const ONOFF: [&str; 2] = ["off", "on"];

pub fn registry() -> &'static Vec<DeviceSpec> {
    static R: OnceLock<Vec<DeviceSpec>> = OnceLock::new();
    R.get_or_init(build)
}

pub fn spec(kind: &str) -> Option<&'static DeviceSpec> {
    registry().iter().find(|d| d.kind == kind)
}

/// Every device kind.
pub fn all() -> Vec<&'static DeviceSpec> {
    registry().iter().collect()
}

fn build() -> Vec<DeviceSpec> {
    let sync: Vec<&'static str> = DELAY_SYNC.iter().map(|s| s.0).collect();
    let graph = |instrument: bool| {
        let mut params: Vec<_> = crate::graph::MACROS.iter().map(|m| p(m, 0.0, 1.0, 0.5, "", "Graph macro")).collect();
        if instrument {
            params.push(p("attack", 0.0, 10.0, 0.012, "s", "Attack time"));
            params.push(p("release", 0.0, 10.0, 0.38, "s", "Note-off fade"));
        }
        params.push(p("level", -60.0, 12.0, 0.0, "dB", "Output gain"));
        DeviceSpec {
            kind: if instrument { "graph" } else { "graph_fx" }, instrument, params, presets: vec![],
            desc: if instrument { "Polyphonic signal graph. Set code, optionally sample or zones for take(rate); see describe graph_code." }
                  else { "Programmable stereo signal graph with input and sidechain key. See describe graph_code." },
        }
    };
    vec![
        DeviceSpec {
            kind: "synth",
            instrument: true,
            desc: "Polyphonic subtractive synth: two band-limited oscillators with unison, sub and noise, 12/24 dB filter with envelope, LFO, glide and mono mode.",
            params: vec![
                e("osc1_wave", &WAVES, 0, "Oscillator 1 waveform"),
                p("osc1_octave", -3.0, 3.0, 0.0, "oct", "Oscillator 1 octave shift"),
                p("osc1_semi", -12.0, 12.0, 0.0, "st", "Oscillator 1 semitone shift"),
                p("osc1_fine", -100.0, 100.0, 0.0, "cents", "Oscillator 1 fine tune"),
                p("osc1_level", 0.0, 1.0, 1.0, "", "Oscillator 1 level"),
                e("osc2_wave", &WAVES, 0, "Oscillator 2 waveform"),
                p("osc2_octave", -3.0, 3.0, 0.0, "oct", "Oscillator 2 octave shift"),
                p("osc2_semi", -12.0, 12.0, 0.0, "st", "Oscillator 2 semitone shift"),
                p("osc2_fine", -100.0, 100.0, 0.0, "cents", "Oscillator 2 fine tune"),
                p("osc2_level", 0.0, 1.0, 0.0, "", "Oscillator 2 level"),
                p("pulse_width", 0.05, 0.95, 0.5, "", "Pulse width for square waves"),
                p("sub_level", 0.0, 1.0, 0.0, "", "Sine sub oscillator, one octave below osc 1"),
                p("noise_level", 0.0, 1.0, 0.0, "", "White noise level"),
                p("unison", 1.0, 9.0, 1.0, "voices", "Unison voices per note (7 with detune ~25 gives a supersaw)"),
                p("detune", 0.0, 100.0, 0.0, "cents", "Unison detune spread"),
                p("spread", 0.0, 1.0, 0.0, "", "Unison stereo spread"),
                e("filter_type", &FILTERS, 0, "Filter mode"),
                e("filter_slope", &["12", "24"], 0, "Filter slope in dB/octave"),
                p("cutoff", 20.0, 20000.0, 8000.0, "Hz", "Filter cutoff"),
                p("resonance", 0.0, 1.0, 0.0, "", "Filter resonance"),
                p("env_amount", -96.0, 96.0, 0.0, "st", "Filter envelope depth in semitones"),
                p("key_track", 0.0, 1.0, 0.0, "", "How much the cutoff follows the played note"),
                p("attack", 0.0, 10.0, 0.005, "s", "Amp attack"),
                p("decay", 0.0, 10.0, 0.2, "s", "Amp decay"),
                p("sustain", 0.0, 1.0, 0.8, "", "Amp sustain level"),
                p("release", 0.0, 10.0, 0.2, "s", "Amp release"),
                p("f_attack", 0.0, 10.0, 0.005, "s", "Filter envelope attack"),
                p("f_decay", 0.0, 10.0, 0.2, "s", "Filter envelope decay"),
                p("f_sustain", 0.0, 1.0, 0.5, "", "Filter envelope sustain"),
                p("f_release", 0.0, 10.0, 0.2, "s", "Filter envelope release"),
                p("lfo_rate", 0.01, 30.0, 4.0, "Hz", "LFO rate"),
                p("lfo_pitch", 0.0, 12.0, 0.0, "st", "LFO to pitch (vibrato)"),
                p("lfo_cutoff", 0.0, 48.0, 0.0, "st", "LFO to cutoff"),
                p("lfo_pw", 0.0, 1.0, 0.0, "", "LFO to pulse width"),
                p("glide", 0.0, 2.0, 0.0, "s", "Portamento time"),
                e("mono", &ONOFF, 0, "Monophonic with legato"),
                p("vel_sens", 0.0, 1.0, 0.5, "", "Velocity sensitivity"),
                p("vel_cutoff", 0.0, 48.0, 0.0, "st", "Velocity to cutoff: how far the filter closes for the softest notes, so soft notes are darker"),
                p("key_decay", 0.0, 1.0, 0.0, "", "Higher notes decay faster, as struck strings do: at 1 the amp decay halves per octave above C4 and doubles per octave below"),
                p("level", -60.0, 12.0, 0.0, "dB", "Output level"),
            ],
            presets: vec![
                // a struck string: bright at the hammer, darkening and dying away, longer in the bass;
                // two slightly detuned strings beat gently; harder playing is brighter, not only louder
                ("piano", vec![("osc1_level", 0.75), ("osc2_wave", 2.0), ("osc2_level", 0.7), ("osc2_fine", 3.0), ("unison", 2.0), ("detune", 4.0), ("spread", 0.35), ("cutoff", 900.0), ("key_track", 0.9), ("env_amount", 38.0), ("vel_cutoff", 26.0), ("f_attack", 0.001), ("f_decay", 0.8), ("f_sustain", 0.12), ("f_release", 0.4), ("attack", 0.001), ("decay", 5.0), ("sustain", 0.0), ("release", 0.45), ("key_decay", 0.7), ("vel_sens", 0.75)]),
                ("saw_bass", vec![("osc2_level", 0.8), ("osc2_fine", 9.0), ("sub_level", 0.5), ("cutoff", 420.0), ("resonance", 0.25), ("env_amount", 38.0), ("filter_slope", 1.0), ("f_attack", 0.001), ("f_decay", 0.22), ("f_sustain", 0.15), ("attack", 0.002), ("decay", 0.3), ("sustain", 0.75), ("release", 0.08), ("mono", 1.0), ("vel_sens", 0.3)]),
                ("sub_bass", vec![("osc1_wave", 3.0), ("sub_level", 0.4), ("cutoff", 600.0), ("attack", 0.004), ("release", 0.1), ("sustain", 1.0), ("mono", 1.0), ("vel_sens", 0.2)]),
                ("supersaw_lead", vec![("osc2_level", 0.7), ("osc2_octave", 1.0), ("unison", 7.0), ("detune", 26.0), ("spread", 0.9), ("cutoff", 5200.0), ("resonance", 0.1), ("env_amount", 14.0), ("f_decay", 0.5), ("f_sustain", 0.6), ("attack", 0.008), ("decay", 0.4), ("sustain", 0.8), ("release", 0.35), ("lfo_rate", 5.5), ("lfo_pitch", 0.08), ("glide", 0.03)]),
                ("analog_pad", vec![("osc2_wave", 1.0), ("osc2_level", 0.6), ("osc2_fine", -7.0), ("pulse_width", 0.4), ("lfo_pw", 0.5), ("unison", 4.0), ("detune", 16.0), ("spread", 1.0), ("filter_slope", 1.0), ("cutoff", 1100.0), ("resonance", 0.12), ("env_amount", 12.0), ("f_attack", 1.2), ("f_decay", 2.0), ("f_sustain", 0.6), ("f_release", 2.0), ("attack", 0.7), ("decay", 1.5), ("sustain", 0.85), ("release", 2.2), ("lfo_rate", 0.3), ("lfo_cutoff", 5.0), ("vel_sens", 0.2)]),
                ("pluck", vec![("osc2_wave", 1.0), ("osc2_level", 0.5), ("osc2_fine", 6.0), ("cutoff", 380.0), ("resonance", 0.2), ("env_amount", 58.0), ("f_attack", 0.001), ("f_decay", 0.2), ("f_sustain", 0.0), ("f_release", 0.2), ("attack", 0.001), ("decay", 0.4), ("sustain", 0.0), ("release", 0.3), ("unison", 2.0), ("detune", 8.0), ("spread", 0.5)]),
                ("brass", vec![("osc2_level", 0.9), ("osc2_fine", 11.0), ("unison", 2.0), ("detune", 10.0), ("spread", 0.6), ("cutoff", 520.0), ("resonance", 0.1), ("env_amount", 44.0), ("f_attack", 0.07), ("f_decay", 0.6), ("f_sustain", 0.5), ("f_release", 0.3), ("attack", 0.03), ("decay", 0.5), ("sustain", 0.8), ("release", 0.25), ("lfo_rate", 5.0), ("lfo_pitch", 0.06)]),
                ("arp", vec![("osc1_wave", 1.0), ("pulse_width", 0.32), ("osc2_level", 0.5), ("osc2_octave", 1.0), ("cutoff", 1300.0), ("resonance", 0.3), ("env_amount", 34.0), ("f_decay", 0.13), ("f_sustain", 0.1), ("attack", 0.001), ("decay", 0.22), ("sustain", 0.2), ("release", 0.18)]),
                ("bell", vec![("osc1_wave", 3.0), ("osc2_wave", 2.0), ("osc2_level", 0.5), ("osc2_octave", 2.0), ("osc2_semi", 7.0), ("cutoff", 9000.0), ("attack", 0.001), ("decay", 1.4), ("sustain", 0.0), ("release", 1.2)]),
            ],
        },
        DeviceSpec {
            kind: "drums",
            instrument: true,
            desc: "Synthesized drum machine. Notes by name or MIDI number: kick 36, rim 37, snare 38, clap 39, tomlo 41, hat 42, tommid 45, ohat 46, tomhi 48, crash 49, ride 51, cowbell 56.",
            params: vec![
                p("level", -60.0, 12.0, 0.0, "dB", "Output level"),
                p("kick_tune", 30.0, 90.0, 50.0, "Hz", "Kick fundamental"),
                p("kick_decay", 0.05, 1.5, 0.35, "s", "Kick decay"),
                p("kick_punch", 0.0, 1.0, 0.6, "", "Kick pitch-sweep depth"),
                p("kick_level", 0.0, 1.5, 1.0, "", "Kick level"),
                p("snare_tune", 0.5, 2.0, 1.0, "x", "Snare body tuning"),
                p("snare_decay", 0.05, 1.0, 0.22, "s", "Snare noise decay"),
                p("snare_noise", 0.0, 1.0, 0.6, "", "Snare noise vs body balance"),
                p("snare_level", 0.0, 1.5, 0.8, "", "Snare level"),
                p("clap_decay", 0.05, 1.0, 0.25, "s", "Clap tail decay"),
                p("clap_level", 0.0, 1.5, 0.7, "", "Clap level"),
                p("hat_decay", 0.01, 0.3, 0.05, "s", "Closed hat decay"),
                p("hat_level", 0.0, 1.5, 0.5, "", "Hat level (closed and open)"),
                p("ohat_decay", 0.05, 1.5, 0.3, "s", "Open hat decay"),
                p("tom_tune", 0.5, 2.0, 1.0, "x", "Tom tuning"),
                p("tom_decay", 0.05, 1.5, 0.3, "s", "Tom decay"),
                p("tom_level", 0.0, 1.5, 0.8, "", "Tom level"),
                p("cymbal_level", 0.0, 1.5, 0.5, "", "Crash and ride level"),
                p("perc_level", 0.0, 1.5, 0.6, "", "Rim and cowbell level"),
            ],
            presets: vec![
                ("eighties", vec![("kick_tune", 52.0), ("kick_decay", 0.3), ("kick_punch", 0.7), ("snare_tune", 1.05), ("snare_decay", 0.3), ("snare_noise", 0.7), ("tom_decay", 0.45), ("hat_decay", 0.04)]),
                ("tight", vec![("kick_decay", 0.2), ("snare_decay", 0.14), ("hat_decay", 0.03), ("ohat_decay", 0.18)]),
                ("boom", vec![("kick_tune", 44.0), ("kick_decay", 0.8), ("kick_punch", 0.4)]),
            ],
        },
        DeviceSpec {
            kind: "sampler",
            instrument: true,
            desc: "Plays WAV files pitched by note (16-tap sinc interpolation). One file: set the device's `sample` field and the `root` param. Multi-sampled instrument: set `zones` (key ranges, velocity layers, round robin), e.g. {\"zones\":{\"folder\":\"samples/piano\"}} maps a folder using the note names and velocity layers in the file names; `root` is then ignored.",
            params: vec![
                p("root", 0.0, 127.0, 60.0, "note", "MIDI note at which the sample plays at original pitch"),
                p("tune", -100.0, 100.0, 0.0, "cents", "Fine tune"),
                e("one_shot", &ONOFF, 0, "Ignore note-off and play to the end"),
                p("attack", 0.0, 5.0, 0.001, "s", "Attack"),
                p("decay", 0.0, 5.0, 0.1, "s", "Decay"),
                p("sustain", 0.0, 1.0, 1.0, "", "Sustain"),
                p("release", 0.0, 5.0, 0.1, "s", "Release"),
                p("level", -60.0, 12.0, 0.0, "dB", "Output level"),
            ],
            presets: vec![],
        },
        DeviceSpec {
            kind: "eq",
            instrument: false,
            desc: "Four-band EQ (low shelf, two peaks, high shelf) with high-pass and low-pass filters of adjustable steepness (12 to 48 dB/octave).",
            params: vec![
                p("hp_freq", 0.0, 2000.0, 0.0, "Hz", "High-pass cutoff; 0 disables"),
                p("low_freq", 20.0, 1000.0, 100.0, "Hz", "Low shelf frequency"),
                p("low_gain", -24.0, 24.0, 0.0, "dB", "Low shelf gain"),
                p("mid1_freq", 40.0, 8000.0, 400.0, "Hz", "Peak 1 frequency"),
                p("mid1_gain", -24.0, 24.0, 0.0, "dB", "Peak 1 gain"),
                p("mid1_q", 0.2, 10.0, 1.0, "", "Peak 1 Q"),
                p("mid2_freq", 100.0, 16000.0, 2500.0, "Hz", "Peak 2 frequency"),
                p("mid2_gain", -24.0, 24.0, 0.0, "dB", "Peak 2 gain"),
                p("mid2_q", 0.2, 10.0, 1.0, "", "Peak 2 Q"),
                p("high_freq", 1000.0, 20000.0, 8000.0, "Hz", "High shelf frequency"),
                p("high_gain", -24.0, 24.0, 0.0, "dB", "High shelf gain"),
                p("lp_freq", 200.0, 22000.0, 22000.0, "Hz", "Low-pass cutoff; 22000 disables"),
                e("hp_slope", &["12", "24", "36", "48"], 0, "High-pass steepness in dB/octave"),
                e("lp_slope", &["12", "24", "36", "48"], 0, "Low-pass steepness in dB/octave"),
            ],
            presets: vec![],
        },
        DeviceSpec {
            kind: "compressor",
            instrument: false,
            desc: "Feed-forward compressor with soft knee. Set the device's `sidechain` field to a track id to duck this track from that track's signal (pumping).",
            params: vec![
                p("threshold", -60.0, 0.0, -18.0, "dB", "Threshold"),
                p("ratio", 1.0, 20.0, 4.0, ":1", "Ratio"),
                p("attack", 0.05, 200.0, 10.0, "ms", "Attack"),
                p("release", 5.0, 2000.0, 120.0, "ms", "Release"),
                p("knee", 0.0, 24.0, 6.0, "dB", "Knee width"),
                p("makeup", -12.0, 24.0, 0.0, "dB", "Make-up gain"),
                p("mix", 0.0, 1.0, 1.0, "", "Dry/wet (parallel compression)"),
            ],
            presets: vec![
                ("pump", vec![("threshold", -30.0), ("ratio", 8.0), ("attack", 1.0), ("release", 180.0), ("knee", 4.0)]),
                ("glue", vec![("threshold", -14.0), ("ratio", 2.0), ("attack", 30.0), ("release", 200.0), ("knee", 8.0), ("makeup", 1.5)]),
            ],
        },
        DeviceSpec {
            kind: "reverb",
            instrument: false,
            desc: "Algorithmic reverb: diffused 8-line feedback delay network with damping and modulation.",
            params: vec![
                p("size", 0.0, 1.0, 0.6, "", "Room size"),
                p("decay", 0.1, 20.0, 2.5, "s", "Decay time (RT60)"),
                p("predelay", 0.0, 200.0, 15.0, "ms", "Pre-delay"),
                p("damping", 0.0, 1.0, 0.5, "", "High-frequency damping"),
                p("low_cut", 20.0, 1000.0, 150.0, "Hz", "Low cut on the wet signal"),
                p("mix", 0.0, 1.0, 0.25, "", "Dry/wet; use 1.0 on a send bus"),
                p("width", 0.0, 1.5, 1.0, "", "Stereo width of the wet signal"),
                p("modulation", 0.0, 1.0, 0.3, "", "Delay modulation depth"),
            ],
            presets: vec![
                ("hall", vec![("size", 0.85), ("decay", 4.5), ("predelay", 25.0), ("damping", 0.45)]),
                ("plate", vec![("size", 0.45), ("decay", 1.8), ("predelay", 5.0), ("damping", 0.3)]),
                ("room", vec![("size", 0.25), ("decay", 0.7), ("predelay", 2.0), ("damping", 0.6)]),
            ],
        },
        DeviceSpec {
            kind: "delay",
            instrument: false,
            desc: "Stereo delay with tempo sync, ping-pong and filtered feedback.",
            params: vec![
                e("sync", &sync, 4, "Tempo-synced time; 'off' uses time_ms"),
                p("time_ms", 1.0, 2000.0, 350.0, "ms", "Delay time when sync is off"),
                p("feedback", 0.0, 0.95, 0.4, "", "Feedback"),
                e("ping_pong", &ONOFF, 1, "Alternate repeats left and right"),
                p("low_cut", 20.0, 2000.0, 200.0, "Hz", "Low cut in the feedback path"),
                p("high_cut", 500.0, 20000.0, 6000.0, "Hz", "High cut in the feedback path"),
                p("mix", 0.0, 1.0, 0.25, "", "Dry/wet"),
            ],
            presets: vec![],
        },
        DeviceSpec {
            kind: "chorus",
            instrument: false,
            desc: "Three-voice stereo chorus.",
            params: vec![
                p("rate", 0.05, 8.0, 0.6, "Hz", "Modulation rate"),
                p("depth", 0.0, 1.0, 0.5, "", "Modulation depth"),
                p("mix", 0.0, 1.0, 0.5, "", "Dry/wet"),
            ],
            presets: vec![],
        },
        DeviceSpec {
            kind: "saturator",
            instrument: false,
            desc: "Waveshaping distortion, 4x oversampled so harmonics do not alias.",
            params: vec![
                p("drive", 0.0, 36.0, 6.0, "dB", "Input drive"),
                e("mode", &["tanh", "soft", "hard", "tube"], 0, "Curve"),
                p("mix", 0.0, 1.0, 1.0, "", "Dry/wet"),
                p("output", -24.0, 12.0, 0.0, "dB", "Output trim"),
            ],
            presets: vec![],
        },
        DeviceSpec {
            kind: "limiter",
            instrument: false,
            desc: "Lookahead brickwall limiter (5 ms). Use last on the master.",
            params: vec![
                p("gain", -12.0, 24.0, 0.0, "dB", "Input gain"),
                p("ceiling", -12.0, 0.0, -1.0, "dB", "Output ceiling (sample peak)"),
                p("release", 5.0, 1000.0, 100.0, "ms", "Release"),
            ],
            presets: vec![],
        },
        DeviceSpec {
            kind: "filter",
            instrument: false,
            desc: "Resonant filter with LFO; automate `cutoff` for sweeps.",
            params: vec![
                e("type", &FILTERS, 0, "Mode"),
                p("cutoff", 20.0, 20000.0, 2000.0, "Hz", "Cutoff"),
                p("resonance", 0.0, 1.0, 0.2, "", "Resonance"),
                p("lfo_rate", 0.01, 20.0, 0.5, "Hz", "LFO rate"),
                p("lfo_depth", 0.0, 48.0, 0.0, "st", "LFO depth"),
            ],
            presets: vec![],
        },
        DeviceSpec {
            kind: "width",
            instrument: false,
            desc: "Stereo width (mid/side) with mono bass.",
            params: vec![
                p("width", 0.0, 2.0, 1.0, "", "0 = mono, 1 = unchanged, 2 = extra wide"),
                p("bass_mono", 0.0, 500.0, 0.0, "Hz", "Make everything below this frequency mono; 0 disables"),
            ],
            presets: vec![],
        },
        DeviceSpec {
            kind: "gain",
            instrument: false,
            desc: "Utility gain.",
            params: vec![p("gain", -60.0, 24.0, 0.0, "dB", "Gain")],
            presets: vec![],
        },
        graph(true), graph(false),
    ]
}

impl DeviceSpec {
    pub fn param(&self, name: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|p| p.name == name)
    }

    pub fn defaults(&self) -> BTreeMap<String, f64> {
        self.params.iter().map(|p| (p.name.to_string(), p.default)).collect()
    }

    /// Resolve a user-supplied value (number, or option label for enums) to the stored number.
    pub fn resolve(&self, name: &str, v: &Value) -> Result<f64, String> {
        let Some(ps) = self.param(name) else {
            let names: Vec<String> = self.params.iter().map(|p| p.name.to_string()).collect();
            let hint = crate::model::suggest(name, names.iter()).map(|s| format!("; did you mean \"{s}\"")).unwrap_or_default();
            return Err(format!("{} has no param \"{}\"{}. Params: {}", self.kind, name, hint, names.join(", ")));
        };
        match v {
            Value::Number(n) => {
                let x = n.as_f64().unwrap_or(ps.default);
                if x < ps.min - 1e-9 || x > ps.max + 1e-9 {
                    return Err(format!("{}.{} = {} is out of range {}..{} {}", self.kind, name, x, ps.min, ps.max, ps.unit));
                }
                Ok(x)
            }
            Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => {
                if let Some(i) = ps.options.iter().position(|o| o.eq_ignore_ascii_case(s)) {
                    return Ok(i as f64);
                }
                if let Ok(x) = s.parse::<f64>() {
                    return self.resolve(name, &serde_json::json!(x));
                }
                if ps.options.is_empty() {
                    Err(format!("{}.{} expects a number in {}..{} {}", self.kind, name, ps.min, ps.max, ps.unit))
                } else {
                    Err(format!("{}.{} must be one of: {}", self.kind, name, ps.options.join(", ")))
                }
            }
            _ => Err(format!("{}.{} expects a number", self.kind, name)),
        }
    }

    /// Human/agent readable value, using option labels for enums.
    pub fn display(&self, name: &str, v: f64) -> String {
        match self.param(name) {
            Some(ps) if !ps.options.is_empty() => ps.options.get(v.round() as usize).unwrap_or(&"?").to_string(),
            _ => fmt_num(v),
        }
    }
}

pub fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{:.4}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub fn kinds() -> Vec<&'static str> {
    all().iter().map(|d| d.kind).collect()
}
