//! Musical time, durations and pitch parsing.
//!
//! Internal unit: ticks, 960 per quarter note. Agents and humans may write
//! positions as beats (number, 0-based) or "bar.beat.tick" (1-based bar and beat).

use serde_json::Value;

pub const PPQ: i64 = 960;

#[derive(Clone, Copy, Debug)]
pub struct Meter {
    pub num: u32,
    pub den: u32,
}

impl Meter {
    pub fn ticks_per_beat(&self) -> i64 {
        PPQ * 4 / self.den as i64
    }
    pub fn ticks_per_bar(&self) -> i64 {
        self.ticks_per_beat() * self.num as i64
    }
}

pub fn format_pos(ticks: i64, m: Meter) -> String {
    let bar = ticks.div_euclid(m.ticks_per_bar());
    let rem = ticks.rem_euclid(m.ticks_per_bar());
    let beat = rem / m.ticks_per_beat();
    let tick = rem % m.ticks_per_beat();
    format!("{}.{}.{}", bar + 1, beat + 1, tick)
}

/// Format a duration compactly: bars ("2b"), note fractions ("1/8"), or ticks ("t100").
pub fn format_dur(ticks: i64, m: Meter) -> String {
    let bar = m.ticks_per_bar();
    if ticks > 0 && ticks % bar == 0 {
        return format!("{}b", ticks / bar);
    }
    let whole = PPQ * 4;
    for den in [1i64, 2, 4, 8, 16, 32, 64] {
        if whole % den == 0 && ticks > 0 && (ticks * den) % whole == 0 {
            let n = ticks * den / whole;
            return format!("{}/{}", n, den);
        }
    }
    for den in [3i64, 6, 12, 24, 48] {
        if ticks > 0 && (ticks * den) % whole == 0 {
            let n = ticks * den / whole;
            return format!("{}/{}", n, den);
        }
    }
    format!("t{}", ticks)
}

/// Parse a position. Numbers are beats (quarter notes) from 0. Strings are
/// "bar.beat.tick" (1-based bar/beat; beat and tick optional), or a number of beats.
pub fn parse_pos(v: &Value, m: Meter) -> Result<i64, String> {
    match v {
        Value::Number(n) => Ok((n.as_f64().unwrap_or(0.0) * PPQ as f64).round() as i64),
        Value::String(s) => parse_pos_str(s, m),
        _ => Err(format!("invalid position {v}; use beats (e.g. 4) or \"bar.beat.tick\" (e.g. \"2.1.0\")")),
    }
}

pub fn parse_pos_str(s: &str, m: Meter) -> Result<i64, String> {
    let s = s.trim();
    let parts: Vec<&str> = s.split('.').collect();
    let err = || format!("invalid position \"{s}\"; use \"bar.beat.tick\" with 1-based bar and beat (e.g. \"5.1.0\"), or \"5\" for the start of bar 5");
    if parts.is_empty() || parts.len() > 3 {
        return Err(err());
    }
    let bar: i64 = parts[0].parse().map_err(|_| err())?;
    let beat: i64 = if parts.len() > 1 { parts[1].parse().map_err(|_| err())? } else { 1 };
    let tick: i64 = if parts.len() > 2 { parts[2].parse().map_err(|_| err())? } else { 0 };
    if bar < 1 || beat < 1 {
        return Err(format!("invalid position \"{s}\": bar and beat are 1-based (the song starts at \"1.1.0\")"));
    }
    Ok((bar - 1) * m.ticks_per_bar() + (beat - 1) * m.ticks_per_beat() + tick)
}

/// Parse a duration. Numbers are beats. Strings: "1/8", "1/8t" (triplet), "1/8." (dotted),
/// "3/16", "2b" or "2 bars", "t240" (ticks), or a plain number of beats.
pub fn parse_dur(v: &Value, m: Meter) -> Result<i64, String> {
    match v {
        Value::Number(n) => Ok((n.as_f64().unwrap_or(0.0) * PPQ as f64).round() as i64),
        Value::String(s) => parse_dur_str(s, m),
        _ => Err(format!("invalid duration {v}")),
    }
}

pub fn parse_dur_str(s: &str, m: Meter) -> Result<i64, String> {
    let s = s.trim();
    let err = || format!("invalid duration \"{s}\"; examples: \"1/8\", \"1/16t\", \"1/4.\", \"2b\" (bars), \"t240\" (ticks), or beats as a number");
    if let Some(t) = s.strip_prefix('t') {
        return t.parse::<i64>().map_err(|_| err());
    }
    for suf in [" bars", " bar", "bars", "bar", "b"] {
        if let Some(n) = s.strip_suffix(suf) {
            let n: f64 = n.trim().parse().map_err(|_| err())?;
            return Ok((n * m.ticks_per_bar() as f64).round() as i64);
        }
    }
    if let Some((a, b)) = s.split_once('/') {
        let (b, mult) = if let Some(b) = b.strip_suffix('t') {
            (b, 2.0 / 3.0)
        } else if let Some(b) = b.strip_suffix('.') {
            (b, 1.5)
        } else {
            (b, 1.0)
        };
        let a: f64 = a.trim().parse().map_err(|_| err())?;
        let b: f64 = b.trim().parse().map_err(|_| err())?;
        if b <= 0.0 {
            return Err(err());
        }
        return Ok((a / b * 4.0 * PPQ as f64 * mult).round() as i64);
    }
    let n: f64 = s.parse().map_err(|_| err())?;
    Ok((n * PPQ as f64).round() as i64)
}

const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub fn pitch_name(p: u8) -> String {
    format!("{}{}", NAMES[(p % 12) as usize], (p as i32 / 12) - 1)
}

pub const DRUM_NAMES: [(&str, u8); 14] = [
    ("kick", 36),
    ("rim", 37),
    ("snare", 38),
    ("clap", 39),
    ("tomlo", 41),
    ("hat", 42),
    ("tommid", 45),
    ("ohat", 46),
    ("tomhi", 48),
    ("crash", 49),
    ("ride", 51),
    ("cowbell", 56),
    ("hh", 42),
    ("oh", 46),
];

/// Parse a pitch: MIDI number, note name ("C#3", "Bb2"; C4 = 60), or drum name ("kick").
pub fn parse_pitch(s: &str) -> Result<u8, String> {
    let s = s.trim();
    if let Ok(n) = s.parse::<i64>() {
        if (0..=127).contains(&n) {
            return Ok(n as u8);
        }
        return Err(format!("pitch {n} out of range 0..127"));
    }
    let lower = s.to_ascii_lowercase();
    for (name, p) in DRUM_NAMES {
        if lower == name {
            return Ok(p);
        }
    }
    let err = || format!("invalid pitch \"{s}\"; use a note name like C#3 or Bb2 (C4 = MIDI 60), a MIDI number, or a drum name (kick, snare, clap, hat, ohat, tomlo, tommid, tomhi, crash, ride, rim, cowbell)");
    let mut chars = s.chars();
    let letter = chars.next().ok_or_else(err)?.to_ascii_uppercase();
    let mut semi: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(err()),
    };
    let rest: String = chars.collect();
    let mut rest = rest.as_str();
    loop {
        if let Some(r) = rest.strip_prefix('#') {
            semi += 1;
            rest = r;
        } else if let Some(r) = rest.strip_prefix('b') {
            semi -= 1;
            rest = r;
        } else {
            break;
        }
    }
    let oct: i32 = rest.parse().map_err(|_| err())?;
    let p = (oct + 1) * 12 + semi;
    if !(0..=127).contains(&p) {
        return Err(format!("pitch \"{s}\" out of MIDI range"));
    }
    Ok(p as u8)
}

pub fn pitch_from_value(v: &Value) -> Result<u8, String> {
    match v {
        Value::Number(n) => {
            let n = n.as_i64().unwrap_or(-1);
            if (0..=127).contains(&n) {
                Ok(n as u8)
            } else {
                Err(format!("pitch {n} out of range 0..127"))
            }
        }
        Value::String(s) => parse_pitch(s),
        _ => Err(format!("invalid pitch {v}")),
    }
}

pub fn ticks_to_seconds(ticks: f64, tempo: f64) -> f64 {
    ticks / PPQ as f64 * 60.0 / tempo
}

pub fn seconds_to_ticks(sec: f64, tempo: f64) -> f64 {
    sec * tempo / 60.0 * PPQ as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    const M: Meter = Meter { num: 4, den: 4 };

    #[test]
    fn positions() {
        assert_eq!(parse_pos_str("1.1.0", M).unwrap(), 0);
        assert_eq!(parse_pos_str("2", M).unwrap(), 3840);
        assert_eq!(parse_pos_str("2.3.120", M).unwrap(), 3840 + 1920 + 120);
        assert_eq!(format_pos(3840 + 1920 + 120, M), "2.3.120");
        assert!(parse_pos_str("0.1.0", M).is_err());
    }

    #[test]
    fn durations() {
        assert_eq!(parse_dur_str("1/4", M).unwrap(), 960);
        assert_eq!(parse_dur_str("1/8", M).unwrap(), 480);
        assert_eq!(parse_dur_str("1/8t", M).unwrap(), 320);
        assert_eq!(parse_dur_str("1/4.", M).unwrap(), 1440);
        assert_eq!(parse_dur_str("2b", M).unwrap(), 7680);
        assert_eq!(format_dur(480, M), "1/8");
        assert_eq!(format_dur(7680, M), "2b");
        assert_eq!(format_dur(1440, M), "3/8");
    }

    #[test]
    fn pitches() {
        assert_eq!(parse_pitch("C4").unwrap(), 60);
        assert_eq!(parse_pitch("A4").unwrap(), 69);
        assert_eq!(parse_pitch("Bb2").unwrap(), 46);
        assert_eq!(parse_pitch("kick").unwrap(), 36);
        assert_eq!(pitch_name(61), "C#4");
    }
}
