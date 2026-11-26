//! C-8: resource use of the process that runs the engine (the Tauri desktop
//! process or the headless service), measured on request only.
//!
//! CPU convention: share of the whole machine, like Windows Task Manager —
//! process CPU time over the window divided by (wall time x logical cores),
//! so 100 % means every core busy. The window is the last ~10 s of requests.
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Average window of the CPU share.
const CPU_WINDOW: Duration = Duration::from_secs(10);
/// Shorter spans are too noisy to report: `cpu_percent` stays `null`.
const MIN_CPU_SPAN: Duration = Duration::from_millis(250);
/// Samples closer than this replace the newest one (bounds the window).
const SAMPLE_SPACING: Duration = Duration::from_millis(500);
const MAX_SAMPLES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct HistoryUsage {
    pub used_bytes: u64,
    pub capacity_bytes: u64,
    pub write_queue_bytes: u64,
    pub write_queue_limit_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProcessUsage {
    /// `null` until two measurements are at least 250 ms apart.
    pub cpu_percent: Option<f64>,
    /// Span the average covers, when `cpu_percent` is set.
    pub cpu_window_ms: Option<u64>,
    pub logical_cores: usize,
    pub working_set_bytes: u64,
}

#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    cpu: Duration,
}

/// Sliding CPU samples of this process; the first one is taken when the
/// engine starts (a local clock read, no I/O).
pub struct ProcessMetrics {
    samples: Mutex<VecDeque<Sample>>,
}

impl Default for ProcessMetrics {
    fn default() -> Self {
        let mut samples = VecDeque::new();
        if let Some(cpu) = process_cpu_time() {
            samples.push_back(Sample {
                at: Instant::now(),
                cpu,
            });
        }
        Self {
            samples: Mutex::new(samples),
        }
    }
}

impl ProcessMetrics {
    /// Current use, or `None` when the OS gives no measurement (then nothing
    /// is shown: no value is made up).
    pub fn process(&self) -> Option<ProcessUsage> {
        let working_set_bytes = process_working_set()?;
        let cores = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1);
        let (cpu_percent, cpu_window_ms) = match process_cpu_time() {
            Some(cpu) => self.cpu_share(
                Sample {
                    at: Instant::now(),
                    cpu,
                },
                cores,
            ),
            None => (None, None),
        };
        Some(ProcessUsage {
            cpu_percent,
            cpu_window_ms,
            logical_cores: cores,
            working_set_bytes,
        })
    }

    fn cpu_share(&self, now: Sample, cores: usize) -> (Option<f64>, Option<u64>) {
        let mut samples = self
            .samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match samples.back() {
            Some(last) if now.at.saturating_duration_since(last.at) < SAMPLE_SPACING => {
                if samples.len() > 1 {
                    samples.pop_back();
                }
                samples.push_back(now);
            }
            _ => samples.push_back(now),
        }
        // Keep one sample at or beyond the window start as the reference.
        while (samples.len() > 2 && now.at.saturating_duration_since(samples[1].at) >= CPU_WINDOW)
            || samples.len() > MAX_SAMPLES
        {
            samples.pop_front();
        }
        let reference = samples[0];
        let span = now.at.saturating_duration_since(reference.at);
        if span < MIN_CPU_SPAN {
            return (None, None);
        }
        let used = now.cpu.saturating_sub(reference.cpu).as_secs_f64();
        let share = used / (span.as_secs_f64() * cores as f64) * 100.0;
        (
            Some(share.clamp(0.0, 100.0)),
            Some(u64::try_from(span.as_millis()).unwrap_or(u64::MAX)),
        )
    }
}

#[cfg(windows)]
fn process_cpu_time() -> Option<Duration> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the pseudo handle of the current process needs no closing and
    // every pointer targets a live local FILETIME.
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let ticks =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    // FILETIME counts 100 ns intervals.
    Some(Duration::from_nanos(
        ticks(kernel)
            .saturating_add(ticks(user))
            .saturating_mul(100),
    ))
}

#[cfg(windows)]
fn process_working_set() -> Option<u64> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>();
    // SAFETY: plain-data struct, zero is a valid value.
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    counters.cb = u32::try_from(size).ok()?;
    // SAFETY: `counters` is live and `cb` is its exact size.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    (ok != 0 && counters.WorkingSetSize > 0).then_some(counters.WorkingSetSize as u64)
}

#[cfg(not(windows))]
fn process_cpu_time() -> Option<Duration> {
    None
}

#[cfg(not(windows))]
fn process_working_set() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(base: Instant, ms: u64, cpu_ms: u64) -> Sample {
        Sample {
            at: base + Duration::from_millis(ms),
            cpu: Duration::from_millis(cpu_ms),
        }
    }

    #[test]
    fn cpu_share_is_normalised_by_cores_and_windowed() {
        let base = Instant::now();
        let metrics = ProcessMetrics {
            samples: Mutex::new(VecDeque::from([sample(base, 0, 0)])),
        };
        // Too short a span: no value.
        assert_eq!(metrics.cpu_share(sample(base, 100, 50), 4), (None, None));
        // 1 s of CPU over 2 s on 4 cores = 12.5 %.
        let (cpu, window) = metrics.cpu_share(sample(base, 2000, 1000), 4);
        assert!((cpu.unwrap() - 12.5).abs() < 1e-9);
        assert_eq!(window, Some(2000));
        // After 30 s the window starts near 20 s, not at the engine start.
        for ms in (4000..=30000).step_by(2000) {
            metrics.cpu_share(sample(base, ms, 1000), 4);
        }
        let (cpu, window) = metrics.cpu_share(sample(base, 32000, 1000), 4);
        assert_eq!(cpu, Some(0.0));
        assert!(window.unwrap() <= 12000 && window.unwrap() >= 10000);
        assert!(metrics.samples.lock().unwrap().len() <= MAX_SAMPLES);
    }

    #[cfg(windows)]
    #[test]
    fn this_process_is_measured() {
        let usage = ProcessMetrics::default().process().unwrap();
        assert!(usage.working_set_bytes > 1024 * 1024);
        assert!(usage.logical_cores >= 1);
    }
}
