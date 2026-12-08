//! Runs [`Core`] calls off the UI thread and hands results back through a channel.
//! Each result wakes the UI (`request_repaint`). Requests that can go stale carry a
//! generation number; the UI drops results whose generation is not the current one.

use eframe::egui;
use crate::engine::{
    AuthError, Child, Core, Entry, EntryInfo, EntryWithAncestors, RootInfo, SearchOut, EngineEvent,
};
use std::sync::mpsc::{channel, Receiver, Sender};
use tokio::runtime::Handle;

pub enum AuthOp {
    Setup,
    Login,
    Change,
}

pub enum Msg {
    Roots(Vec<RootInfo>),
    Dir {
        id: i64,
        gen: u64,
        quiet: bool,
        result: Result<Option<(EntryWithAncestors, Vec<Child>)>, String>,
    },
    Info(Option<EntryInfo>),
    Search { gen: u64, result: Result<SearchOut, String> },
    Lookup(Option<Entry>),
    AddRoot(Result<(), String>),
    /// `Ok(configured)`.
    AuthStatus(Result<bool, String>),
    Auth { op: AuthOp, result: Result<(), String> },
    Event(EngineEvent),
    /// Events were missed: reload everything.
    Resync,
}

#[derive(Clone)]
pub struct Bridge {
    pub core: Core,
    pub rt: Handle,
    tx: Sender<Msg>,
    ctx: egui::Context,
}

impl Bridge {
    pub fn new(core: Core, rt: Handle, ctx: egui::Context) -> (Bridge, Receiver<Msg>) {
        let (tx, rx) = channel();
        let b = Bridge { core, rt, tx, ctx };
        b.forward_events();
        (b, rx)
    }

    /// Run blocking work on the runtime's blocking pool; its message goes to the UI.
    pub fn run(&self, f: impl FnOnce(&Core) -> Msg + Send + 'static) {
        let (core, tx, ctx) = (self.core.clone(), self.tx.clone(), self.ctx.clone());
        self.rt.spawn_blocking(move || {
            let m = f(&core);
            let _ = tx.send(m);
            ctx.request_repaint();
        });
    }

    fn forward_events(&self) {
        let (mut rx, tx, ctx) = (self.core.subscribe(), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let m = match rx.recv().await {
                    Ok(ev) => Msg::Event(ev),
                    Err(RecvError::Lagged(_)) => Msg::Resync,
                    Err(RecvError::Closed) => break,
                };
                if tx.send(m).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
    }

    // ---- typed requests ----

    pub fn load_roots(&self) {
        self.run(|c| Msg::Roots(c.roots().unwrap_or_else(|e| {
            tracing::warn!("roots: {e:#}");
            Vec::new()
        })));
    }

    pub fn load_dir(&self, id: i64, gen: u64, quiet: bool) {
        self.run(move |c| {
            let result = (|| -> anyhow::Result<_> {
                let Some(e) = c.entry(id)? else { return Ok(None) };
                Ok(Some((e, c.children(id)?)))
            })()
            .map_err(|e| format!("{e:#}"));
            Msg::Dir { id, gen, quiet, result }
        });
    }

    pub fn info(&self, id: i64) {
        self.run(move |c| Msg::Info(c.info(id).ok().flatten()));
    }

    pub fn search(&self, q: String, gen: u64) {
        self.run(move |c| Msg::Search { gen, result: c.search(&q, None, 50).map_err(|e| format!("{e:#}")) });
    }

    pub fn lookup(&self, path: String) {
        self.run(move |c| Msg::Lookup(c.lookup(&path).ok().flatten()));
    }

    pub fn add_root(&self, path: String) {
        self.run(move |c| Msg::AddRoot(c.add_root(&path).map(|_| ()).map_err(|e| format!("{e:#}"))));
    }

    pub fn remove_root(&self, id: i64) {
        self.core.remove_root(id);
    }

    pub fn rescan_root(&self, id: i64) {
        self.core.rescan_root(id);
    }

    pub fn rescan_all(&self) {
        self.run(|c| {
            let _ = c.rescan_all();
            Msg::Roots(c.roots().unwrap_or_default())
        });
    }

    pub fn auth_status(&self) {
        self.run(|c| Msg::AuthStatus(c.password_configured().map_err(|e| format!("{e:#}"))));
    }

    pub fn auth(&self, op: AuthOp, a: String, b: String) {
        self.run(move |c| {
            let r = match op {
                AuthOp::Setup => c.setup_password(&a),
                AuthOp::Login => c.verify_password(&a),
                AuthOp::Change => c.change_password(&a, &b),
            };
            if matches!(r, Err(AuthError::Wrong)) {
                // Slow down guessing.
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            let result = r.map_err(|e| match e {
                AuthError::TooShort => "Use at least 4 characters.".to_string(),
                AuthError::AlreadySet => "A password is already set.".to_string(),
                AuthError::NotSet => "No password set yet.".to_string(),
                AuthError::Wrong => match op {
                    AuthOp::Change => "The current password is wrong.".to_string(),
                    _ => "Wrong password.".to_string(),
                },
                AuthError::Other(e) => format!("{e:#}"),
            });
            Msg::Auth { op, result }
        });
    }
}
