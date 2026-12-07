mod api;
mod auth;
mod config;
mod db;
mod events;
mod monitor;
mod props;
mod scanner;
mod search;
mod sync;
mod text;
mod thumbs;
mod watcher;

use anyhow::{Context, Result};
use config::{normalize_path, path_is_within, Config};
use std::sync::Arc;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "private_explorer=info,tower_http=warn".into()),
        )
        .init();

    let cfg = Arc::new(Config::load()?);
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
        db::delete_setting(&conn, auth::PASSWORD_KEY)?;
        tracing::warn!("UI password cleared; the next visit asks for a new one");
    }
    let search_index = Arc::new(search::open(&data_dir.join("index"))?);
    let needs_rebuild =
        search_index.fresh || search_index.num_docs() != db::count_entries(&conn)?;
    let writer = search_index.writer()?;

    // --- sync thread ---
    let hub = events::Hub::new();
    let (tx, rx) = crossbeam_channel::unbounded();
    let roots = db::roots(&conn)?;
    // Was the cache built with a different include/exclude/media filter? Then prune it
    // (after the roots start) instead of serving entries the config no longer allows.
    let signature = cfg.filter_signature();
    let old_signature = db::get_setting(&conn, sync::FILTER_KEY)?;
    let filter_changed = old_signature.as_deref() != Some(signature.as_str());
    let ctx =sync::Ctx::new(conn, writer, cfg.clone(), hub.clone(), tx.clone(), &data_dir);
    let sync_thread = std::thread::Builder::new()
        .name("sync".into())
        .spawn(move || sync::run(ctx, rx))?;
    if needs_rebuild {
        tx.send(sync::Cmd::RebuildIndex)?;
    }
    // Roots are served from the cache; scans run only on request (or with scan_on_startup).
    for r in roots {
        tx.send(sync::Cmd::StartRoot { id: r.id, scan: cfg.scan_on_startup })?;
    }
    if filter_changed {
        tracing::info!("index filter changed since the last run; pruning the cached index");
        // A filter that was set before may have been widened: that needs a rescan.
        let mark_stale = old_signature.is_some() && !cfg.scan_on_startup;
        tx.send(sync::Cmd::ApplyFilter { signature, mark_stale })?;
    }

    // --- http ---
    let thumbs = thumbs::Thumbs::start(data_dir.join("thumbs"), cfg.thumb_workers, cfg.thumb_cache_mb)?;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let state = api::AppState {
        db: db::ReadPool::new(&db_path),
        search: search_index,
        thumbs,
        monitor: monitor::Monitor::start(hub.clone()),
        hub,
        sync: tx.clone(),
        cfg: cfg.clone(),
        auth: auth::Auth::default(),
        shutdown: stop_rx,
    };
    let listener = tokio::net::TcpListener::bind(&cfg.bind)
        .await
        .with_context(|| format!("binding {}", cfg.bind))?;
    let url = format!("http://{}", cfg.bind);
    tracing::info!("Private Explorer running at {url}");
    if cfg.open_browser {
        let _ = std::process::Command::new("cmd").args(["/C", "start", "", &url]).spawn();
    }

    axum::serve(listener, api::router(state))
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutting down");
            let _ = stop_tx.send(true);
        })
        .await?;

    let _ = tx.send(sync::Cmd::Shutdown);
    let _ = tokio::task::spawn_blocking(move || sync_thread.join()).await;
    Ok(())
}
