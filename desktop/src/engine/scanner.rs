//! Directory tree reconciliation.
//!
//! I/O workers only list directories (on Windows `read_dir` returns size and mtime for
//! free, so no per-file `stat`). The calling thread owns the database: for each listed
//! directory it diffs the listing against the stored children, writes only what changed,
//! and queues subdirectories. Children missing from a listing are deleted with their
//! subtree, so a scan is a complete mark-and-sweep without holding the tree in memory.

use crate::engine::config::{file_allowed, path_allowed};
use crate::engine::db::{self, NewEntry};
use crate::engine::sync::Ctx;
use anyhow::Result;
use crossbeam_channel::{bounded, unbounded};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Listed {
    pub name: String,
    pub is_dir: bool,
    pub size: i64,
    pub mtime: i64,
}

pub fn mtime_ms(t: std::io::Result<SystemTime>) -> i64 {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Lower the current thread's CPU and I/O priority (Windows background mode).
pub fn background_priority() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

/// `exclude` skips names everywhere; `keep_file` is the media filter for non-directories.
fn list_dir(
    path: &PathBuf,
    exclude: &dyn Fn(&str) -> bool,
    keep_file: &dyn Fn(&str) -> bool,
) -> std::io::Result<Vec<Listed>> {
    let mut out = Vec::new();
    for de in std::fs::read_dir(path)? {
        let Ok(de) = de else { continue };
        let Ok(name) = de.file_name().into_string() else { continue };
        if exclude(&name) {
            continue;
        }
        let Ok(ft) = de.file_type() else { continue };
        // Skip symlinks and junctions: avoids cycles and double counting.
        if ft.is_symlink() {
            continue;
        }
        let is_dir = ft.is_dir();
        if !is_dir && !keep_file(&name) {
            continue;
        }
        let md = de.metadata().ok();
        out.push(Listed {
            name,
            is_dir,
            size: if is_dir { 0 } else { md.as_ref().map(|m| m.len() as i64).unwrap_or(0) },
            mtime: md.map(|m| mtime_ms(m.modified())).unwrap_or(0),
        });
    }
    Ok(out)
}

pub struct ScanStats {
    pub dirs: u64,
    pub changes: u64,
}

/// Reconcile the subtree rooted at directory entry `dir_id` (`dir_path`) with the disk.
/// `progress` is called periodically with the number of directories processed.
pub fn scan_tree(
    ctx: &mut Ctx,
    root_id: i64,
    dir_id: i64,
    dir_path: &str,
    threads: usize,
    mut progress: impl FnMut(&mut Ctx, u64),
) -> Result<ScanStats> {
    let (work_tx, work_rx) = unbounded::<(i64, PathBuf)>();
    let (res_tx, res_rx) = bounded::<(i64, PathBuf, std::io::Result<Vec<Listed>>)>(64);
    let excludes: Vec<String> = ctx.cfg.exclude.clone();
    // Media filter: disallowed files are dropped by the workers, so they are never inserted,
    // and the sweep below deletes any that an earlier, unfiltered scan stored.
    let media_only = ctx.cfg.media_only;
    let media_exts: Vec<String> = ctx.cfg.media_extensions.clone();
    // Include filter: children outside it are skipped here, so the sweep below removes
    // anything indexed before the include setting changed.
    let includes = ctx.root_includes(root_id);

    let mut workers = Vec::new();
    for _ in 0..threads.max(1) {
        let work_rx = work_rx.clone();
        let res_tx = res_tx.clone();
        let excludes = excludes.clone();
        let media_exts = media_exts.clone();
        workers.push(std::thread::spawn(move || {
            background_priority();
            let ex = |n: &str| excludes.iter().any(|e| e.eq_ignore_ascii_case(n));
            let keep = |n: &str| file_allowed(media_only, &media_exts, n);
            while let Ok((id, path)) = work_rx.recv() {
                let r = list_dir(&path, &ex, &keep);
                if res_tx.send((id, path, r)).is_err() {
                    break;
                }
            }
        }));
    }
    drop(res_tx);
    drop(work_rx);

    work_tx.send((dir_id, PathBuf::from(dir_path)))?;
    let mut pending: u64 = 1;
    let mut stats = ScanStats { dirs: 0, changes: 0 };
    let mut tx_changes = 0u64;
    let mut last_progress = Instant::now();
    let mut in_tx = false;
    // When called inside a caller's transaction (live changes), don't manage our own.
    let manage_tx = ctx.conn.is_autocommit();

    while pending > 0 {
        // Commit while idle so readers see progress and the WAL stays small.
        let msg = match res_rx.try_recv() {
            Ok(m) => m,
            Err(_) => {
                if in_tx && manage_tx {
                    ctx.conn.execute_batch("COMMIT")?;
                    in_tx = false;
                    tx_changes = 0;
                }
                match res_rx.recv() {
                    Ok(m) => m,
                    Err(_) => break,
                }
            }
        };
        pending -= 1;
        stats.dirs += 1;
        let (parent_id, parent_path, listing) = msg;
        let listing = match listing {
            Ok(l) => l,
            Err(e) => {
                // Access denied etc.: keep what we know about this directory.
                tracing::debug!("cannot list {}: {e}", parent_path.display());
                continue;
            }
        };
        if !in_tx && manage_tx {
            ctx.conn.execute_batch("BEGIN")?;
            in_tx = true;
        }

        let mut existing: HashMap<String, db::Child> = db::children(&ctx.conn, parent_id)?
            .into_iter()
            .map(|c| (c.name.to_lowercase(), c))
            .collect();

        for item in listing {
            let child_path = parent_path.join(&item.name);
            let Some(child_path_s) = child_path.to_str().map(str::to_string) else { continue };
            if let Some(incs) = &includes {
                if !path_allowed(incs, &child_path_s) {
                    continue;
                }
            }
            let child_id = match existing.remove(&item.name.to_lowercase()) {
                Some(old) if old.is_dir == item.is_dir => {
                    if old.name != item.name || old.size != item.size || old.mtime != item.mtime {
                        db::update_meta(&ctx.conn, old.id, &item.name, item.size, item.mtime)?;
                        if old.name != item.name {
                            if let Some(e) = db::get(&ctx.conn, old.id)? {
                                ctx.idx.upsert(&e)?;
                            }
                        }
                        stats.changes += 1;
                        tx_changes += 1;
                    }
                    old.id
                }
                other => {
                    if let Some(old) = other {
                        // File became a directory or vice versa.
                        ctx.remove_subtree(old.id, &child_path_s)?;
                    }
                    let id = db::insert(
                        &ctx.conn,
                        &NewEntry {
                            root_id,
                            parent_id: Some(parent_id),
                            name: &item.name,
                            is_dir: item.is_dir,
                            size: item.size,
                            mtime: item.mtime,
                            path: &child_path_s,
                        },
                    )?;
                    let e = db::Entry {
                        id,
                        root_id,
                        parent_id: Some(parent_id),
                        name: item.name.clone(),
                        is_dir: item.is_dir,
                        ext: db::ext_of(&item.name, item.is_dir),
                        size: item.size,
                        mtime: item.mtime,
                        path: child_path_s.clone(),
                    };
                    ctx.idx.add_new(&e)?;
                    stats.changes += 1;
                    tx_changes += 1;
                    id
                }
            };
            if item.is_dir {
                pending += 1;
                work_tx.send((child_id, child_path))?;
            }
        }

        // Whatever is left no longer exists on disk.
        for (_, gone) in existing {
            let p = parent_path.join(&gone.name);
            ctx.remove_subtree(gone.id, &p.to_string_lossy())?;
            stats.changes += 1;
            tx_changes += 1;
        }

        if manage_tx && tx_changes >= 10_000 {
            ctx.conn.execute_batch("COMMIT")?;
            in_tx = false;
            tx_changes = 0;
        }
        ctx.idx.maybe_commit(50_000, Duration::from_secs(10))?;
        if last_progress.elapsed() >= Duration::from_millis(750) {
            last_progress = Instant::now();
            progress(ctx, stats.dirs);
        }
    }
    if in_tx {
        ctx.conn.execute_batch("COMMIT")?;
    }
    drop(work_tx);
    for w in workers {
        let _ = w.join();
    }
    Ok(stats)
}
