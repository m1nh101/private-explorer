//! Resource monitor: this process's CPU and RAM, plus the system's, sampled every 2 s and
//! broadcast to the UI (`EngineEvent::Monitor`). Uses Win32 calls directly, no crate.

use crate::engine::events::{Hub, EngineEvent};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Default)]
pub struct Snapshot {
    /// CPU used by this process, percent of the whole machine (all cores = 100).
    pub app_cpu: f32,
    /// Working set of this process, bytes.
    pub app_mem: u64,
    /// CPU used by the whole system, percent.
    pub sys_cpu: f32,
    pub sys_mem_used: u64,
    pub sys_mem_total: u64,
}

#[derive(Clone, Default)]
pub struct Monitor {
    last: Arc<Mutex<Snapshot>>,
}

impl Monitor {
    /// Start sampling on the Tokio runtime.
    pub fn start(hub: Hub) -> Self {
        let (sys_mem_used, sys_mem_total) = imp::system_memory();
        // Memory is known right away; CPU needs two samples.
        let m = Monitor {
            last: Arc::new(Mutex::new(Snapshot {
                app_mem: imp::process_memory().0,
                sys_mem_used,
                sys_mem_total,
                ..Default::default()
            })),
        };
        let last = m.last.clone();
        tokio::spawn(async move {
            let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
            let mut prev = imp::cpu_times();
            let mut prev_at = Instant::now();
            let mut tick = tokio::time::interval(INTERVAL);
            tick.tick().await;
            loop {
                tick.tick().await;
                let now = imp::cpu_times();
                let wall = prev_at.elapsed().as_secs_f64();
                prev_at = Instant::now();

                // Times are in 100 ns units.
                let app = now.process.saturating_sub(prev.process) as f64 / 1e7;
                let app_cpu = if wall > 0.0 { app / wall / cores * 100.0 } else { 0.0 };
                let busy = now.sys_busy.saturating_sub(prev.sys_busy) as f64;
                let total = busy + now.sys_idle.saturating_sub(prev.sys_idle) as f64;
                let sys_cpu = if total > 0.0 { busy / total * 100.0 } else { 0.0 };
                prev = now;

                let (sys_mem_used, sys_mem_total) = imp::system_memory();
                let s = Snapshot {
                    app_cpu: app_cpu.clamp(0.0, 100.0) as f32,
                    app_mem: imp::process_memory().0,
                    sys_cpu: sys_cpu.clamp(0.0, 100.0) as f32,
                    sys_mem_used,
                    sys_mem_total,
                };
                *last.lock() = s;
                hub.send(EngineEvent::Monitor(s));
            }
        });
        m
    }

    pub fn snapshot(&self) -> Snapshot {
        *self.last.lock()
    }
}

/// One reading of this process: CPU time used so far (kernel + user, 100 ns units),
/// working set and private bytes. Used by the video benchmark.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ProcessSample {
    pub cpu_100ns: u64,
    pub working_set: u64,
    pub private_bytes: u64,
}

pub(crate) fn process_sample() -> ProcessSample {
    let (working_set, private_bytes) = imp::process_memory();
    ProcessSample { cpu_100ns: imp::cpu_times().process, working_set, private_bytes }
}

#[derive(Default, Clone, Copy)]
struct CpuTimes {
    /// Kernel + user time of this process.
    process: u64,
    /// System kernel + user time minus idle (kernel time includes idle).
    sys_busy: u64,
    sys_idle: u64,
}

#[cfg(windows)]
mod imp {
    use super::CpuTimes;
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};

    fn ft(f: FILETIME) -> u64 {
        ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
    }

    pub(super) fn cpu_times() -> CpuTimes {
        let mut out = CpuTimes::default();
        unsafe {
            let (mut c, mut e, mut k, mut u) = Default::default();
            if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).is_ok() {
                out.process = ft(k) + ft(u);
            }
            let (mut idle, mut k, mut u) = Default::default();
            if GetSystemTimes(Some(&mut idle), Some(&mut k), Some(&mut u)).is_ok() {
                out.sys_idle = ft(idle);
                out.sys_busy = (ft(k) + ft(u)).saturating_sub(ft(idle));
            }
        }
        out
    }

    /// (working set, private bytes) of this process.
    pub(super) fn process_memory() -> (u64, u64) {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        unsafe {
            let p = &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS;
            if K32GetProcessMemoryInfo(GetCurrentProcess(), p, pmc.cb).as_bool() {
                (pmc.WorkingSetSize as u64, pmc.PrivateUsage as u64)
            } else {
                (0, 0)
            }
        }
    }

    /// (used, total) physical memory in bytes.
    pub(super) fn system_memory() -> (u64, u64) {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            if GlobalMemoryStatusEx(&mut ms).is_ok() {
                (ms.ullTotalPhys - ms.ullAvailPhys, ms.ullTotalPhys)
            } else {
                (0, 0)
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::CpuTimes;

    pub(super) fn cpu_times() -> CpuTimes {
        CpuTimes::default()
    }
    pub(super) fn process_memory() -> (u64, u64) {
        (0, 0)
    }
    pub(super) fn system_memory() -> (u64, u64) {
        (0, 0)
    }
}
