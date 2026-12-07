//! Resource monitor: this process's CPU and RAM, plus the system's, sampled every 2 s and
//! pushed to the UI over SSE (`ServerEvent::Monitor`). Uses Win32 calls directly, no crate.

use crate::events::{Hub, ServerEvent};
use parking_lot::Mutex;
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Default, Serialize)]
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
                app_mem: imp::process_memory(),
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
                    app_mem: imp::process_memory(),
                    sys_cpu: sys_cpu.clamp(0.0, 100.0) as f32,
                    sys_mem_used,
                    sys_mem_total,
                };
                *last.lock() = s;
                hub.send(ServerEvent::Monitor(s));
            }
        });
        m
    }

    pub fn snapshot(&self) -> Snapshot {
        *self.last.lock()
    }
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
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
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

    pub(super) fn process_memory() -> u64 {
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        unsafe {
            if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).as_bool() {
                pmc.WorkingSetSize as u64
            } else {
                0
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
    pub(super) fn process_memory() -> u64 {
        0
    }
    pub(super) fn system_memory() -> (u64, u64) {
        (0, 0)
    }
}
