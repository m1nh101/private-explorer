//! Spotlight search popup: debounced search-as-you-type with
//! highlighted names, opened with `/`, Ctrl+K, Ctrl+F or Ctrl+E.

use crate::app::{App, Overlay};
use crate::icons::Glyph;
use crate::thumbs::{Key as ThumbKey, Thumb};
use crate::theme::{self, Palette};
use crate::widgets;
use crate::format;
use eframe::egui::{self, Align2, Color32, CornerRadius, Id, Key, Modifiers, Rect, Sense};
use crate::engine::{SearchHit, SearchOut};
use std::time::{Duration, Instant};

const DEBOUNCE: Duration = Duration::from_millis(80);
const ROW_H: f32 = 48.0;

#[derive(Default)]
pub struct SpotlightState {
    /// Kept for the session.
    pub query: String,
    hits: Vec<SearchHit>,
    total: usize,
    took: Option<f64>,
    active: usize,
    error: Option<String>,
    gen: u64,
    due: Option<Instant>,
    focus_req: bool,
    scroll_to_active: bool,
    scroll: f32,
    view_h: f32,
}

impl SpotlightState {
    pub fn open(&mut self) {
        self.focus_req = true;
        self.scroll_to_active = true;
        if !self.query.trim().is_empty() {
            self.due = Some(Instant::now());
        }
    }

    pub fn on_result(&mut self, gen: u64, r: Result<SearchOut, String>) {
        if gen != self.gen {
            return;
        }
        match r {
            Ok(out) => {
                self.hits = out.hits;
                self.total = out.total;
                self.took = Some(out.took_ms);
                self.active = 0;
                self.error = None;
                self.scroll_to_active = true;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn query_changed(&mut self) {
        self.gen += 1;
        if self.query.trim().is_empty() {
            self.hits.clear();
            self.total = 0;
            self.took = None;
            self.due = None;
        } else {
            self.due = Some(Instant::now() + DEBOUNCE);
        }
    }

    fn step(&mut self, d: i64) {
        if self.hits.is_empty() {
            return;
        }
        let max = self.hits.len() as i64 - 1;
        self.active = (self.active as i64 + d).clamp(0, max) as usize;
        self.scroll_to_active = true;
    }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let p = theme::palette(ctx);
    let now = Instant::now();
    if let Some(t) = app.spot.due {
        if now >= t {
            app.spot.due = None;
            app.bridge.search(app.spot.query.clone(), app.spot.gen);
        } else {
            ctx.request_repaint_after(t - now);
        }
    }

    // Keys (taken before the text field sees them).
    let mut pick: Option<usize> = None;
    let mut close = false;
    ctx.input_mut(|i| {
        if i.consume_key(Modifiers::NONE, Key::Escape) {
            close = true;
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            app.spot.step(1);
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            app.spot.step(-1);
        }
        if i.consume_key(Modifiers::NONE, Key::PageDown) {
            app.spot.step(8);
        }
        if i.consume_key(Modifiers::NONE, Key::PageUp) {
            app.spot.step(-8);
        }
        if i.consume_key(Modifiers::NONE, Key::Enter) && app.spot.active < app.spot.hits.len() {
            pick = Some(app.spot.active);
        }
    });

    let t = super::appear(ctx, "spotlight", 0.14);
    let screen = ctx.content_rect();
    let panel_rect_id = Id::new("spotlight-rect");
    let last_rect: Option<Rect> = ctx.data(|d| d.get_temp(panel_rect_id));
    if widgets::backdrop(ctx, "spotlight-backdrop", theme::rgba(0, 0, 0, 0.25), t.min(1.0), last_rect) {
        close = true;
    }

    let width = 720f32.min(screen.width() - 32.0).max(200.0);
    let max_h = screen.height() * 0.70;
    let top = screen.top() + screen.height() * 0.12 - 6.0 * (1.0 - t);
    let area = egui::Area::new(Id::new("spotlight"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(egui::pos2(screen.center().x, top))
        .show(ctx, |ui| {
            ui.set_opacity(t);
            widgets::card(p, 14).show(ui, |ui| {
                ui.set_width(width - 2.0);
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                input_row(app, ui, p, width - 2.0);
                let st = &app.spot;
                if let Some(e) = &st.error {
                    message(ui, p, &format!("Search failed: {e}"));
                } else if !st.query.trim().is_empty() && st.hits.is_empty() && st.took.is_some() {
                    message(ui, p, &format!("No results for “{}”.", st.query));
                }
                if app.spot.query.trim().is_empty() {
                    help(ui, p);
                }
                if !app.spot.hits.is_empty() {
                    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), egui::Stroke::new(1.0, p.border));
                    let list_h = (max_h - 60.0).max(80.0);
                    if let Some(i) = results(app, ui, p, list_h) {
                        pick = Some(i);
                    }
                }
            });
        });
    ctx.data_mut(|d| d.insert_temp(panel_rect_id, area.response.rect));

    if let Some(i) = pick {
        let hit = app.spot.hits[i].entry.clone();
        app.pick_search(&hit);
    } else if close {
        app.overlay = Overlay::None;
        app.grid.focused = true;
    }
}

fn input_row(app: &mut App, ui: &mut egui::Ui, p: Palette, width: f32) {
    let st = &mut app.spot;
    let h = 20.0 * 1.35 + 28.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), Sense::hover());
    let inner = rect.shrink2(egui::vec2(18.0, 14.0));
    let icon = Rect::from_min_size(egui::pos2(inner.left(), inner.center().y - 11.0), egui::vec2(22.0, 22.0));
    app.icons.glyph(ui.painter(), Glyph::Search, icon, p.muted);
    let meta = st.took.map(|took| {
        format!(
            "{} match{} · {:.1} ms",
            format::count(st.total as u64),
            if st.total == 1 { "" } else { "es" },
            took
        )
    });
    let mut right = inner.right();
    if let Some(m) = &meta {
        let g = ui.painter().layout_no_wrap(m.clone(), theme::body(12.0), p.muted);
        right -= g.size().x + 12.0;
        ui.painter().galley(egui::pos2(right + 12.0, inner.center().y - g.size().y / 2.0), g, p.muted);
    }
    let field = Rect::from_min_max(egui::pos2(icon.right() + 12.0, inner.top()), egui::pos2(right, inner.bottom()));
    let id = Id::new("spotlight-input");
    let r = ui.put(
        field,
        egui::TextEdit::singleline(&mut st.query)
            .id(id)
            .frame(false)
            .font(theme::body(20.0))
            .text_color(p.fg)
            .hint_text(egui::WidgetText::from("Search files and folders…").color(p.muted))
            .vertical_align(egui::Align::Center)
            .desired_width(field.width()),
    );
    if st.focus_req {
        st.focus_req = false;
        r.request_focus();
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(st.query.chars().count()),
            );
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), id);
        }
    } else if !r.has_focus() {
        // Keep typing going to the field.
        r.request_focus();
    }
    if r.changed() {
        st.query_changed();
    }
}

fn message(ui: &mut egui::Ui, p: Palette, text: &str) {
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), egui::Stroke::new(1.0, p.border));
    egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 18, top: 14, bottom: 18 }).show(ui, |ui| {
        ui.label(egui::RichText::new(text).color(p.muted));
    });
}

fn help(ui: &mut egui::Ui, p: Palette) {
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), egui::Stroke::new(1.0, p.border));
    egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 18, top: 14, bottom: 18 }).show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 8.0);
        let muted = |t: &str| egui::RichText::new(t).color(p.muted);
        ui.horizontal_wrapped(|ui| {
            ui.label(muted("Type part of a name. Typos and accents are tolerated. Filters:"));
            widgets::code(ui, "ext:pdf,docx");
            widgets::code(ui, "type:folder");
            widgets::code(ui, "type:file");
        });
        ui.horizontal(|ui| {
            widgets::kbd(ui, "↑");
            widgets::kbd(ui, "↓");
            ui.label(muted("to move ·"));
            widgets::kbd(ui, "Enter");
            ui.label(muted("to open ·"));
            widgets::kbd(ui, "Esc");
            ui.label(muted("to close"));
        });
    });
}

/// The result rows; returns a clicked row.
fn results(app: &mut App, ui: &mut egui::Ui, p: Palette, max_h: f32) -> Option<usize> {
    let mut picked = None;
    let n = app.spot.hits.len();
    let scroll_to = app.spot.scroll_to_active.then_some(app.spot.active);
    app.spot.scroll_to_active = false;
    let moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
    egui::Frame::new().inner_margin(egui::Margin::same(6)).show(ui, |ui| {
        let mut sa = egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]);
        if let Some(i) = scroll_to {
            // `scrollIntoView({block: "nearest"})`.
            let (top, s, vh) = (i as f32 * ROW_H, app.spot.scroll, app.spot.view_h);
            if top < s {
                sa = sa.vertical_scroll_offset(top);
            } else if vh > 0.0 && top + ROW_H > s + vh {
                sa = sa.vertical_scroll_offset(top + ROW_H - vh);
            }
        }
        let out = sa.show_rows(ui, ROW_H, n, |ui, range| {
            for i in range {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), Sense::click());
                if resp.hovered() && moved && app.spot.active != i {
                    app.spot.active = i;
                }
                if resp.clicked() {
                    picked = Some(i);
                }
                let active = i == app.spot.active;
                row(app, ui, p, rect, i, active);
            }
        });
        app.spot.scroll = out.state.offset.y;
        app.spot.view_h = out.inner_rect.height();
    });
    picked
}

fn row(app: &mut App, ui: &mut egui::Ui, p: Palette, rect: Rect, i: usize, active: bool) {
    let painter = ui.painter_at(rect);
    let (fg, sub, mark) = if active {
        painter.rect_filled(rect, CornerRadius::same(8), p.accent);
        (Color32::WHITE, theme::rgba(255, 255, 255, 0.8), theme::rgba(255, 255, 255, 0.3))
    } else {
        (p.fg, p.muted, p.mark)
    };
    let h = &app.spot.hits[i];
    let inner = rect.shrink2(egui::vec2(10.0, 6.0));
    let icon = Rect::from_min_size(egui::pos2(inner.left(), inner.center().y - 16.0), egui::vec2(32.0, 32.0));
    if h.entry.is_dir {
        app.icons.folder(&painter, icon, 1.0);
    } else {
        let key = ThumbKey { id: h.entry.id, px: 96, mtime: h.entry.mtime, size: h.entry.size };
        match app.thumbs.get(key) {
            Thumb::Ready(tex) => {
                let [w, hh] = tex.size();
                let k = (32.0 / w as f32).min(32.0 / hh as f32);
                let r = Rect::from_center_size(icon.center(), egui::vec2(w as f32 * k, hh as f32 * k));
                painter.image(tex.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            }
            Thumb::Loading => {}
            Thumb::Failed => app.icons.file(&painter, icon, &h.entry.ext, p.dark, 1.0),
        }
    }

    // Right column: size (files) and date.
    let side_font = theme::body(11.0);
    let date = format::date(h.entry.mtime);
    let size = (!h.entry.is_dir).then(|| format::size(h.entry.size));
    let date_g = ui.painter().layout_no_wrap(date, side_font.clone(), sub);
    let size_g = size.map(|s| ui.painter().layout_no_wrap(s, side_font, sub));
    let side_w = date_g.size().x.max(size_g.as_ref().map_or(0.0, |g| g.size().x));
    let lines = if size_g.is_some() { 2.0 } else { 1.0 };
    let mut y = inner.center().y - lines * date_g.size().y / 2.0;
    if let Some(g) = size_g {
        let gh = g.size().y;
        painter.galley(egui::pos2(inner.right() - g.size().x, y), g, sub);
        y += gh;
    }
    painter.galley(egui::pos2(inner.right() - date_g.size().x, y), date_g, sub);

    // Text column.
    let left = icon.right() + 12.0;
    let tw = (inner.right() - side_w - 12.0 - left).max(20.0);
    let name = highlighted(&h.entry.name, &h.hl, fg, mark, tw);
    let name = ui.painter().layout_job(name);
    let path = widgets::elide_left(ui, &h.parent_path, theme::body(12.0), sub, tw);
    let total = name.size().y + path.size().y;
    let top = inner.center().y - total / 2.0;
    let name_h = name.size().y;
    painter.galley(egui::pos2(left, top), name, fg);
    painter.galley(egui::pos2(left, top + name_h), path, sub);
}

/// Name with `<mark>`ed code-point ranges, one line, ellipsized.
fn highlighted(name: &str, hl: &[[usize; 2]], fg: Color32, mark: Color32, width: f32) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    let plain = TextFormat { font_id: theme::body(14.0), color: fg, ..Default::default() };
    let marked = TextFormat { background: mark, ..plain.clone() };
    let chars: Vec<char> = name.chars().collect();
    let mut pos = 0usize;
    let take = |a: usize, b: usize| -> String { chars[a.min(chars.len())..b.min(chars.len())].iter().collect() };
    for &[s, e] in hl {
        if s > pos {
            job.append(&take(pos, s), 0.0, plain.clone());
        }
        job.append(&take(s, e), 0.0, marked.clone());
        pos = e;
    }
    if pos < chars.len() {
        job.append(&take(pos, chars.len()), 0.0, plain);
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    job
}
