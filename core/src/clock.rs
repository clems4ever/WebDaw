//! Wall-clock timing for diagnostics (per-track CPU, render timings). The browser build has no
//! clock it may read from inside the engine (`std::time::Instant` panics on wasm32), so there
//! every stopwatch reads zero.

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
pub struct Stopwatch(std::time::Instant);

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy)]
pub struct Stopwatch;

impl Stopwatch {
    pub fn start() -> Stopwatch {
        #[cfg(not(target_arch = "wasm32"))]
        return Stopwatch(std::time::Instant::now());
        #[cfg(target_arch = "wasm32")]
        return Stopwatch;
    }

    /// Seconds since the stopwatch started.
    pub fn secs(&self) -> f64 {
        #[cfg(not(target_arch = "wasm32"))]
        return self.0.elapsed().as_secs_f64();
        #[cfg(target_arch = "wasm32")]
        return 0.0;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn measures_time_passing() {
        let w = super::Stopwatch::start();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(w.secs() >= 0.004);
    }
}
