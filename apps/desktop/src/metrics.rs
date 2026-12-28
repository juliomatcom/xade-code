//! How busy this computer is: processor, memory and graphics card, for whatever wants to show it.
//!
//! [`latest`] is all there is to call. A thread reads the values while somebody keeps asking and
//! ends soon after nobody does, so nothing runs for a theme that shows none of this. They stay in
//! memory: never logged, kept or sent.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
#[path = "metrics/macos.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "metrics/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "metrics/windows.rs"]
mod platform;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod platform {
    #[derive(Default)]
    pub(super) struct Sampler;
    impl Sampler {
        pub(super) fn sample(&mut self) -> super::Reading {
            super::Reading::default()
        }
    }
}
#[cfg(any(target_os = "linux", windows, test))]
mod parse;

const EVERY: Duration = Duration::from_millis(500);
/// The thread ends when nobody asked for this long.
const UNWANTED: Duration = Duration::from_secs(3);

/// Every value goes from 0 to 1; `None` is one this computer does not tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    /// The load of each logical core.
    pub cores: Vec<f32>,
    pub memory: Option<f32>,
    pub gpu: Option<f32>,
    pub gpu_memory: Option<f32>,
}

impl Reading {
    /// The load of the whole processor.
    pub fn cpu(&self) -> Option<f32> {
        let sum: f32 = self.cores.iter().sum();
        (!self.cores.is_empty()).then(|| sum / self.cores.len() as f32)
    }
}

struct Shared {
    reading: Option<Arc<Reading>>,
    asked: Option<Instant>,
    running: bool,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    reading: None,
    asked: None,
    running: false,
});

/// The last reading, at most half a second old; `None` until the first one is there. Never blocks:
/// asking is what keeps the values coming.
pub fn latest() -> Option<Arc<Reading>> {
    let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    shared.asked = Some(Instant::now());
    if !shared.running {
        let thread = std::thread::Builder::new().name("metrics".into());
        match thread.spawn(watch) {
            Ok(_) => shared.running = true,
            Err(error) => tracing::warn!(%error, "could not read how busy the computer is"),
        }
    }
    shared.reading.clone()
}

fn watch() {
    let mut sampler = platform::Sampler::default();
    loop {
        let reading = sampler.sample();
        {
            let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
            if shared.asked.is_none_or(|at| at.elapsed() > UNWANTED) {
                shared.running = false;
                shared.reading = None;
                return;
            }
            shared.reading = Some(Arc::new(reading));
        }
        std::thread::sleep(EVERY);
    }
}

/// Asked for once: it starts programs, and the thread may come and go often.
#[cfg(any(target_os = "macos", windows))]
fn hardware() -> &'static xade_local::hardware::HardwareInfo {
    static HARDWARE: std::sync::OnceLock<xade_local::hardware::HardwareInfo> =
        std::sync::OnceLock::new();
    HARDWARE.get_or_init(xade_local::hardware::detect_hardware)
}

/// `used` of `total`, when that makes sense.
fn share(used: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| (used as f64 / total as f64).clamp(0.0, 1.0) as f32)
}

/// Turns counters of busy and all time that only grow into the load since the last ones.
#[cfg(any(target_os = "macos", target_os = "linux", test))]
#[derive(Default)]
struct Ticks {
    last: Vec<(u64, u64)>,
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
impl Ticks {
    /// The load of each core; none the first time, or when their number changed.
    fn loads(&mut self, now: Vec<(u64, u64)>) -> Vec<f32> {
        let last = std::mem::replace(&mut self.last, now);
        if last.len() != self.last.len() {
            return Vec::new();
        }
        let both = last.iter().zip(&self.last);
        both.map(|(before, now)| {
            let since = |a: u64, b: u64| b.saturating_sub(a);
            share(since(before.0, now.0), since(before.1, now.1)).unwrap_or(0.0)
        })
        .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn counters_become_loads() {
        let mut ticks = Ticks::default();
        assert!(ticks.loads(vec![(10, 100), (0, 100)]).is_empty());
        assert_eq!(ticks.loads(vec![(60, 200), (0, 200)]), [0.5, 0.0]);
        // No time went by, a counter that started over, and another number of cores.
        assert_eq!(ticks.loads(vec![(60, 200), (0, 100)]), [0.0, 0.0]);
        assert!(ticks.loads(vec![(60, 200)]).is_empty());
    }

    #[test]
    fn the_processor_is_as_busy_as_its_cores() {
        assert_eq!(Reading::default().cpu(), None);
        let cores = vec![1.0, 0.0, 0.5, 0.5];
        let reading = Reading {
            cores,
            ..Reading::default()
        };
        assert_eq!(reading.cpu(), Some(0.5));
        assert_eq!(share(3, 0), None);
        assert_eq!(share(3, 2), Some(1.0));
    }

    /// What this computer really tells.
    #[test]
    fn this_computer_is_read_while_somebody_asks() {
        let asked = Instant::now();
        let reading = loop {
            if let Some(reading) = latest().filter(|r| !r.cores.is_empty()) {
                break reading;
            }
            assert!(asked.elapsed() < Duration::from_secs(20), "never read");
            std::thread::sleep(Duration::from_millis(50));
        };
        println!("{reading:?}");
        let values = [reading.memory, reading.gpu, reading.gpu_memory];
        let all = reading
            .cores
            .iter()
            .copied()
            .chain(values.into_iter().flatten());
        assert!(all.into_iter().all(|v| (0.0..=1.0).contains(&v)));
        assert!(reading.memory.unwrap() > 0.0);
    }
}
