//! "Indexed folders" modal: add, rescan and remove roots, lock the
//! app and change the password.

use crate::app::{App, Overlay};
use crate::bridge::AuthOp;
use crate::format;
use crate::theme::{self, Palette};
use crate::widgets::{self, Kind};
use eframe::egui::{self, Align, Align2, CornerRadius, Id, Key, Layout, Rect, Stroke};
use crate::engine::RootInfo;

pub struct SettingsState {
    add: String,
    add_error: Option<String>,
    busy: bool,
    /// Root waiting for "Remove" to be confirmed.
    confirm: Option<(i64, String)>,
    cur: String,
    new: String,
    again: String,
    pw_msg: Option<(bool, String)>,
    pw_busy: bool,
    focus_req: bool,
}

impl Default for SettingsState {
    fn default() -> Self {
        SettingsState {
            add: String::new(),
            add_error: None,
            busy: false,
            confirm: None,
            cur: String::new(),
            new: String::new(),
            again: String::new(),
            pw_msg: None,
            pw_busy: false,
            focus_req: true,
        }
    }
}

impl SettingsState {
    pub fn on_add_result(&mut self, r: Result<(), String>) {
        self.busy = false;
        match r {
            Ok(()) => self.add.clear(),
            Err(e) => self.add_error = Some(e),
        }
    }

    pub fn on_change_result(&mut self, r: Result<(), String>) {
        self.pw_busy = false;
        self.pw_msg = Some(match r {
            Ok(()) => {
                self.cur.clear();
                self.new.clear();
                self.again.clear();
                (true, "Password changed.".to_string())
            }
            Err(e) => (false, e),
        });
    }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let p = theme::palette(ctx);
    let t = super::appear(ctx, "settings", 0.12);
    let rect_id = Id::new("settings-rect");
    let last: Option<Rect> = ctx.data(|d| d.get_temp(rect_id));
    let mut close = false;
    if app.settings.confirm.is_none() {
        if widgets::backdrop(ctx, "settings-backdrop", theme::rgba(0, 0, 0, 0.25), t, last) {
            close = true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            close = true;
        }
    } else {
        widgets::backdrop(ctx, "settings-backdrop", theme::rgba(0, 0, 0, 0.25), t, None);
    }

    let screen = ctx.content_rect();
    let width = 680f32.min(screen.width() - 32.0).max(300.0);
    let area = egui::Area::new(Id::new("settings"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(egui::pos2(screen.center().x, screen.top() + screen.height() * 0.12 - 6.0 * (1.0 - t)))
        .show(ctx, |ui| {
            ui.set_opacity(t);
            widgets::card(p, 12).inner_margin(egui::Margin { left: 20, right: 20, top: 16, bottom: 20 }).show(ui, |ui| {
                let inner = width - 42.0;
                ui.set_width(inner);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
                if body(app, ui, p, inner, screen.height()) {
                    close = true;
                }
            });
        });
    ctx.data_mut(|d| d.insert_temp(rect_id, area.response.rect));

    if app.settings.confirm.is_some() {
        confirm_dialog(app, ctx, p);
    }
    if close && app.overlay == Overlay::Settings {
        app.overlay = Overlay::None;
        app.grid.focused = true;
    }
}

/// Returns true to close.
fn body(app: &mut App, ui: &mut egui::Ui, p: Palette, w: f32, screen_h: f32) -> bool {
    let mut close = false;
    // Head.
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Indexed folders").font(theme::semibold(16.0)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if widgets::button(ui, "✕", Kind::Ghost, true).clicked() {
                close = true;
            }
            let enabled = !app.roots.is_empty() && !app.roots.iter().all(|r| r.scanning);
            if widgets::button(ui, "Rescan all", Kind::Normal, enabled)
                .on_hover_text("Scans run only when you ask for them")
                .clicked()
            {
                app.bridge.rescan_all();
            }
            let watching = app.bridge.core.watching();
            let (label, kind) = if watching { ("Live updates: On", Kind::Primary) } else { ("Live updates: Off", Kind::Normal) };
            if widgets::button(ui, label, kind, true)
                .on_hover_text("Watch indexed folders for changes. When off, use Rescan to pick up changes")
                .clicked()
            {
                app.bridge.core.set_watch(!watching);
            }
        });
    });
    ui.add_space(14.0);

    // Roots.
    egui::ScrollArea::vertical().max_height(screen_h * 0.5).auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        if app.roots.is_empty() {
            ui.label(egui::RichText::new("No folders yet. Add a drive or folder below.").color(p.muted));
        }
        let roots = app.roots.clone();
        for r in &roots {
            root_row(app, ui, p, r, w);
        }
    });
    ui.add_space(14.0);

    // Add.
    let st = &mut app.settings;
    let mut submit = false;
    ui.horizontal(|ui| {
        let bw = 96.0;
        let resp = widgets::text_input(
            ui,
            Id::new("root-add"),
            &mut st.add,
            "e.g. D:\\  or  D:\\Photos",
            false,
            w - bw - 8.0,
            13.0,
            egui::vec2(10.0, 6.0),
        );
        if st.focus_req {
            st.focus_req = false;
            resp.request_focus();
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            submit = true;
        }
        let enabled = !st.busy && !st.add.trim().is_empty();
        if widgets::button_sized(ui, "Add folder", Kind::Primary, enabled, egui::vec2(12.0, 6.0), Some(bw)).clicked() {
            submit = true;
        }
    });
    if submit && !st.busy && !st.add.trim().is_empty() {
        st.busy = true;
        st.add_error = None;
        app.bridge.add_root(st.add.trim().to_string());
    }
    if let Some(e) = &app.settings.add_error {
        ui.add_space(10.0);
        ui.label(egui::RichText::new(e).color(p.danger));
    }

    // Security.
    ui.add_space(18.0);
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, p.border));
    ui.add_space(14.0);
    let mut lock = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Security").font(theme::semibold(16.0)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            lock = widgets::button(ui, "Lock now", Kind::Normal, true).clicked();
        });
    });
    ui.add_space(12.0);
    let st = &mut app.settings;
    let mut change = false;
    ui.horizontal(|ui| {
        let bw = 76.0;
        let fw = (w - bw - 8.0 * 3.0) / 3.0;
        let pad = egui::vec2(10.0, 6.0);
        let mut enter = false;
        for (id, text, hint) in [
            ("pw-cur", &mut st.cur, "Current password"),
            ("pw-new", &mut st.new, "New password"),
            ("pw-again", &mut st.again, "Confirm"),
        ] {
            let r = widgets::text_input(ui, Id::new(id), text, hint, true, fw, 13.0, pad);
            enter |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        }
        let enabled = !st.pw_busy && !st.cur.is_empty() && !st.new.is_empty();
        change = widgets::button_sized(ui, "Change", Kind::Normal, enabled, pad, Some(bw)).clicked() || (enter && enabled);
    });
    if change {
        if st.new.chars().count() < crate::engine::MIN_PASSWORD_LEN {
            st.pw_msg = Some((false, "Use at least 4 characters.".into()));
        } else if st.new != st.again {
            st.pw_msg = Some((false, "The new passwords do not match.".into()));
        } else {
            st.pw_busy = true;
            st.pw_msg = None;
            app.bridge.auth(AuthOp::Change, st.cur.clone(), st.new.clone());
        }
    }
    if let Some((ok, m)) = &app.settings.pw_msg {
        ui.add_space(10.0);
        let color = if *ok { p.muted } else { p.danger };
        ui.label(egui::RichText::new(m).font(theme::body(if *ok { 12.0 } else { 13.0 })).color(color));
    }
    if lock {
        app.lock();
    }
    close
}

fn root_row(app: &mut App, ui: &mut egui::Ui, p: Palette, r: &RootInfo, w: f32) {
    egui::Frame::new()
        .fill(p.bg2)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width((w - 24.0).max(10.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let status = if !r.online {
                    "Offline: showing the last known contents".to_string()
                } else if r.scanning {
                    format!("Scanning… {} folders processed", format::count(r.count))
                } else if r.last_scan.is_none() {
                    "Never scanned: click Rescan to index it".to_string()
                } else if r.stale {
                    "Some live changes were missed: click Rescan to catch up".to_string()
                } else {
                    let items = if r.count > 0 { format!("{} items · ", format::count(r.count)) } else { String::new() };
                    format!(
                        "{items}last scan {} · {}",
                        r.last_scan.map(format::date).unwrap_or_else(|| "never".into()),
                        if app.bridge.core.watching() { "watching for changes" } else { "live updates off" }
                    )
                };
                let buttons_w = 160.0;
                let text_w = (ui.available_width() - buttons_w).max(60.0);
                ui.allocate_ui_with_layout(egui::vec2(text_w, 36.0), Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let g = widgets::elide(ui, &r.path, theme::semibold(13.0), p.fg, text_w);
                    ui.label(g);
                    let g = widgets::elide(ui, &status, theme::body(12.0), p.muted, text_w);
                    ui.label(g);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::button(ui, "Remove", Kind::Danger, true).clicked() {
                        app.settings.confirm = Some((r.id, r.path.clone()));
                    }
                    if widgets::button(ui, "Rescan", Kind::Normal, !r.scanning).clicked() {
                        app.bridge.rescan_root(r.id);
                    }
                });
            });
        });
}

/// Yes/no confirmation dialog.
fn confirm_dialog(app: &mut App, ctx: &egui::Context, p: Palette) {
    let Some((id, path)) = app.settings.confirm.clone() else { return };
    let screen = ctx.content_rect();
    let width = 420f32.min(screen.width() - 32.0).max(200.0);
    let mut answer: Option<bool> = None;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        answer = Some(false);
    }
    egui::Area::new(Id::new("confirm-dim")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
        ui.painter().rect_filled(r, CornerRadius::ZERO, theme::rgba(0, 0, 0, 0.2));
        let _ = resp;
    });
    egui::Area::new(Id::new("confirm"))
        .order(egui::Order::Tooltip)
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(screen.center())
        .show(ctx, |ui| {
            widgets::card(p, 12).inner_margin(egui::Margin::same(20)).show(ui, |ui| {
                ui.set_width(width - 42.0);
                ui.spacing_mut().item_spacing.y = 16.0;
                ui.label(egui::RichText::new(format!(
                    "Stop indexing {path}? Its entries are removed from the index (files on disk are not touched)."
                )));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if widgets::button(ui, "Remove", Kind::Primary, true).clicked() {
                        answer = Some(true);
                    }
                    if widgets::button(ui, "Cancel", Kind::Normal, true).clicked() {
                        answer = Some(false);
                    }
                });
            });
        });
    if let Some(yes) = answer {
        app.settings.confirm = None;
        if yes {
            app.bridge.remove_root(id);
        }
    }
}
