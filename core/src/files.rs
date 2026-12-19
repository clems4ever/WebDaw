//! Where the engine gets a project's files (audio clips, samples, saved plugin states): from
//! the project folder on disk, or from memory where there is no disk (the browser, which
//! downloads them first). Both decode and resample the same way, so a project sounds the same.

use crate::dsp::resample;
use crate::instruments::AudioData;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub trait Files: Send + Sync {
    /// A WAV file of the project (path relative to the project), decoded at rate `sr`.
    fn audio(&self, path: &str, sr: f64) -> Option<Arc<AudioData>>;
    /// A file's bytes.
    fn bytes(&self, path: &str) -> Option<Vec<u8>>;
}

/// The project folder on disk.
pub struct Dir(pub PathBuf);

impl Files for Dir {
    fn audio(&self, path: &str, sr: f64) -> Option<Arc<AudioData>> {
        load_shared(&self.0.join(path), sr)
    }
    fn bytes(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.0.join(path)).ok()
    }
}

/// Decode a file and convert it to the engine rate, once per process: the live engine and
/// every render share the result. A file that changes on disk is read again.
fn load_shared(full: &Path, sr: f64) -> Option<Arc<AudioData>> {
    type Key = (PathBuf, u64);
    type Cache = Mutex<HashMap<Key, (std::time::SystemTime, Arc<AudioData>)>>;
    static CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mtime = std::fs::metadata(full).and_then(|m| m.modified()).ok()?;
    let key = (full.to_path_buf(), sr.to_bits());
    if let Some((t, data)) = cache.lock().unwrap().get(&key) {
        if *t == mtime {
            return Some(data.clone());
        }
    }
    let (frames, file_sr) = crate::wav::read(full).ok()?;
    let data = Arc::new(AudioData { frames: resample(&frames, file_sr as f64, sr), sample_rate: sr });
    cache.lock().unwrap().insert(key, (mtime, data.clone()));
    Some(data)
}

/// Files handed over in memory, by their path in the project.
#[derive(Default)]
pub struct Memory {
    files: Mutex<HashMap<String, Arc<Vec<u8>>>>,
    decoded: Mutex<HashMap<(String, u64), Arc<AudioData>>>,
}

impl Memory {
    pub fn new() -> Memory {
        Memory::default()
    }

    /// Add or replace a file (its decoded audio is forgotten).
    pub fn insert(&self, path: &str, bytes: Vec<u8>) {
        self.files.lock().unwrap().insert(path.to_string(), Arc::new(bytes));
        self.decoded.lock().unwrap().retain(|(p, _), _| p != path);
    }

    pub fn contains(&self, path: &str) -> bool {
        self.files.lock().unwrap().contains_key(path)
    }
}

impl Files for Memory {
    fn audio(&self, path: &str, sr: f64) -> Option<Arc<AudioData>> {
        let key = (path.to_string(), sr.to_bits());
        if let Some(d) = self.decoded.lock().unwrap().get(&key) {
            return Some(d.clone());
        }
        let bytes = self.files.lock().unwrap().get(path)?.clone();
        let (frames, file_sr) = crate::wav::parse(&bytes).ok()?;
        let data = Arc::new(AudioData { frames: resample(&frames, file_sr as f64, sr), sample_rate: sr });
        self.decoded.lock().unwrap().insert(key, data.clone());
        Some(data)
    }
    fn bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.files.lock().unwrap().get(path).map(|b| b.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{encode, BitDepth};

    fn tone(n: usize) -> Vec<crate::dsp::Frame> {
        (0..n).map(|i| { let v = (i as f64 * 0.05).sin() * 0.5; [v, -v] }).collect()
    }

    #[test]
    fn memory_and_disk_decode_alike() {
        let wav = encode(&tone(4800), 48000, BitDepth::F32, false);
        let dir = std::env::temp_dir().join(format!("daw-files-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        std::fs::write(dir.join("audio/a.wav"), &wav).unwrap();
        let mem = Memory::new();
        assert!(!mem.contains("audio/a.wav") && mem.audio("audio/a.wav", 48000.0).is_none());
        mem.insert("audio/a.wav", wav.clone());
        assert!(mem.contains("audio/a.wav"));
        for sr in [48000.0, 44100.0, 96000.0] {
            let a = mem.audio("audio/a.wav", sr).unwrap();
            let b = Dir(dir.clone()).audio("audio/a.wav", sr).unwrap();
            assert_eq!(a.frames, b.frames, "at {sr} Hz");
            assert_eq!(a.sample_rate, sr);
        }
        assert_eq!(mem.bytes("audio/a.wav").unwrap(), wav);
        assert_eq!(Dir(dir.clone()).bytes("audio/a.wav").unwrap(), wav);
        // replacing a file forgets its decoded audio
        mem.insert("audio/a.wav", encode(&tone(100), 48000, BitDepth::F32, false));
        assert_eq!(mem.audio("audio/a.wav", 48000.0).unwrap().frames.len(), 100);
        // a file that is not WAV is no audio (the clip stays silent)
        mem.insert("audio/b.wav", b"not a wav".to_vec());
        assert!(mem.audio("audio/b.wav", 48000.0).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
