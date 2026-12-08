//! Application state and the frame loop (routing and history, listing, selection by id, sorting, live updates, keyboard map).

use crate::bridge::{AuthOp, Bridge, Msg};
use crate::icons::Icons;
use crate::store::{Prefs, Resume, SortKey, ICON_SIZES};
use crate::thumbs::Thumbs;
use crate::views::auth::AuthState;
use crate::views::player::Player;
use crate::views::settings::SettingsState;
use crate::views::spotlight::SpotlightState;
use crate::{platform, theme};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton};
use crate::engine::{Child, Entry, EntryInfo, RootInfo, EngineEvent, Snapshot};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const PREFS_KEY: &str = "prefs";
const RESUME_KEY: &str = "videoResume";
const DEBOUNCE: Duration = Duration::from_millis(150);
const FLASH_FOR: Duration = Duration::from_millis(2500);
/// Quiet time (no listing load, thumbnail work or player) before `App::idle_trim` runs.
const IDLE_TRIM: Duration = Duration::from_secs(5);
/// Working-set growth since the last trim that makes an idle trim worthwhile.
const TRIM_GROWTH: u64 = 32 * 1024 * 1024;

/// Containers offered to the player. Media Foundation plays most of them; a file it can't
/// decode shows "can't be played" with "Open in default player".
pub const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "webm", "mkv", "mov", "ogv", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg", "mpeg", "3gp", "vob",
];

pub fn is_video(is_dir: bool, ext: &str) -> bool {
    !is_dir && VIDEO_EXTS.contains(&ext)
}

/// One tile of the grid: a root (home) or a child of the current folder.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: i64,
    pub name: String,
    pub is_dir: bool,
    pub ext: String,
    pub size: i64,
    pub mtime: i64,
    pub root: bool,
    pub offline: bool,
    pub subtitle: Option<String>,
}

impl Item {
    fn from_child(c: &Child) -> Item {
        Item {
            id: c.id,
            name: c.name.clone(),
            is_dir: c.is_dir,
            ext: c.ext.clone(),
            size: c.size,
            mtime: c.mtime,
            root: false,
            offline: false,
            subtitle: None,
        }
    }

    pub fn as_child(&self) -> Child {
        Child {
            id: self.id,
            name: self.name.clone(),
            is_dir: self.is_dir,
            ext: self.ext.clone(),
            size: self.size,
            mtime: self.mtime,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Route {
    pub id: Option<i64>,
    pub sel: Option<i64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    None,
    Spotlight,
    Settings,
    Player,
}

/// Grid scroll and layout, shared between the frame loop and `views::grid`.
#[derive(Default)]
pub struct GridState {
    pub scroll: f32,
    pub set_scroll: Option<f32>,
    pub cols: usize,
    pub page_rows: usize,
    pub ensure: Option<usize>,
    pub last_icon_size: u32,
    /// The grid has keyboard focus (shows the focus ring).
    pub focused: bool,
}

#[derive(Default)]
pub struct AddressState {
    pub editing: bool,
    pub text: String,
    pub bad: bool,
    pub focus_req: bool,
    pub pending: bool,
}

pub struct App {
    pub bridge: Bridge,
    rx: Receiver<Msg>,
    pub icons: Icons,
    pub thumbs: Thumbs,
    pub prefs: Prefs,
    pub resume: Resume,

    pub unlocked: bool,
    pub auth: AuthState,

    pub route: Route,
    back: Vec<Route>,
    fwd: Vec<Route>,
    last_route_id: Option<i64>,
    pending_select: Option<i64>,
    load_gen: u64,

    pub roots: Vec<RootInfo>,
    roots_loaded: bool,
    pub crumbs: Vec<Entry>,
    /// `(dir, children)`, used only while `dir == route.id`.
    listing: Option<(i64, Vec<Child>)>,
    pub loading: bool,
    pub error: Option<String>,

    pub items: Vec<Item>,
    pub index_by_id: HashMap<i64, usize>,
    items_dirty: bool,

    pub selected: HashSet<i64>,
    pub focus: Option<i64>,
    anchor: Option<i64>,
    pub grid: GridState,

    pub overlay: Overlay,
    pub spot: SpotlightState,
    pub settings: SettingsState,
    pub player: Option<Player>,
    /// The video engine, started when the player opens and dropped when it closes.
    pub video: Option<Result<crate::video::Engine, String>>,
    /// The GL texture video frames land in; kept (shrunk to 1×1) between player sessions.
    pub video_surface: Option<crate::video::Surface>,

    pub address: AddressState,
    pub flash: Option<(String, Instant)>,
    pub monitor: Option<Snapshot>,
    pub info: Option<EntryInfo>,
    info_key: Option<(i64, i64, i64)>,
    info_due: Option<Instant>,
    refresh_due: Option<Instant>,
    typeahead: (String, Instant),
    title: String,
    pub screenshot: crate::shot::Shot,
    /// Last normal window geometry, written to `window.json` on save.
    geom: Option<crate::store::WindowGeom>,
    saved_geom: Option<crate::store::WindowGeom>,
    /// When to trim the working set if the app stays idle (see `idle_trim`).
    trim_due: Option<Instant>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, core: crate::engine::Core, rt: tokio::runtime::Handle, geom: Option<crate::store::WindowGeom>) -> App {
        let ctx = cc.egui_ctx.clone();
        theme::install_fonts(&ctx);
        theme::install_style(&ctx);
        ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            o.theme_preference = egui::ThemePreference::System;
        });
        let prefs: Prefs = cc.storage.and_then(|s| eframe::get_value(s, PREFS_KEY)).unwrap_or_default();
        let resume: Resume = cc.storage.and_then(|s| eframe::get_value(s, RESUME_KEY)).unwrap_or_default();
        let (bridge, rx) = Bridge::new(core.clone(), rt.clone(), ctx.clone());
        bridge.auth_status();
        App {
            thumbs: Thumbs::new(core, rt, ctx),
            bridge,
            rx,
            icons: Icons::default(),
            prefs,
            resume,
            unlocked: false,
            auth: AuthState::default(),
            route: Route::default(),
            back: Vec::new(),
            fwd: Vec::new(),
            last_route_id: None,
            pending_select: None,
            load_gen: 0,
            roots: Vec::new(),
            roots_loaded: false,
            crumbs: Vec::new(),
            listing: None,
            loading: false,
            error: None,
            items: Vec::new(),
            index_by_id: HashMap::new(),
            items_dirty: true,
            selected: HashSet::new(),
            focus: None,
            anchor: None,
            grid: GridState { focused: true, ..Default::default() },
            overlay: Overlay::None,
            spot: SpotlightState::default(),
            settings: SettingsState::default(),
            player: None,
            video: None,
            video_surface: None,
            address: AddressState::default(),
            flash: None,
            monitor: None,
            info: None,
            info_key: None,
            info_due: None,
            refresh_due: None,
            typeahead: (String::new(), Instant::now()),
            title: String::new(),
            screenshot: crate::shot::Shot::from_env(),
            geom,
            saved_geom: geom,
            trim_due: None,
        }
    }

    // ---------------- unlock / lock ----------------

    pub fn on_unlocked(&mut self) {
        self.unlocked = true;
        // Startup work (GL init, index open, password hash) counts as a burst for `idle_trim`.
        self.trim_due = Some(Instant::now() + IDLE_TRIM);
        self.monitor = Some(self.bridge.core.monitor());
        self.bridge.load_roots();
        self.on_route_change();
    }

    pub fn lock(&mut self) {
        self.unlocked = false;
        self.overlay = Overlay::None;
        if let Some(p) = self.player.take() {
            p.close(&mut self.resume);
        }
        self.release_video();
        self.auth = AuthState::default();
        self.auth.mode = crate::views::auth::AuthMode::Login;
    }

    // ---------------- navigation ----------------

    /// Navigate (like setting the hash): pushes history unless `replace`.
    pub fn go(&mut self, id: Option<i64>, sel: Option<i64>, replace: bool) {
        let next = Route { id, sel };
        if next == self.route {
            // Same place: only (re)apply the selection.
            if let Some(s) = sel {
                self.select_only(s);
            }
            return;
        }
        if !replace {
            self.back.push(self.route);
            self.fwd.clear();
        }
        self.route = next;
        self.on_route_change();
    }

    pub fn history_back(&mut self) {
        if let Some(r) = self.back.pop() {
            self.fwd.push(self.route);
            self.route = r;
            self.on_route_change();
        }
    }

    pub fn history_forward(&mut self) {
        if let Some(r) = self.fwd.pop() {
            self.back.push(self.route);
            self.route = r;
            self.on_route_change();
        }
    }

    pub fn go_up(&mut self) {
        if self.route.id.is_none() {
            return;
        }
        let parent = if self.crumbs.len() > 1 { Some(self.crumbs[self.crumbs.len() - 2].id) } else { None };
        self.go(parent, None, false);
    }

    fn on_route_change(&mut self) {
        self.pending_select = self.route.sel.or(self.last_route_id);
        self.last_route_id = self.route.id;
        self.selected.clear();
        self.focus = None;
        self.anchor = None;
        self.grid.set_scroll = Some(0.0);
        self.grid.focused = true;
        self.address.editing = false;
        self.address.bad = false;
        self.load_dir();
    }

    fn load_dir(&mut self) {
        self.load_gen += 1;
        self.error = None;
        match self.route.id {
            None => {
                self.crumbs.clear();
                self.listing = None;
                self.loading = false;
                self.items_dirty = true;
                self.bridge.load_roots();
            }
            Some(id) => {
                self.loading = true;
                self.bridge.load_dir(id, self.load_gen, false);
            }
        }
    }

    pub fn refresh(&mut self) {
        self.load_dir();
        self.bridge.load_roots();
    }

    fn schedule_refresh(&mut self) {
        self.refresh_due = Some(Instant::now() + DEBOUNCE);
    }

    pub fn show_flash(&mut self, msg: &str) {
        self.flash = Some((msg.to_string(), Instant::now()));
    }

    // ---------------- items ----------------

    fn rebuild_items(&mut self) {
        self.items_dirty = false;
        self.items = match self.route.id {
            None => self
                .roots
                .iter()
                .filter_map(|r| {
                    let id = r.entry_id?;
                    let subtitle = if !r.online {
                        Some("Offline".to_string())
                    } else if r.scanning {
                        Some("Indexing…".to_string())
                    } else if r.last_scan.is_none() {
                        Some("Not scanned yet".to_string())
                    } else if r.stale {
                        Some("Needs rescan".to_string())
                    } else if r.count > 0 {
                        Some(format!("{} items", crate::format::count(r.count)))
                    } else {
                        None
                    };
                    Some(Item {
                        id,
                        name: r.path.clone(),
                        is_dir: true,
                        ext: String::new(),
                        size: 0,
                        mtime: r.last_scan.unwrap_or(0),
                        root: true,
                        offline: !r.online,
                        subtitle,
                    })
                })
                .collect(),
            Some(id) => match &self.listing {
                Some((dir, children)) if *dir == id => {
                    let mut v: Vec<Item> = children.iter().map(Item::from_child).collect();
                    sort_items(&mut v, self.prefs.sort, self.prefs.desc);
                    v
                }
                _ => Vec::new(),
            },
        };
        self.index_by_id = self.items.iter().enumerate().map(|(i, it)| (it.id, i)).collect();

        // Apply a pending selection once the items arrive.
        let ready = match self.route.id {
            None => self.roots_loaded && !self.roots.is_empty(),
            Some(id) => matches!(&self.listing, Some((d, _)) if *d == id),
        };
        if ready {
            if let Some(want) = self.pending_select.take() {
                if self.index_by_id.contains_key(&want) {
                    self.select_only(want);
                }
            }
        }
        // Drop selected ids that vanished after a live refresh.
        let index = &self.index_by_id;
        self.selected.retain(|id| index.contains_key(id));
    }

    pub fn focus_index(&self) -> Option<usize> {
        self.focus.and_then(|id| self.index_by_id.get(&id).copied())
    }

    pub fn select_only(&mut self, id: i64) {
        self.selected.clear();
        self.selected.insert(id);
        self.focus = Some(id);
        self.anchor = Some(id);
        if let Some(&i) = self.index_by_id.get(&id) {
            self.grid.ensure = Some(i);
        }
    }

    fn select_range(&mut self, to: usize, additive: bool) {
        let a = self.anchor.and_then(|id| self.index_by_id.get(&id).copied()).unwrap_or(to);
        let (lo, hi) = if a < to { (a, to) } else { (to, a) };
        if !additive {
            self.selected.clear();
        }
        for it in &self.items[lo..=hi] {
            self.selected.insert(it.id);
        }
    }

    pub fn move_to(&mut self, i: usize, shift: bool, ctrl: bool) {
        let Some(it) = self.items.get(i) else { return };
        let id = it.id;
        self.focus = Some(id);
        if shift {
            self.select_range(i, false);
        } else if !ctrl {
            self.selected.clear();
            self.selected.insert(id);
            self.anchor = Some(id);
        }
        self.grid.ensure = Some(i);
    }

    /// Mouse down on a tile (`button`: 0 primary, 2 secondary).
    pub fn item_pressed(&mut self, i: usize, secondary: bool, m: Modifiers) {
        let id = self.items[i].id;
        self.grid.focused = true;
        self.address.editing = false;
        if secondary {
            if !self.selected.contains(&id) {
                self.selected.clear();
                self.selected.insert(id);
                self.anchor = Some(id);
            }
            self.focus = Some(id);
            return;
        }
        self.focus = Some(id);
        if m.shift {
            self.select_range(i, m.ctrl || m.command);
        } else if m.ctrl || m.command {
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
            self.anchor = Some(id);
        } else {
            if !self.selected.contains(&id) || self.selected.len() > 1 {
                self.selected.clear();
                self.selected.insert(id);
            }
            self.anchor = Some(id);
        }
    }

    pub fn background_pressed(&mut self) {
        self.grid.focused = true;
        self.address.editing = false;
        self.selected.clear();
    }

    pub fn open_index(&mut self, i: usize) {
        let Some(it) = self.items.get(i).cloned() else { return };
        if it.is_dir {
            self.go(Some(it.id), None, false);
        } else if is_video(it.is_dir, &it.ext) {
            let list: Vec<Child> =
                self.items.iter().filter(|x| is_video(x.is_dir, &x.ext)).map(Item::as_child).collect();
            self.player = Some(Player::new(list, it.id, &self.resume, self.prefs.volume));
            self.overlay = Overlay::Player;
        } else {
            self.show_flash("Only videos can be opened for now.");
        }
    }

    pub fn close_player(&mut self) {
        if let Some(p) = self.player.take() {
            self.prefs.volume = p.volume();
            let last = p.close(&mut self.resume);
            if self.index_by_id.contains_key(&last) {
                self.select_only(last);
            }
        }
        self.release_video();
        self.overlay = Overlay::None;
        self.grid.focused = true;
    }

    /// Tear the video engine down (decoder, audio output, D3D device, GL sharing state) and free the video
    /// texture's storage. Runs inside `update`, where the GL context is current.
    fn release_video(&mut self) {
        let had_engine = matches!(self.video, Some(Ok(_)));
        self.video = None;
        if let Some(s) = &mut self.video_surface {
            s.release();
        }
        if had_engine {
            crate::platform::trim_working_set_soon();
        }
    }

    pub fn pick_search(&mut self, e: &Entry) {
        self.overlay = Overlay::None;
        if e.is_dir {
            self.go(Some(e.id), None, false);
        } else if let Some(parent) = e.parent_id {
            self.go(Some(parent), Some(e.id), false);
        }
    }

    pub fn open_settings(&mut self) {
        self.settings = SettingsState::default();
        self.overlay = Overlay::Settings;
        self.bridge.load_roots();
    }

    pub fn open_spotlight(&mut self) {
        self.spot.open();
        self.overlay = Overlay::Spotlight;
    }

    pub fn set_icon_size(&mut self, s: u32) {
        self.prefs.icon_size = s;
    }

    pub fn set_sort(&mut self, sort: SortKey, desc: bool) {
        if sort != self.prefs.sort || desc != self.prefs.desc {
            self.prefs.sort = sort;
            self.prefs.desc = desc;
            self.items_dirty = true;
        }
    }

    pub fn current(&self) -> Option<&Entry> {
        self.crumbs.last()
    }

    // ---------------- messages ----------------

    fn handle_msgs(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Roots(r) => {
                    self.roots = r;
                    self.roots_loaded = true;
                    if self.route.id.is_none() {
                        self.items_dirty = true;
                    }
                }
                Msg::Dir { id, gen, quiet, result } => self.on_dir(id, gen, quiet, result),
                Msg::Info(info) => {
                    if info.as_ref().is_some_and(|i| self.info_key.is_some_and(|k| k.0 == i.id)) {
                        self.info = info;
                    }
                }
                Msg::Search { gen, result } => self.spot.on_result(gen, result),
                Msg::Lookup(e) => {
                    self.address.pending = false;
                    match e {
                        Some(e) => {
                            self.address.editing = false;
                            self.grid.focused = true;
                            if e.is_dir {
                                self.go(Some(e.id), None, false);
                            } else if let Some(parent) = e.parent_id {
                                self.go(Some(parent), Some(e.id), false);
                            }
                        }
                        None => self.address.bad = true,
                    }
                }
                Msg::AddRoot(r) => self.settings.on_add_result(r),
                Msg::AuthStatus(r) => {
                    if self.auth.on_status(r) {
                        self.on_unlocked();
                    }
                }
                Msg::Auth { op, result } => match op {
                    AuthOp::Change => self.settings.on_change_result(result),
                    _ => {
                        if self.auth.on_result(result) {
                            self.on_unlocked();
                        }
                    }
                },
                Msg::Event(ev) => self.on_event(ev),
                Msg::Resync => {
                    self.bridge.load_roots();
                    self.schedule_refresh();
                }
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn on_dir(
        &mut self,
        id: i64,
        gen: u64,
        quiet: bool,
        result: Result<Option<(crate::engine::EntryWithAncestors, Vec<Child>)>, String>,
    ) {
        if self.route.id != Some(id) || (!quiet && gen != self.load_gen) {
            return; // stale
        }
        self.loading = false;
        match result {
            Ok(Some((e, children))) => {
                let mut crumbs = e.ancestors;
                crumbs.push(e.entry);
                self.crumbs = crumbs;
                self.listing = Some((id, children));
                self.error = None;
                self.items_dirty = true;
            }
            Ok(None) if quiet => self.load_dir(),
            Ok(None) => {
                // The folder is gone: go to the deepest ancestor still known, else home.
                let parent = if self.crumbs.len() > 1 { Some(self.crumbs[self.crumbs.len() - 2].id) } else { None };
                self.go(parent, None, true);
            }
            Err(e) => {
                if !quiet {
                    self.error = Some(e);
                }
            }
        }
    }

    fn on_event(&mut self, ev: EngineEvent) {
        match ev {
            EngineEvent::DirChanged { ids } => {
                if let Some(cur) = self.route.id {
                    if ids.contains(&cur) || self.crumbs.iter().any(|c| ids.contains(&c.id)) {
                        self.schedule_refresh();
                    }
                }
            }
            EngineEvent::Scan { root_id, scanning, scanned, stale } => {
                if let Some(r) = self.roots.iter_mut().find(|r| r.id == root_id) {
                    r.scanning = scanning;
                    r.count = scanned;
                    r.stale = stale;
                }
                if self.route.id.is_none() {
                    self.items_dirty = true;
                }
                if !scanning {
                    self.bridge.load_roots();
                    self.schedule_refresh();
                }
            }
            EngineEvent::RootsChanged => self.bridge.load_roots(),
            EngineEvent::Monitor(s) => self.monitor = Some(s),
        }
    }

    // ---------------- timers ----------------

    fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some(t) = self.refresh_due {
            if now >= t {
                self.refresh_due = None;
                if let Some(id) = self.route.id {
                    self.bridge.load_dir(id, self.load_gen, true);
                }
            } else {
                ctx.request_repaint_after(t - now);
            }
        }
        if let Some((_, at)) = &self.flash {
            let left = FLASH_FOR.saturating_sub(at.elapsed());
            if left.is_zero() {
                self.flash = None;
            } else {
                ctx.request_repaint_after(left);
            }
        }

        // Details of a single selected item, 150 ms after the selection settles.
        let single = if self.selected.len() == 1 {
            let id = *self.selected.iter().next().unwrap();
            self.index_by_id.get(&id).map(|&i| {
                let it = &self.items[i];
                (it.id, it.size, it.mtime)
            })
        } else {
            None
        };
        if single != self.info_key {
            self.info_key = single;
            self.info = None;
            self.info_due = single.map(|_| now + DEBOUNCE);
        }
        if let (Some(t), Some((id, _, _))) = (self.info_due, self.info_key) {
            if now >= t {
                self.info_due = None;
                self.bridge.info(id);
            } else {
                ctx.request_repaint_after(t - now);
            }
        }
    }

    /// Pages touched by a burst of work (startup, a folder load, thumbnail renders and decodes)
    /// stay in the working set until Windows needs the memory. Once the app has been quiet for
    /// `IDLE_TRIM`, return them, as closing the player does, if the working set grew by at least
    /// `TRIM_GROWTH` since the last trim. Pages still in use fault back in.
    fn idle_trim(&mut self, ctx: &egui::Context, active: bool) {
        let now = Instant::now();
        if active {
            self.trim_due = Some(now + IDLE_TRIM);
            ctx.request_repaint_after(IDLE_TRIM);
            return;
        }
        let Some(due) = self.trim_due else { return };
        // `request_repaint_after` wakes up to a frame early.
        if now + Duration::from_millis(50) < due {
            ctx.request_repaint_after(due - now);
            return;
        }
        self.trim_due = None;
        let ws = crate::engine::process_sample().working_set;
        if ws > crate::platform::last_trim_ws().saturating_add(TRIM_GROWTH) {
            crate::platform::trim_working_set_after(Duration::ZERO);
        }
    }

    // ---------------- keyboard ----------------

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if self.overlay != Overlay::None {
            return;
        }
        let typing = ctx.wants_keyboard_input();
        let events = ctx.input(|i| i.events.clone());
        for ev in events {
            match ev {
                Event::Key { key, pressed: true, modifiers: m, .. } => {
                    if self.on_key(ctx, key, m, typing) {
                        return;
                    }
                }
                Event::Text(t) if !typing => {
                    if t == "/" {
                        continue; // handled as Key::Slash
                    }
                    for ch in t.chars() {
                        self.type_ahead(ch);
                    }
                }
                // Mouse side buttons (XBUTTON1/2). Folder browsing only: the early return above
                // keeps them away from the player and the other overlays.
                Event::PointerButton { button: PointerButton::Extra1, pressed: true, .. } => self.history_back(),
                Event::PointerButton { button: PointerButton::Extra2, pressed: true, .. } => self.history_forward(),
                Event::MouseWheel { delta, modifiers, .. } if modifiers.ctrl || modifiers.command => {
                    if delta.y != 0.0 {
                        let cur = ICON_SIZES.iter().position(|&s| s == self.prefs.icon_size).unwrap_or(1) as i32;
                        let next = (cur + if delta.y > 0.0 { 1 } else { -1 }).clamp(0, ICON_SIZES.len() as i32 - 1);
                        self.set_icon_size(ICON_SIZES[next as usize]);
                    }
                }
                _ => {}
            }
        }
    }

    /// Returns true when the rest of this frame's events must be skipped (overlay opened).
    fn on_key(&mut self, ctx: &egui::Context, key: Key, m: Modifiers, typing: bool) -> bool {
        let ctrl = m.ctrl || m.command;
        if !typing && ((key == Key::Slash && !ctrl) || (ctrl && matches!(key, Key::K | Key::F | Key::E))) {
            self.open_spotlight();
            return true;
        }
        if typing {
            return false;
        }
        if key == Key::F5 {
            self.refresh();
            return false;
        }
        if m.alt {
            match key {
                Key::ArrowLeft => self.history_back(),
                Key::ArrowRight => self.history_forward(),
                Key::ArrowUp => self.go_up(),
                _ => {}
            }
            return false;
        }
        if key == Key::Backspace {
            self.go_up();
            return false;
        }
        let n = self.items.len();
        if n == 0 {
            return false;
        }
        let i = self.focus_index();
        let cols = self.grid.cols.max(1);
        let page = cols * self.grid.page_rows.max(1);
        let next = match key {
            Key::ArrowRight => Some(i.map_or(0, |i| (i + 1).min(n - 1))),
            Key::ArrowLeft => Some(i.map_or(0, |i| i.saturating_sub(1))),
            Key::ArrowDown => Some(i.map_or(0, |i| if i + cols < n { i + cols } else { i })),
            Key::ArrowUp => Some(i.map_or(0, |i| if i >= cols { i - cols } else { i })),
            Key::Home => Some(0),
            Key::End => Some(n - 1),
            Key::PageDown => Some(i.map_or(0, |i| (i + page).min(n - 1))),
            Key::PageUp => Some(i.map_or(0, |i| i.saturating_sub(page))),
            Key::Enter => {
                if let Some(i) = i {
                    self.open_index(i);
                    ctx.request_repaint();
                    return self.overlay != Overlay::None;
                }
                None
            }
            Key::Escape => {
                self.selected.clear();
                None
            }
            Key::Space => {
                if ctrl {
                    if let Some(i) = i {
                        let id = self.items[i].id;
                        if !self.selected.remove(&id) {
                            self.selected.insert(id);
                        }
                    }
                }
                None
            }
            Key::A if ctrl => {
                self.selected = self.items.iter().map(|x| x.id).collect();
                None
            }
            _ => None,
        };
        if let Some(next) = next {
            self.move_to(next, m.shift, ctrl);
        }
        false
    }

    /// Jump to the next item whose name starts with the typed text.
    fn type_ahead(&mut self, ch: char) {
        let n = self.items.len();
        if n == 0 || ch.is_control() {
            return;
        }
        let now = Instant::now();
        let lower: String = ch.to_lowercase().collect();
        if now.duration_since(self.typeahead.1) > Duration::from_millis(1000) {
            self.typeahead.0 = lower;
        } else {
            self.typeahead.0.push_str(&lower);
        }
        self.typeahead.1 = now;
        let i = self.focus_index();
        let start = if self.typeahead.0.chars().count() == 1 { i.map_or(0, |i| i + 1) } else { i.unwrap_or(0) };
        let text = self.typeahead.0.clone();
        for k in 0..n {
            let idx = (start + k) % n;
            if self.items[idx].name.to_lowercase().starts_with(&text) {
                self.move_to(idx, false, false);
                break;
            }
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let t = match self.current() {
            Some(c) if self.unlocked && self.route.id.is_some() => {
                let name = if c.parent_id.is_none() { &c.path } else { &c.name };
                format!("{name} · {}", platform::TITLE)
            }
            _ => platform::TITLE.to_string(),
        };
        if t != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title = t;
        }
    }
}

/// Folders first, then the sort key (reversed when `desc`), then name (always ascending).
pub fn sort_items(v: &mut [Item], key: SortKey, desc: bool) {
    use std::cmp::Ordering;
    let name = |a: &Item, b: &Item| crate::engine::natural_cmp(&a.name, &b.name);
    v.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let o = match key {
                SortKey::Mtime => a.mtime.cmp(&b.mtime),
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Type => crate::engine::natural_cmp(&a.ext, &b.ext),
                SortKey::Name => name(a, b),
            };
            let o = if desc { o.reverse() } else { o };
            if o == Ordering::Equal {
                name(a, b)
            } else {
                o
            }
        })
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.geom = ctx.input(|i| crate::store::WindowGeom::track(self.geom, i.viewport()));
        self.handle_msgs();
        if !self.unlocked {
            crate::views::auth::show(self, ctx);
            self.update_title(ctx);
            self.screenshot.tick(ctx, "auth");
            return;
        }
        if self.items_dirty {
            self.rebuild_items();
        }
        self.tick(ctx);
        self.handle_keys(ctx);
        if self.items_dirty {
            self.rebuild_items();
        }

        crate::views::toolbar::show(self, ctx);
        crate::views::statusbar::show(self, ctx);
        crate::views::grid::show(self, ctx);

        match self.overlay {
            Overlay::Spotlight => crate::views::spotlight::show(self, ctx),
            Overlay::Settings => crate::views::settings::show(self, ctx),
            Overlay::Player => crate::views::player::show(self, ctx, frame),
            Overlay::None => {}
        }
        let arrived = self.thumbs.end_frame();
        let active = arrived > 0 || self.loading || self.thumbs.busy() || self.player.is_some();
        self.idle_trim(ctx, active);
        self.update_title(ctx);
        let label = match self.overlay {
            Overlay::Spotlight => "spotlight",
            Overlay::Settings => "settings",
            Overlay::Player => "player",
            Overlay::None if self.route.id.is_none() => "home",
            Overlay::None => "folder",
        };
        let label = if label == "folder" {
            format!("folder{}-{}", self.route.id.unwrap_or(0), self.prefs.icon_size)
        } else {
            label.to_string()
        };
        self.screenshot.tick(ctx, &label);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.screenshot.inject(ctx, raw_input);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Some(p) = &self.player {
            p.save_position(&mut self.resume);
            self.prefs.volume = p.volume();
        }
        eframe::set_value(storage, PREFS_KEY, &self.prefs);
        eframe::set_value(storage, RESUME_KEY, &self.resume);
        // eframe still restores its own "window" entry even with `persist_window` off;
        // blank it so a stale (minimized, 0×0) record from older builds is never applied.
        if storage.get_string("window").is_some_and(|s| !s.is_empty()) {
            storage.set_string("window", String::new());
        }
        if self.geom != self.saved_geom {
            if let Some(g) = self.geom {
                g.save();
            }
            self.saved_geom = self.geom;
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(p) = self.player.take() {
            p.close(&mut self.resume);
        }
        // The engine's GL registrations and the surface must be freed while the GL context is current.
        self.video = None;
        self.video_surface = None;
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(name: &str, is_dir: bool, size: i64) -> Item {
        Item {
            id: 0,
            name: name.into(),
            is_dir,
            ext: String::new(),
            size,
            mtime: 0,
            root: false,
            offline: false,
            subtitle: None,
        }
    }

    #[test]
    fn folders_first_natural_order() {
        let mut v = vec![it("b10", false, 1), it("B2", false, 1), it("z", true, 0), it("a", true, 0)];
        sort_items(&mut v, SortKey::Name, false);
        let names: Vec<_> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["a", "z", "B2", "b10"]);
        sort_items(&mut v, SortKey::Name, true);
        let names: Vec<_> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["z", "a", "b10", "B2"]);
    }

    #[test]
    fn size_desc_ties_by_name() {
        let mut v = vec![it("b", false, 5), it("a", false, 5), it("c", false, 9)];
        sort_items(&mut v, SortKey::Size, true);
        let names: Vec<_> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["c", "a", "b"]);
    }
}
