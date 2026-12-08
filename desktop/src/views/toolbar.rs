//! Toolbar: navigation buttons, breadcrumb / typed-path address box,
//! search button, sort and view controls, settings.

use crate::app::App;
use crate::icons::Glyph;
use crate::store::{icon_size_label, SortKey, ICON_SIZES};
use crate::theme;
use crate::widgets::{self, Kind};
use eframe::egui::{self, Align, CornerRadius, Id, Key, Layout, Rect, Sense, Stroke, StrokeKind};

pub fn show(app: &mut App, ctx: &egui::Context) {
    let p = theme::palette(ctx);
    egui::TopBottomPanel::top("toolbar")
        .frame(egui::Frame::new().fill(p.bg2).inner_margin(egui::Margin::symmetric(10, 8)))
        .show_separator_line(true)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.horizontal_centered(|ui| {
                ui.set_height(32.0);
                // Navigation (2 px apart).
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if widgets::icon_button(ui, &mut app.icons, Glyph::Back, true, "Back (Alt+Left / Mouse 4)").clicked() {
                        app.history_back();
                    }
                    if widgets::icon_button(ui, &mut app.icons, Glyph::Forward, true, "Forward (Alt+Right / Mouse 5)").clicked() {
                        app.history_forward();
                    }
                    let can_up = app.route.id.is_some();
                    if widgets::icon_button(ui, &mut app.icons, Glyph::Up, can_up, "Up (Alt+Up / Backspace)").clicked() {
                        app.go_up();
                    }
                    if widgets::icon_button(ui, &mut app.icons, Glyph::Refresh, true, "Refresh (F5)").clicked() {
                        app.refresh();
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, &mut app.icons, Glyph::Gear, true, "Indexed folders").clicked() {
                        app.open_settings();
                    }
                    let mut size = app.prefs.icon_size;
                    let opts: Vec<(u32, &str)> = ICON_SIZES.iter().map(|&s| (s, icon_size_label(s))).collect();
                    if widgets::select(ui, "view", &mut size, &opts, "View (Ctrl+mouse wheel)") {
                        app.set_icon_size(size);
                    }
                    let desc = app.prefs.desc;
                    let r = widgets::button_sized(ui, if desc { "↓" } else { "↑" }, Kind::Normal, true, egui::vec2(10.0, 4.0), None)
                        .on_hover_text(if desc { "Descending" } else { "Ascending" });
                    if r.clicked() {
                        app.set_sort(app.prefs.sort, !desc);
                    }
                    let mut sort = app.prefs.sort;
                    let opts: Vec<(SortKey, &str)> = SortKey::ALL.iter().map(|&s| (s, s.label())).collect();
                    if widgets::select(ui, "sort", &mut sort, &opts, "Sort by") {
                        app.set_sort(sort, app.prefs.desc);
                    }
                    if search_button(app, ui).clicked() {
                        app.open_spotlight();
                    }
                    let w = ui.available_width();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| address(app, ui, w));
                });
            });
        });
}

fn search_button(app: &mut App, ui: &mut egui::Ui) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(200.0, 32.0), Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(6),
        p.bg,
        Stroke::new(1.0, if hovered { p.accent } else { p.border }),
        StrokeKind::Inside,
    );
    let icon = Rect::from_min_size(egui::pos2(rect.left() + 9.0, rect.center().y - 8.0), egui::vec2(16.0, 16.0));
    app.icons.glyph(painter, Glyph::Search, icon, p.muted);
    painter.text(
        egui::pos2(icon.right() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "Search",
        theme::body(13.0),
        p.muted,
    );
    // The `/` key hint.
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(egui::pos2(rect.right() - 30.0, rect.top()), rect.max))
            .layout(Layout::left_to_right(Align::Center)),
    );
    widgets::kbd(&mut child, "/");
    resp.on_hover_text("Search (/)").on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The address box: breadcrumbs, or a path input after a click on its empty part.
fn address(app: &mut App, ui: &mut egui::Ui, width: f32) {
    let p = theme::palette(ui.ctx());
    let (rect, bg) = ui.allocate_exact_size(egui::vec2(width.max(80.0), 32.0), Sense::click());
    let border = if app.address.bad { p.danger } else { p.border };
    ui.painter().rect(rect, CornerRadius::same(6), p.bg, Stroke::new(1.0, border), StrokeKind::Inside);
    let inner = rect.shrink2(egui::vec2(5.0, 1.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
    child.set_clip_rect(inner.intersect(ui.clip_rect()));

    if app.address.editing {
        let id = Id::new("address-input");
        let r = child.add_sized(
            egui::vec2(inner.width() - 4.0, 22.0),
            egui::TextEdit::singleline(&mut app.address.text)
                .id(id)
                .frame(false)
                .margin(egui::Margin::symmetric(6, 0))
                .font(theme::body(13.0))
                .vertical_align(Align::Center),
        );
        if app.address.focus_req {
            app.address.focus_req = false;
            r.request_focus();
            // Select everything, like `input.select()`.
            if let Some(mut state) = egui::TextEdit::load_state(child.ctx(), id) {
                let all = egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(app.address.text.chars().count()),
                );
                state.cursor.set_char_range(Some(all));
                state.store(child.ctx(), id);
            }
        }
        if r.changed() {
            app.address.bad = false;
        }
        if r.lost_focus() {
            if child.input(|i| i.key_pressed(Key::Enter)) {
                app.address.pending = true;
                app.bridge.lookup(app.address.text.clone());
                // Keep editing until the lookup answers (a miss marks the box red).
                app.address.focus_req = false;
                r.request_focus();
            } else if !app.address.pending {
                app.address.editing = false;
                app.address.bad = false;
            }
        }
        return;
    }

    // Breadcrumbs.
    let mut nav: Option<Option<i64>> = None;
    if crumb_button(app, &mut child, None).on_hover_text("All indexed folders").clicked() {
        nav = Some(None);
    }
    let crumbs: Vec<(i64, String)> = app
        .crumbs
        .iter()
        .map(|c| (c.id, if c.parent_id.is_none() { c.path.clone() } else { c.name.clone() }))
        .collect();
    for (id, label) in crumbs {
        let (r, _) = child.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
        app.icons.glyph(child.painter(), Glyph::Chevron, r, p.muted);
        if crumb_button(app, &mut child, Some(&label)).clicked() {
            nav = Some(Some(id));
        }
    }
    if let Some(target) = nav {
        app.go(target, None, false);
    } else if bg.clicked() {
        if let Some(c) = app.current() {
            app.address.text = c.path.clone();
            app.address.editing = true;
            app.address.focus_req = true;
            app.address.bad = false;
            app.grid.focused = false;
        }
    }
    if app.current().is_some() {
        bg.on_hover_cursor(egui::CursorIcon::Text);
    }
}

/// `.crumb`: the home glyph (`label` None) or a folder name, at most 260 px wide.
fn crumb_button(app: &mut App, ui: &mut egui::Ui, label: Option<&str>) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let pad = egui::vec2(6.0, 3.0);
    let galley = label.map(|l| widgets::elide(ui, l, theme::body(13.0), p.fg, 260.0 - pad.x * 2.0));
    let content = galley.as_ref().map_or(egui::vec2(16.0, 16.0), |g| g.size());
    let (rect, resp) = ui.allocate_exact_size(content + pad * 2.0, Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(4), p.bg3);
    }
    match galley {
        Some(g) => ui.painter().galley(rect.min + pad, g, p.fg),
        None => app.icons.glyph(ui.painter(), Glyph::Home, Rect::from_center_size(rect.center(), content), p.fg),
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}
