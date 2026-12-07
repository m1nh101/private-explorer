//! Change notifications pushed to the browser over Server-Sent Events.

use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    /// Children of these directories changed.
    DirChanged { ids: Vec<i64> },
    /// Scan progress of a root.
    Scan { root_id: i64, scanning: bool, scanned: u64, stale: bool },
    /// Roots were added or removed.
    RootsChanged,
    /// Periodic CPU / RAM sample (fields flattened next to `type`).
    Monitor(crate::monitor::Snapshot),
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanState {
    pub scanning: bool,
    pub scanned: u64,
    /// Live changes were lost (watcher overflow or a failed batch): the root needs a rescan.
    pub stale: bool,
}

#[derive(Clone)]
pub struct Hub {
    pub tx: broadcast::Sender<ServerEvent>,
    pub scans: Arc<Mutex<HashMap<i64, ScanState>>>,
}

impl Hub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self { tx, scans: Arc::default() }
    }

    pub fn send(&self, ev: ServerEvent) {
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
        self.send(ServerEvent::Scan { root_id, scanning, scanned, stale });
    }

    /// Mark a root as needing a manual rescan (scans never start on their own).
    pub fn mark_stale(&self, root_id: i64) {
        let (scanning, scanned) = {
            let mut scans = self.scans.lock();
            let s = scans.entry(root_id).or_default();
            s.stale = true;
            (s.scanning, s.scanned)
        };
        self.send(ServerEvent::Scan { root_id, scanning, scanned, stale: true });
    }
}
