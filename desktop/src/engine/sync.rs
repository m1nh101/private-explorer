//! The single writer thread. It owns the SQLite write connection and the Tantivy writer,
//! runs scans, applies watcher changes in debounced batches, and notifies the UI.

use crate::engine::config::{path_allowed, path_is_within, Config};
use crate::engine::db::{self, Entry, NewEntry};
use crate::engine::events::{Hub, EngineEvent};
use crate::engine::scanner::{self, mtime_ms};
use crate::engine::search::SearchWriter;
use crate::engine::watcher::{FsChange, Watcher};
use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use rusqlite::Connection;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub enum Cmd {
    /// Create the root's entry if needed and start watching it. With `scan`, also
    /// reconcile it with the disk; otherwise the cached contents are served as they are.
    StartRoot { id: i64, scan: bool },
    Rescan(i64),
    RemoveRoot(i64),
    Fs(i64, Vec<FsChange>),
    /// Refill the search index from SQLite.
    RebuildIndex,
    /// The include/exclude/media filter changed since the cache was built: delete cached
    /// entries it no longer allows, then store `signature`. With `mark_stale`, roots are
    /// flagged for a rescan (a widened filter cannot be filled from the cache).
    ApplyFilter { signature: String, mark_stale: bool },
    /// Turn live watching of all roots on or off, and store the setting.
    SetWatch(bool),
    Shutdown,
}

#[derive(Clone)]
struct RootInfo {
    id: i64,
    path: String,
    entry_id: i64,
}

pub struct Ctx {
    pub conn: Connection,
    pub idx: SearchWriter,
    pub cfg: Arc<Config>,
    pub hub: Hub,
    tx: Sender<Cmd>,
    roots: HashMap<i64, RootInfo>,
    watchers: HashMap<i64, Watcher>,
    data_dir: String,
    affected: HashSet<i64>,
}

/// Settings key holding `Config::filter_signature` of the filter the cache was built with.
pub const FILTER_KEY: &str = "index_filter";
/// Settings key of the live-watching switch: `"1"` = on; anything else or missing = off.
pub const WATCH_KEY: &str = "watch_changes";

const DEBOUNCE: Duration = Duration::from_millis(300);
const MAX_DELAY: Duration = Duration::from_secs(2);

impl Ctx {
    pub fn new(
        conn: Connection,
        idx: SearchWriter,
        cfg: Arc<Config>,
        hub: Hub,
        tx: Sender<Cmd>,
        data_dir: &Path,
    ) -> Self {
        Self {
            conn,
            idx,
            cfg,
            hub,
            tx,
            roots: HashMap::new(),
            watchers: HashMap::new(),
            data_dir: data_dir.to_string_lossy().to_string(),
            affected: HashSet::new(),
        }
    }

    /// Include filter of a root (see `Config::includes_for`); `None` = everything allowed.
    pub(crate) fn root_includes(&self, root_id: i64) -> Option<Vec<String>> {
        let root = self.roots.get(&root_id)?;
        self.cfg.includes_for(&root.path)
    }

    pub fn remove_subtree(&mut self, id: i64, path: &str) -> Result<()> {
        for sid in db::subtree_ids(&self.conn, id, path)? {
            self.idx.delete(sid);
        }
        db::delete_subtree(&self.conn, id, path)
    }

    // ---------------- roots ----------------

    fn start_root(&mut self, root_id: i64, scan: bool) -> Result<()> {
        let Some(root) = db::roots(&self.conn)?.into_iter().find(|r| r.id == root_id) else {
            return Ok(());
        };
        let path = Path::new(&root.path);
        if !path.is_dir() {
            tracing::warn!("root {} is not reachable; keeping its last known state", root.path);
            if let Some(eid) = root.entry_id {
                self.roots.insert(root_id, RootInfo { id: root_id, path: root.path.clone(), entry_id: eid });
            }
            return Ok(());
        }
        let entry_id = match db::get_by_path(&self.conn, &root.path)? {
            Some(e) => e.id,
            None => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| root.path.trim_end_matches('\\').to_string());
                let md = std::fs::metadata(path)?;
                let id = db::insert(
                    &self.conn,
                    &NewEntry {
                        root_id,
                        parent_id: None,
                        name: &name,
                        is_dir: true,
                        size: 0,
                        mtime: mtime_ms(md.modified()),
                        path: &root.path,
                    },
                )?;
                if let Some(e) = db::get(&self.conn, id)? {
                    self.idx.add_new(&e)?;
                }
                id
            }
        };
        db::set_root_entry(&self.conn, root_id, entry_id)?;
        self.roots.insert(root_id, RootInfo { id: root_id, path: root.path.clone(), entry_id });
        self.hub.send(EngineEvent::RootsChanged);

        // Watch first (when enabled) so nothing that happens during the scan is missed.
        if self.hub.watching() {
            self.ensure_watcher(root_id, &root.path);
        }
        if scan {
            return self.scan_root(root_id);
        }
        // No automatic scan: publish the cached item count so the UI can show it.
        let total = db::count_root_entries(&self.conn, root_id)?;
        self.hub.scan_progress(root_id, false, total);
        Ok(())
    }

    /// Start watching a root unless it is watched already.
    fn ensure_watcher(&mut self, root_id: i64, path: &str) {
        if self.watchers.contains_key(&root_id) {
            return;
        }
        let tx = self.tx.clone();
        match Watcher::start(Path::new(path), move |changes| tx.send(Cmd::Fs(root_id, changes)).is_ok()) {
            Ok(w) => {
                self.watchers.insert(root_id, w);
            }
            Err(e) => tracing::warn!("cannot watch {path}: {e}"),
        }
    }

    /// Live watching on or off for every started root. Changes made while it was off
    /// are not caught up: that takes a Rescan.
    fn set_watch(&mut self, on: bool) -> Result<()> {
        self.hub.watching.store(on, std::sync::atomic::Ordering::Relaxed);
        db::set_setting(&self.conn, WATCH_KEY, if on { "1" } else { "0" })?;
        if on {
            let roots: Vec<(i64, String)> = self.roots.values().map(|r| (r.id, r.path.clone())).collect();
            for (id, path) in roots {
                if Path::new(&path).is_dir() {
                    self.ensure_watcher(id, &path);
                }
            }
        } else {
            self.watchers.clear();
        }
        tracing::info!("live watching {}", if on { "on" } else { "off" });
        self.hub.send(EngineEvent::RootsChanged);
        Ok(())
    }

    fn scan_root(&mut self, root_id: i64) -> Result<()> {
        let Some(root) = self.roots.get(&root_id).cloned() else { return Ok(()) };
        if !Path::new(&root.path).is_dir() {
            return Ok(());
        }
        let started = Instant::now();
        tracing::info!("scanning {}", root.path);
        self.hub.scan_progress(root_id, true, 0);
        let threads = self.cfg.scan_threads;
        let res = scanner::scan_tree(self, root_id, root.entry_id, &root.path, threads, |ctx, dirs| {
            ctx.hub.scan_progress(root_id, true, dirs)
        });
        self.rollback_if_open();
        let stats = res?;
        db::set_root_scanned(&self.conn, root_id, now_ms())?;
        self.idx.commit()?;
        let total = db::count_root_entries(&self.conn, root_id)?;
        tracing::info!(
            "scanned {} in {:.1?}: {} dirs, {} changes, {} entries",
            root.path,
            started.elapsed(),
            stats.dirs,
            stats.changes,
            total
        );
        self.hub.scan_progress(root_id, false, total);
        Ok(())
    }

    fn remove_root(&mut self, root_id: i64) -> Result<()> {
        self.watchers.remove(&root_id);
        self.roots.remove(&root_id);
        self.idx.delete_root(root_id);
        db::delete_root(&self.conn, root_id)?;
        self.idx.commit()?;
        self.hub.scans.lock().remove(&root_id);
        self.hub.send(EngineEvent::RootsChanged);
        Ok(())
    }

    fn rebuild_index(&mut self) -> Result<()> {
        let started = Instant::now();
        self.idx.clear()?;
        let mut n = 0u64;
        let idx = &mut self.idx;
        db::for_each_entry(&self.conn, |e| {
            n += 1;
            idx.add_new(e)
        })?;
        self.idx.commit()?;
        tracing::info!("search index rebuilt with {n} entries in {:.1?}", started.elapsed());
        Ok(())
    }

    fn apply_filter(&mut self, signature: &str, mark_stale: bool) -> Result<()> {
        let started = Instant::now();
        let mut total_removed = 0u64;
        for r in db::roots(&self.conn)? {
            let Some(entry_id) = r.entry_id else { continue };
            let root = RootInfo { id: r.id, path: r.path.clone(), entry_id };
            let before = db::count_root_entries(&self.conn, root.id)?;
            // Collect first (only the tops of disallowed subtrees), then delete.
            let mut doomed: Vec<(i64, String, Option<i64>)> = Vec::new();
            let mut last_dir: Option<String> = None;
            db::for_each_root_entry(&self.conn, root.id, |e| {
                if e.id == root.entry_id {
                    return Ok(());
                }
                if let Some(d) = &last_dir {
                    if path_is_within(&e.path, d) {
                        return Ok(()); // inside a subtree that is removed anyway
                    }
                }
                let bad = self.is_excluded(&root, Path::new(&e.path))
                    || (!e.is_dir && !self.cfg.file_allowed(&e.name));
                if bad {
                    if e.is_dir {
                        last_dir = Some(e.path.clone());
                    }
                    doomed.push((e.id, e.path.clone(), e.parent_id));
                }
                Ok(())
            })?;
            if !doomed.is_empty() {
                self.conn.execute_batch("BEGIN")?;
                for (id, path, parent) in &doomed {
                    self.remove_subtree(*id, path)?;
                    if let Some(p) = parent {
                        self.affected.insert(*p);
                    }
                }
                self.conn.execute_batch("COMMIT")?;
                self.idx.commit()?;
            }
            let after = db::count_root_entries(&self.conn, root.id)?;
            total_removed += before - after.min(before);
            tracing::info!("filter applied to {}: removed {} entries, {after} left", root.path, before - after.min(before));
            self.hub.scan_progress(root.id, false, after);
            if mark_stale {
                self.hub.mark_stale(root.id);
            }
        }
        db::set_setting(&self.conn, FILTER_KEY, signature)?;
        if !self.affected.is_empty() {
            let ids: Vec<i64> = self.affected.drain().collect();
            self.hub.send(EngineEvent::DirChanged { ids });
        }
        self.hub.send(EngineEvent::RootsChanged);
        tracing::info!("index filter updated in {:.1?}: {total_removed} entries removed", started.elapsed());
        if mark_stale {
            tracing::warn!("filter changed; rescan to pick up newly included files and folders");
        }
        Ok(())
    }

    fn rollback_if_open(&self) {
        if !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }

    // ---------------- live changes ----------------

    fn is_excluded(&self, root: &RootInfo, p: &Path) -> bool {
        let s = p.to_string_lossy();
        if path_is_within(&s, &self.data_dir) {
            return true;
        }
        if let Some(incs) = self.cfg.includes_for(&root.path) {
            // The root folder itself always stays (it is the root tile).
            if !s.eq_ignore_ascii_case(&root.path) && !path_allowed(&incs, &s) {
                return true;
            }
        }
        let rel = s.get(root.path.len()..).unwrap_or("");
        rel.split(['\\', '/'])
            .filter(|c| !c.is_empty())
            .any(|c| self.cfg.is_excluded_name(c))
    }

    fn apply_changes(&mut self, batches: Vec<(i64, Vec<FsChange>)>) {
        let mut by_root: HashMap<i64, Vec<FsChange>> = HashMap::new();
        for (r, ch) in batches {
            by_root.entry(r).or_default().extend(ch);
        }
        // Scans only run when the user asks: lost changes just mark the root stale.
        let mut stale = Vec::new();
        for (root_id, changes) in by_root {
            let Some(root) = self.roots.get(&root_id).cloned() else { continue };
            if changes.iter().any(|c| matches!(c, FsChange::Overflow)) {
                tracing::warn!("watcher overflow on {}; changes were lost, rescan needed", root.path);
                stale.push(root_id);
                continue;
            }
            if let Err(e) = self.conn.execute_batch("BEGIN") {
                tracing::error!("begin failed: {e}");
                continue;
            }
            match self.apply_root_changes(&root, changes) {
                Ok(()) => {
                    if let Err(e) = self.conn.execute_batch("COMMIT") {
                        tracing::error!("commit failed: {e}");
                        self.rollback_if_open();
                    }
                }
                Err(e) => {
                    tracing::warn!("applying changes to {} failed ({e:#}); rescan needed", root.path);
                    self.rollback_if_open();
                    stale.push(root_id);
                }
            }
        }
        if let Err(e) = self.idx.commit() {
            tracing::error!("index commit failed: {e}");
        }
        if !self.affected.is_empty() {
            let ids: Vec<i64> = self.affected.drain().collect();
            self.hub.send(EngineEvent::DirChanged { ids });
        }
        for r in stale {
            self.hub.mark_stale(r);
        }
    }

    fn apply_root_changes(&mut self, root: &RootInfo, changes: Vec<FsChange>) -> Result<()> {
        let mut paths: BTreeSet<String> = BTreeSet::new();
        let add = |paths: &mut BTreeSet<String>, p: &Path| {
            if let Some(s) = p.to_str() {
                paths.insert(s.to_string());
            }
        };
        for ch in changes {
            match ch {
                FsChange::Renamed(from, to) => {
                    let (fx, tx) = (self.is_excluded(root, &from), self.is_excluded(root, &to));
                    if !fx && !tx && self.try_rename(root, &from, &to)? {
                        continue;
                    }
                    if !fx {
                        add(&mut paths, &from);
                    }
                    if !tx {
                        add(&mut paths, &to);
                    }
                }
                FsChange::Added(p) | FsChange::Removed(p) | FsChange::Modified(p) => {
                    if !self.is_excluded(root, &p) {
                        add(&mut paths, &p);
                    }
                }
                FsChange::Overflow => {}
            }
        }
        // Sorted order handles parents before their children.
        for p in paths {
            self.reconcile_path(root, &p)?;
        }
        Ok(())
    }

    /// Move an existing entry (and its subtree) without rescanning it.
    fn try_rename(&mut self, root: &RootInfo, from: &Path, to: &Path) -> Result<bool> {
        let (Some(from_s), Some(to_s)) = (from.to_str(), to.to_str()) else { return Ok(false) };
        let Some(e) = db::get_by_path(&self.conn, from_s)? else { return Ok(false) };
        if e.id == root.entry_id {
            return Ok(false);
        }
        let Ok(md) = std::fs::symlink_metadata(to) else { return Ok(false) };
        if md.is_dir() != e.is_dir || md.file_type().is_symlink() {
            return Ok(false);
        }
        let Some(parent_s) = to.parent().and_then(|p| p.to_str()) else { return Ok(false) };
        let Some(parent) = db::get_by_path(&self.conn, parent_s)?.filter(|p| p.is_dir) else {
            return Ok(false);
        };
        let Some(name) = to.file_name().and_then(|n| n.to_str()) else { return Ok(false) };
        if let Some(existing) = db::get_by_path(&self.conn, to_s)? {
            if existing.id != e.id {
                self.remove_subtree(existing.id, &existing.path)?;
            }
        }
        db::move_entry(&self.conn, &e, parent.id, name, to_s)?;
        if let Some(moved) = db::get(&self.conn, e.id)? {
            self.idx.upsert(&moved)?;
        }
        if let Some(old_parent) = e.parent_id {
            self.affected.insert(old_parent);
        }
        self.affected.insert(parent.id);
        self.reconcile_path(root, to_s)?;
        Ok(true)
    }

    /// Make the database agree with the disk for one path.
    fn reconcile_path(&mut self, root: &RootInfo, p: &str) -> Result<()> {
        let path = Path::new(p);
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(old) = db::get_by_path(&self.conn, p)? {
                    if old.id != root.entry_id {
                        if let Some(pid) = old.parent_id {
                            self.affected.insert(pid);
                        }
                        self.remove_subtree(old.id, &old.path)?;
                    }
                }
                Ok(())
            }
            Err(_) => Ok(()), // locked / access denied: keep what we have
            Ok(md) if md.file_type().is_symlink() => Ok(()),
            Ok(md) => {
                if p.eq_ignore_ascii_case(&root.path) {
                    return Ok(());
                }
                let name = path.file_name().and_then(|n| n.to_str()).context("bad name")?;
                let is_dir = md.is_dir();
                if !is_dir && !self.cfg.file_allowed(name) {
                    // Filtered out by the media filter: make sure it is not indexed.
                    if let Some(old) = db::get_by_path(&self.conn, p)? {
                        if let Some(pid) = old.parent_id {
                            self.affected.insert(pid);
                        }
                        self.remove_subtree(old.id, &old.path)?;
                    }
                    return Ok(());
                }
                let Some(parent_s) = path.parent().and_then(|x| x.to_str()) else { return Ok(()) };
                let Some(parent_id) = self.ensure_dir(root, parent_s)? else { return Ok(()) };
                let size = if is_dir { 0 } else { md.len() as i64 };
                let mtime = mtime_ms(md.modified());
                match db::get_by_path(&self.conn, p)? {
                    Some(old) if old.is_dir == is_dir => {
                        if old.name != name || old.size != size || old.mtime != mtime {
                            db::update_meta(&self.conn, old.id, name, size, mtime)?;
                            if old.name != name {
                                if let Some(e) = db::get(&self.conn, old.id)? {
                                    self.idx.upsert(&e)?;
                                }
                            }
                            self.affected.insert(parent_id);
                        }
                    }
                    other => {
                        if let Some(old) = other {
                            self.remove_subtree(old.id, &old.path)?;
                        }
                        let id = db::insert(
                            &self.conn,
                            &NewEntry {
                                root_id: root.id,
                                parent_id: Some(parent_id),
                                name,
                                is_dir,
                                size,
                                mtime,
                                path: p,
                            },
                        )?;
                        let entry = Entry {
                            id,
                            root_id: root.id,
                            parent_id: Some(parent_id),
                            name: name.to_string(),
                            is_dir,
                            ext: db::ext_of(name, is_dir),
                            size,
                            mtime,
                            path: p.to_string(),
                        };
                        self.idx.add_new(&entry)?;
                        self.affected.insert(parent_id);
                        if is_dir {
                            // A folder moved or copied in: pick up its contents.
                            scanner::scan_tree(self, entry.root_id, id, p, 1, |_, _| {})?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    /// Id of the directory at `dir`, creating it (and missing ancestors) when needed.
    fn ensure_dir(&mut self, root: &RootInfo, dir: &str) -> Result<Option<i64>> {
        if !path_is_within(dir, &root.path) {
            return Ok(None);
        }
        if let Some(e) = db::get_by_path(&self.conn, dir)? {
            return Ok(e.is_dir.then_some(e.id));
        }
        if dir.eq_ignore_ascii_case(&root.path) {
            return Ok(Some(root.entry_id));
        }
        self.reconcile_path(root, dir)?;
        Ok(db::get_by_path(&self.conn, dir)?.filter(|e| e.is_dir).map(|e| e.id))
    }
}

pub fn now_ms() -> i64 {
    mtime_ms(Ok(std::time::SystemTime::now()))
}

/// Main loop of the sync thread.
pub fn run(mut ctx: Ctx, rx: Receiver<Cmd>) {
    let mut pending: Vec<(i64, Vec<FsChange>)> = Vec::new();
    let mut first: Option<Instant> = None;
    let mut last = Instant::now();

    loop {
        let timeout = if let Some(f) = first {
            let due = (last + DEBOUNCE).min(f + MAX_DELAY);
            Some(due.saturating_duration_since(Instant::now()))
        } else if ctx.idx.is_dirty() {
            Some(Duration::from_millis(500))
        } else {
            None
        };
        let msg = match timeout {
            Some(t) => rx.recv_timeout(t),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };

        let mut stop = false;
        match msg {
            Ok(Cmd::Fs(root, changes)) => {
                pending.push((root, changes));
                first.get_or_insert_with(Instant::now);
                last = Instant::now();
            }
            Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => stop = true,
            Err(RecvTimeoutError::Timeout) => {}
            Ok(cmd) => {
                // Keep ordering: apply queued changes before structural commands.
                if !pending.is_empty() {
                    ctx.apply_changes(std::mem::take(&mut pending));
                    first = None;
                }
                let r = match cmd {
                    Cmd::StartRoot { id, scan } => ctx.start_root(id, scan),
                    Cmd::Rescan(id) => ctx.scan_root(id),
                    Cmd::RemoveRoot(id) => ctx.remove_root(id),
                    Cmd::RebuildIndex => ctx.rebuild_index(),
                    Cmd::ApplyFilter { signature, mark_stale } => ctx.apply_filter(&signature, mark_stale),
                    Cmd::SetWatch(on) => ctx.set_watch(on),
                    Cmd::Fs(..) | Cmd::Shutdown => Ok(()),
                };
                if let Err(e) = r {
                    tracing::error!("sync command failed: {e:#}");
                    ctx.rollback_if_open();
                }
            }
        }

        if let Some(f) = first {
            let now = Instant::now();
            if stop || now >= last + DEBOUNCE || now >= f + MAX_DELAY {
                ctx.apply_changes(std::mem::take(&mut pending));
                first = None;
            }
        }
        if let Err(e) = ctx.idx.maybe_commit(1, Duration::from_millis(500)) {
            tracing::error!("index commit failed: {e}");
        }
        if stop {
            let _ = ctx.idx.commit();
            ctx.watchers.clear();
            tracing::info!("sync thread stopped");
            return;
        }
    }
}
