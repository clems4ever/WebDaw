//! WAV reading and writing (PCM 8/16/24/32-bit and 32/64-bit float).

use crate::dsp::{Frame, Rng};
use anyhow::{anyhow, bail, Result};
use std::path::Path;

pub fn read(path: &Path) -> Result<(Vec<Frame>, u32)> {
    let data = std::fs::read(path).map_err(|e| anyhow!("cannot read {}: {e}", path.display()))?;
    parse(&data)
}

#[allow(clippy::needless_range_loop)] // parallel per-channel / per-line arrays are indexed together
pub fn parse(data: &[u8]) -> Result<(Vec<Frame>, u32)> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        bail!("not a WAV file (only RIFF/WAVE is supported; convert other formats to WAV first)");
    }
    let mut pos = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut frames = vec![];
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body_end = (pos + 8 + size).min(data.len());
        let body = &data[pos + 8..body_end];
        if id == b"fmt " && body.len() >= 16 {
            let mut tag = u16::from_le_bytes([body[0], body[1]]);
            let ch = u16::from_le_bytes([body[2], body[3]]);
            let sr = u32::from_le_bytes(body[4..8].try_into().unwrap());
            let bits = u16::from_le_bytes([body[14], body[15]]);
            if tag == 0xFFFE && body.len() >= 26 {
                tag = u16::from_le_bytes([body[24], body[25]]);
            }
            fmt = Some((tag, ch, sr, bits));
        } else if id == b"data" {
            let (tag, ch, _sr, bits) = fmt.ok_or_else(|| anyhow!("WAV data chunk before fmt chunk"))?;
            let ch = ch.max(1) as usize;
            let bytes = (bits / 8) as usize;
            if bytes == 0 {
                bail!("unsupported WAV bit depth {bits}");
            }
            let count = body.len() / (bytes * ch);
            frames.reserve(count);
            for i in 0..count {
                let mut f = [0.0; 2];
                for c in 0..ch.min(2) {
                    let o = (i * ch + c) * bytes;
                    let b = &body[o..o + bytes];
                    f[c] = match (tag, bits) {
                        (1, 8) => (b[0] as f64 - 128.0) / 128.0,
                        (1, 16) => i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0,
                        (1, 24) => (((b[2] as i8 as i32) << 16) | ((b[1] as i32) << 8) | b[0] as i32) as f64 / 8388608.0,
                        (1, 32) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64 / 2147483648.0,
                        (3, 32) => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
                        (3, 64) => f64::from_le_bytes(b.try_into().unwrap()),
                        _ => bail!("unsupported WAV encoding (format tag {tag}, {bits} bits)"),
                    };
                }
                if ch == 1 {
                    f[1] = f[0];
                }
                frames.push(f);
            }
        }
        pos = pos + 8 + size + (size & 1);
    }
    let (_, _, sr, _) = fmt.ok_or_else(|| anyhow!("WAV has no fmt chunk"))?;
    Ok((frames, sr))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BitDepth {
    I16,
    I24,
    F32,
}

impl BitDepth {
    pub fn parse(s: &str) -> Option<BitDepth> {
        match s {
            "16" => Some(BitDepth::I16),
            "24" => Some(BitDepth::I24),
            "32f" | "32" | "float" => Some(BitDepth::F32),
            _ => None,
        }
    }
}

/// Encode frames as a WAV file. Integer formats are dithered with TPDF noise (±1 LSB).
pub fn encode(frames: &[Frame], sr: u32, depth: BitDepth, dither: bool) -> Vec<u8> {
    let (tag, bits): (u16, u16) = match depth {
        BitDepth::I16 => (1, 16),
        BitDepth::I24 => (1, 24),
        BitDepth::F32 => (3, 32),
    };
    let bytes = (bits / 8) as usize;
    let data_len = frames.len() * 2 * bytes;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&(sr * 2 * bytes as u32).to_le_bytes());
    out.extend_from_slice(&((2 * bytes) as u16).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    let mut rng = Rng::new(0xD17E);
    for f in frames {
        for &x in f.iter().take(2) {
            match depth {
                BitDepth::F32 => out.extend_from_slice(&(x as f32).to_le_bytes()),
                BitDepth::I16 | BitDepth::I24 => {
                    let scale = if depth == BitDepth::I16 { 32768.0 } else { 8388608.0 };
                    let d = if dither { rng.unit() - rng.unit() } else { 0.0 };
                    let v = (x * scale + d).round().clamp(-scale, scale - 1.0) as i32;
                    if depth == BitDepth::I16 {
                        out.extend_from_slice(&(v as i16).to_le_bytes());
                    } else {
                        out.extend_from_slice(&v.to_le_bytes()[0..3]);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_all_depths() {
        let frames: Vec<Frame> = (0..1000).map(|i| [(i as f64 * 0.01).sin() * 0.5, (i as f64 * 0.02).cos() * 0.25]).collect();
        for (depth, tol) in [(BitDepth::I16, 1e-4), (BitDepth::I24, 1e-6), (BitDepth::F32, 1e-7)] {
            let bytes = encode(&frames, 48000, depth, true);
            let (back, sr) = parse(&bytes).unwrap();
            assert_eq!(sr, 48000);
            assert_eq!(back.len(), frames.len());
            for (a, b) in frames.iter().zip(back.iter()) {
                assert!((a[0] - b[0]).abs() < tol && (a[1] - b[1]).abs() < tol, "{depth:?}");
            }
        }
    }
}
