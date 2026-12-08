//! The engine's facade: every operation the UI needs, as plain Rust calls.
//!
//! [`Core::start`] opens storage, seeds roots and starts the sync thread, thumbnail
//! workers and the resource monitor.
//!
//! Most methods block on SQLite or Tantivy work: the UI runs them through `spawn_blocking`
//! (`bridge.rs`). [`Core::start`] must run inside a Tokio runtime (the monitor spawns a
//! task on it), and [`Core::thumb`] is async.

use crate::engine::config::{normalize_path, path_is_within, Config};
use crate::engine::db::{self, ReadPool};
use crate::engine::events::{Hub, EngineEvent};
use crate::engine::monitor::{Monitor, Snapshot};
use crate::engine::props::MediaProps;
use crate::engine::search::{self, SearchIndex};
use crate::engine::sync::{self, Cmd};
use crate::engine::text;
use crate::engine::thumbs::{Thumbs, SIZES};
use anyhow::{anyhow, bail, Context, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use rand_core::OsRng;
use std::sync::Arc;
use std::time::Instant;

pub use crate::engine::db::{Child, Entry, Root};

/// Settings key of the UI password (argon2 PHC string).
pub const PASSWORD_KEY: &str = "password_hash";
/// Shortest accepted UI password, in characters.
pub const MIN_PASSWORD_LEN: usize = 4;

/// An index root with its live scan state.
#[derive(Debug, Clone)]
pub struct RootInfo {
    pub id: i64,
    pub path: String,
    pub entry_id: Option<i64>,
    pub last_scan: Option<i64>,
    pub scanning: bool,
    pub count: u64,
    pub online: bool,
    /// Live changes were lost; a manual rescan is needed.
    pub stale: bool,
}

/// An entry with its ancestors, root first (for breadcrumbs).
#[derive(Debug, Clone)]
pub struct EntryWithAncestors {
    pub entry: Entry,
    pub ancestors: Vec<Entry>,
}

/// Status-bar details: recursive totals for a folder, media properties for a file.
#[derive(Debug, Clone)]
pub struct EntryInfo {
    pub id: i64,
    pub is_dir: bool,
    pub size: i64,
    pub mtime: i64,
    pub files: Option<u64>,
    pub dirs: Option<u64>,
    pub media: MediaProps,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub entry: Entry,
    pub parent_path: String,
    /// Highlighted code-point ranges of `entry.name`.
    pub hl: Vec<[usize; 2]>,
}

#[derive(Debug, Clone)]
pub struct SearchOut {
    pub took_ms: f64,
    pub total: usize,
    pub hits: Vec<SearchHit>,
}

/// Why a password operation was refused.
#[derive(Debug)]
pub enum AuthError {
    TooShort,
    /// `setup` when a password exists already.
    AlreadySet,
    /// `verify` / `change` before any password was set.
    NotSet,
    /// Wrong password (or wrong current password on change).
    Wrong,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for AuthError {
    fn from(e: anyhow::Error) -> Self {
        AuthError::Other(e)
    }
}

/// Handle to the running indexing core. Cheap to clone.
#[derive(Clone)]
pub struct Core {
    pub(crate) db: ReadPool,
    pub(crate) search: Arc<SearchIndex>,
    pub(crate) thumbs: Thumbs,
    pub(crate) hub: Hub,
    pub(crate) monitor: Monitor,
    pub(crate) sync: Sender<Cmd>,
    pub(crate) cfg: Arc<Config>,
    sync_thread: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
}

impl Core {
    /// Open storage and start the background threads. Must run inside a Tokio runtime.
    pub fn start(cfg: Arc<Config>) -> Result<Core> {
        let data_dir = cfg.data_dir();
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating data dir {}", data_dir.display()))?;
        tracing::info!("data dir: {}", data_dir.display());

        // --- storage ---
        let db_path = data_dir.join("explorer.db");
        let conn = db::open_writer(&db_path)?;
        for r in &cfg.roots {
            match normalize_path(std::path::Path::new(r)) {
                Ok(p) => {
                    let existing = db::roots(&conn)?;
                    if existing.iter().any(|e| e.path.eq_ignore_ascii_case(&p)) {
                        continue;
                    }
                    if let Some(o) = existing
                        .iter()
                        .find(|e| path_is_within(&p, &e.path) || path_is_within(&e.path, &p))
                    {
                        tracing::warn!("config root {p} overlaps {}; skipped", o.path);
                        continue;
                    }
                    db::insert_root(&conn, &p)?;
                }
                Err(e) => tracing::warn!("config root {r} skipped: {e:#}"),
            }
        }
        if !cfg.include.is_empty() {
            let roots = db::roots(&conn)?;
            for i in &cfg.include {
                if !roots.iter().any(|r| path_is_within(i, &r.path)) {
                    tracing::warn!("include {i} is not inside any root; ignored");
                }
            }
            tracing::info!("include filter active: {} folder(s)", cfg.include.len());
        }
        if cfg.reset_password {
            db::delete_setting(&conn, PASSWORD_KEY)?;
            tracing::warn!("UI password cleared; the next visit asks for a new one");
        }
        let search_index = Arc::new(search::open(&data_dir.join("index"))?);
        let needs_rebuild =
            search_index.fresh || search_index.num_docs() != db::count_entries(&conn)?;
        let writer = search_index.writer()?;

        // --- sync thread ---
        let hub = Hub::new();
        let watch = db::get_setting(&conn, sync::WATCH_KEY)?.as_deref() == Some("1");
        hub.watching.store(watch, std::sync::atomic::Ordering::Relaxed);
        tracing::info!("live watching {}", if watch { "on" } else { "off" });
        let (tx, rx) = crossbeam_channel::unbounded();
        let roots = db::roots(&conn)?;
        // Was the cache built with a different include/exclude/media filter? Then prune it
        // (after the roots start) instead of serving entries the config no longer allows.
        let signature = cfg.filter_signature();
        let old_signature = db::get_setting(&conn, sync::FILTER_KEY)?;
        let filter_changed = old_signature.as_deref() != Some(signature.as_str());
        let ctx = sync::Ctx::new(conn, writer, cfg.clone(), hub.clone(), tx.clone(), &data_dir);
        let sync_thread = std::thread::Builder::new()
            .name("sync".into())
            .spawn(move || sync::run(ctx, rx))?;
        if needs_rebuild {
            tx.send(Cmd::RebuildIndex)?;
        }
        // Roots are served from the cache; scans run only on request (or with scan_on_startup).
        for r in roots {
            tx.send(Cmd::StartRoot { id: r.id, scan: cfg.scan_on_startup })?;
        }
        if filter_changed {
            tracing::info!("index filter changed since the last run; pruning the cached index");
            // A filter that was set before may have been widened: that needs a rescan.
            let mark_stale = old_signature.is_some() && !cfg.scan_on_startup;
            tx.send(Cmd::ApplyFilter { signature, mark_stale })?;
        }

        let thumbs = Thumbs::start(data_dir.join("thumbs"), cfg.thumb_workers, cfg.thumb_cache_mb)?;
        Ok(Core {
            db: ReadPool::new(&db_path),
            search: search_index,
            thumbs,
            monitor: Monitor::start(hub.clone()),
            hub,
            sync: tx,
            cfg,
            sync_thread: Arc::new(Mutex::new(Some(sync_thread))),
        })
    }

    /// Stop the sync thread (it commits and closes the index and DB) and wait for it.
    /// Blocking; later calls do nothing.
    pub fn shutdown(&self) {
        let _ = self.sync.send(Cmd::Shutdown);
        if let Some(t) = self.sync_thread.lock().take() {
            let _ = t.join();
        }
    }

    // ---------------- live watching ----------------

    /// Whether roots are watched for live changes (non-blocking).
    pub fn watching(&self) -> bool {
        self.hub.watching()
    }

    /// Turn live watching on or off; persisted and applied by the sync thread.
    pub fn set_watch(&self, on: bool) {
        self.hub.watching.store(on, std::sync::atomic::Ordering::Relaxed);
        let _ = self.sync.send(Cmd::SetWatch(on));
    }

    // ---------------- roots ----------------

    pub fn roots(&self) -> Result<Vec<RootInfo>> {
        let roots = self.db.with(|c| db::roots(c))?;
        let scans = self.hub.scans.lock().clone();
        Ok(roots
            .into_iter()
            .map(|r| {
                let s = scans.get(&r.id).cloned().unwrap_or_default();
                RootInfo {
                    online: std::path::Path::new(&r.path).is_dir(),
                    id: r.id,
                    path: r.path,
                    entry_id: r.entry_id,
                    last_scan: r.last_scan,
                    scanning: s.scanning,
                    count: s.scanned,
                    stale: s.stale,
                }
            })
            .collect())
    }

    /// Add a folder or drive as a root and scan it right away (an explicit request).
    pub fn add_root(&self, raw: &str) -> Result<Root> {
        let raw = raw.trim().trim_matches('"').to_string();
        if raw.is_empty() {
            bail!("path is required");
        }
        let path = normalize_path(std::path::Path::new(&raw))?;
        if !std::path::Path::new(&path).is_dir() {
            bail!("not a folder");
        }
        let data_dir = self.cfg.data_dir().to_string_lossy().to_string();
        if path_is_within(&data_dir, &path) {
            tracing::info!("note: data dir {data_dir} lies inside new root; it is excluded from indexing");
        }
        let root = self.db.with(|c| {
            for r in db::roots(c)? {
                if path_is_within(&path, &r.path) || path_is_within(&r.path, &path) {
                    bail!("overlaps existing root {}", r.path);
                }
            }
            let id = db::insert_root(c, &path)?;
            Ok(db::roots(c)?.into_iter().find(|r| r.id == id).expect("just inserted"))
        })?;
        let _ = self.sync.send(Cmd::StartRoot { id: root.id, scan: true });
        self.hub.send(EngineEvent::RootsChanged);
        Ok(root)
    }

    pub fn remove_root(&self, id: i64) {
        let _ = self.sync.send(Cmd::RemoveRoot(id));
    }

    pub fn rescan_root(&self, id: i64) {
        let _ = self.sync.send(Cmd::Rescan(id));
    }

    pub fn rescan_all(&self) -> Result<()> {
        for r in self.db.with(|c| db::roots(c))? {
            let _ = self.sync.send(Cmd::Rescan(r.id));
        }
        Ok(())
    }

    // ---------------- entries ----------------

    pub fn get(&self, id: i64) -> Result<Option<Entry>> {
        self.db.with(|c| db::get(c, id))
    }

    pub fn entry(&self, id: i64) -> Result<Option<EntryWithAncestors>> {
        self.db.with(|c| {
            Ok(match db::get(c, id)? {
                Some(entry) => Some(EntryWithAncestors { ancestors: db::ancestors(c, id)?, entry }),
                None => None,
            })
        })
    }

    pub fn children(&self, id: i64) -> Result<Vec<Child>> {
        self.db.with(|c| db::children(c, id))
    }

    pub fn info(&self, id: i64) -> Result<Option<EntryInfo>> {
        let Some(e) = self.get(id)? else { return Ok(None) };
        let mut out = EntryInfo {
            id,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
            files: None,
            dirs: None,
            media: Default::default(),
        };
        if e.is_dir {
            let (files, dirs, size) = self.db.with(|c| db::subtree_stats(c, &e.path))?;
            out.files = Some(files);
            out.dirs = Some(dirs);
            out.size = size;
        } else {
            out.media = crate::engine::props::read(&e.path);
        }
        Ok(Some(out))
    }

    /// Find an indexed entry by its path (as typed in the address bar).
    pub fn lookup(&self, raw: &str) -> Result<Option<Entry>> {
        let raw = raw.trim().trim_matches('"').trim_end_matches(['\\', '/']).to_string();
        let p = normalize_path(std::path::Path::new(&raw)).unwrap_or(raw);
        self.db.with(|c| db::get_by_path(c, &p))
    }

    // ---------------- search ----------------

    pub fn search(&self, q: &str, root: Option<i64>, limit: usize) -> Result<SearchOut> {
        let started = Instant::now();
        let limit = limit.clamp(1, 500);
        let r = search::search(&self.search, q, root, limit)?;
        let ids: Vec<i64> = r.hits.iter().map(|h| h.id).collect();
        let entries = self.db.with(|c| db::get_many(c, &ids))?;
        let by_id: std::collections::HashMap<i64, Entry> =
            entries.into_iter().map(|e| (e.id, e)).collect();
        let hits = r
            .hits
            .iter()
            .filter_map(|h| {
                let e = by_id.get(&h.id)?.clone();
                let parent_path = std::path::Path::new(&e.path)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                Some(SearchHit { hl: text::highlight(&e.name, &r.tokens), parent_path, entry: e })
            })
            .collect();
        Ok(SearchOut { took_ms: started.elapsed().as_secs_f64() * 1000.0, total: r.total, hits })
    }

    // ---------------- thumbnails ----------------

    /// Lossless WebP bytes of the Shell thumbnail of a file. `px` is rounded up to one of the
    /// rendered sizes ([`SIZES`]), so the disk cache holds at most two sizes per file.
    /// Fails with the message `busy` when the render queue is full (retry later).
    /// Dropping the future cancels the job if a worker has not started it yet.
    pub async fn thumb(&self, e: &Entry, px: u32) -> Result<Vec<u8>> {
        if e.is_dir {
            return Err(anyhow!("folders have no thumbnail"));
        }
        let px = SIZES.iter().copied().find(|s| *s >= px).unwrap_or(SIZES[SIZES.len() - 1]);
        let key = Thumbs::cache_key(&e.path, e.mtime, e.size, px);
        self.thumbs.get(&e.path, &key, px).await
    }

    // ---------------- events / status ----------------

    /// Live change notifications (folder changes, scan progress, monitor samples).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<EngineEvent> {
        self.hub.tx.subscribe()
    }

    pub fn monitor(&self) -> Snapshot {
        self.monitor.snapshot()
    }

    // ---------------- password ----------------

    fn stored_hash(&self) -> Result<Option<String>> {
        self.db.with(|c| db::get_setting(c, PASSWORD_KEY))
    }

    /// A UI password has been set.
    pub fn password_configured(&self) -> Result<bool> {
        Ok(self.stored_hash()?.is_some())
    }

    /// Set the first password. Refused when one exists already.
    pub fn setup_password(&self, pw: &str) -> Result<(), AuthError> {
        if pw.chars().count() < MIN_PASSWORD_LEN {
            return Err(AuthError::TooShort);
        }
        let phc = hash_password(pw)?;
        let created = self.db.with(|c| {
            // Insert only if none exists, so a concurrent setup cannot overwrite the first.
            Ok(c.execute(
                "INSERT INTO settings(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO NOTHING",
                [PASSWORD_KEY, phc.as_str()],
            )? == 1)
        })?;
        if !created {
            return Err(AuthError::AlreadySet);
        }
        tracing::info!("UI password set");
        Ok(())
    }

    /// Check a password. Callers should delay before reporting `Wrong` (slows guessing).
    pub fn verify_password(&self, pw: &str) -> Result<(), AuthError> {
        let Some(phc) = self.stored_hash()? else { return Err(AuthError::NotSet) };
        if verify_phc(pw, &phc) {
            Ok(())
        } else {
            Err(AuthError::Wrong)
        }
    }

    pub fn change_password(&self, current: &str, new: &str) -> Result<(), AuthError> {
        if new.chars().count() < MIN_PASSWORD_LEN {
            return Err(AuthError::TooShort);
        }
        self.verify_password(current)?;
        let new_phc = hash_password(new)?;
        self.db.with(|c| db::set_setting(c, PASSWORD_KEY, &new_phc))?;
        tracing::info!("UI password changed");
        Ok(())
    }
}

fn hash_password(pw: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow!("hashing password: {e}"))
}

fn verify_phc(pw: &str, phc: &str) -> bool {
    PasswordHash::new(phc).is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}
