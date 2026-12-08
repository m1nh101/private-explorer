//! Private Explorer as a native Windows desktop app.
//!
//! The indexing engine (`engine::Core`) runs in-process and is called directly:
//! no HTTP server, no port, no WebView. The UI is egui drawn with OpenGL (eframe's glow
//! renderer); videos play through Media Foundation into a GL texture (`video`).
//!
//! Release builds are GUI-subsystem executables (no console); they log to
//! `%LOCALAPPDATA%\PrivateExplorer\logs\desktop.log`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod engine;
mod bridge;
mod format;
mod icons;
mod platform;
mod shot;
mod store;
mod theme;
mod thumbs;
mod video;
mod views;
mod widgets;

use anyhow::{anyhow, Context, Result};
use eframe::egui;
use crate::engine::config::Config;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() {
    init_logging();
    if let Err(e) = run() {
        tracing::error!("{e:#}");
        platform::error_box(&format!("Private Explorer could not start:\n\n{e:#}"));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    // A second launch brings the running window to the front and exits.
    // Debug test runs (`PE_TEST_PASSWORD`, own data_dir) may run beside the user's instance.
    let test_run = cfg!(debug_assertions) && std::env::var_os("PE_TEST_PASSWORD").is_some();
    let _instance = if test_run { None } else { platform::single_instance() };
    if !test_run && _instance.is_none() {
        tracing::info!("already running; focused the existing window");
        return Ok(());
    }

    let cfg = Arc::new(Config::load()?);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("core")
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    let core = {
        let _guard = rt.enter();
        crate::engine::Core::start(cfg)?
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(platform::TITLE)
        .with_app_id(platform::APP_ID)
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size(store::MIN_WINDOW)
        .with_icon(window_icon());
    let geom = store::WindowGeom::load();
    if let Some(g) = geom {
        viewport = viewport.with_position([g.x, g.y]).with_inner_size([g.w, g.h]).with_maximized(g.maximized);
    }
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport,
        // Geometry is kept by `store::WindowGeom` (eframe saves minimized windows as 0×0).
        persist_window: false,
        vsync: true,
        ..Default::default()
    };
    let handle = rt.handle().clone();
    let app_core = core.clone();
    let result = eframe::run_native(
        platform::TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, app_core, handle, geom)))),
    );

    // Stop the sync thread (commits and closes the index and DB), at most 10 s.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        core.shutdown();
        let _ = tx.send(());
    });
    if rx.recv_timeout(Duration::from_secs(10)).is_err() {
        tracing::warn!("shutdown timed out");
    }
    rt.shutdown_timeout(Duration::from_secs(2));
    result.map_err(|e| anyhow!("window: {e}"))
}

fn window_icon() -> egui::IconData {
    let decoded = image::load_from_memory_with_format(include_bytes!("../icons/128x128.png"), image::ImageFormat::Png)
        .map(|i| i.to_rgba8());
    match decoded {
        Ok(img) => egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() },
        Err(_) => egui::IconData::default(),
    }
}

/// Debug builds log to the console. Release builds have none, so they log to
/// `%LOCALAPPDATA%\PrivateExplorer\logs\desktop.log` (the previous run is kept as `.old`).
fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "private_explorer=info".into());
    if cfg!(debug_assertions) {
        tracing_subscriber::fmt().with_env_filter(filter).init();
        return;
    }
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("PrivateExplorer")
        .join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("desktop.log");
    let _ = std::fs::rename(&path, dir.join("desktop.log.old"));
    match std::fs::File::create(&path) {
        Ok(file) => tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .init(),
        Err(_) => tracing_subscriber::fmt().with_env_filter(filter).init(),
    }
}
