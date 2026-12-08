//! Change notifications broadcast to the UI (`Core::subscribe`), and per-root scan state.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// Children of these directories changed.
    DirChanged { ids: Vec<i64> },
    /// Scan progress of a root.
    Scan { root_id: i64, scanning: bool, scanned: u64, stale: bool },
    /// Roots were added or removed.
    RootsChanged,
    /// Periodic CPU / RAM sample (fields flattened next to `type`).
    Monitor(crate::engine::monitor::Snapshot),
}

#[derive(Debug, Clone, Default)]
pub struct ScanState {
    pub scanning: bool,
    pub scanned: u64,
    /// Live changes were lost (watcher overflow or a failed batch): the root needs a rescan.
    pub stale: bool,
}

#[derive(Clone)]
pub struct Hub {
    pub tx: broadcast::Sender<EngineEvent>,
    pub scans: Arc<Mutex<HashMap<i64, ScanState>>>,
    /// Live watching of roots for file changes (the user setting; off by default).
    pub watching: Arc<AtomicBool>,
}

impl Hub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self { tx, scans: Arc::default(), watching: Arc::default() }
    }

    pub fn watching(&self) -> bool {
        self.watching.load(Ordering::Relaxed)
    }

    pub fn send(&self, ev: EngineEvent) {
        let _ = self.tx.send(ev);
    }

    /// Scan progress. A finished scan clears the stale flag.
    pub fn scan_progress(&self, root_id: i64, scanning: bool, scanned: u64) {
        let stale = {
            let mut scans = self.scans.lock();
            let s = scans.entry(root_id).or_default();
            s.scanning = scanning;
            s.scanned = scanned;
            if !scanning {
                s.stale = false;
            }
            s.stale
        };
        self.send(EngineEvent::Scan { root_id, scanning, scanned, stale });
    }

    /// Mark a root as needing a manual rescan (scans never start on their own).
    pub fn mark_stale(&self, root_id: i64) {
        let (scanning, scanned) = {
            let mut scans = self.scans.lock();
            let s = scans.entry(root_id).or_default();
            s.stale = true;
            (s.scanning, s.scanned)
        };
        self.send(EngineEvent::Scan { root_id, scanning, scanned, stale: true });
    }
}
