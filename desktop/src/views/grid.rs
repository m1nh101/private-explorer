//! Virtualized icon grid: fixed cells, only rows in view (+2 overscan)
//! are drawn, hit-testing is done from the geometry (no widget per tile).

use crate::app::{App, Item, Overlay};
use crate::thumbs::{Key as ThumbKey, Thumb, Thumbs};
use crate::theme::{self, Palette};
use crate::widgets::{self, Kind};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
};

const PAD: f32 = 12.0;
const OVERSCAN_ROWS: i64 = 2;

pub fn cell_size(icon: u32) -> egui::Vec2 {
    let s = icon as f32;
    egui::vec2((s + 28.0).max(96.0), s + 54.0)
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let p = theme::palette(ctx);
    egui::CentralPanel::default().frame(egui::Frame::new().fill(p.bg)).show(ctx, |ui| {
        if let Some(err) = app.error.clone() {
            placeholder(ui, |ui| {
                ui.label(egui::RichText::new(err).color(p.danger));
            });
            return;
        }
        let listing_ready = app.route.id.is_none() || !app.loading;
        if !listing_ready {
            placeholder(ui, |ui| {
                ui.label(egui::RichText::new("Loading…").color(p.muted));
            });
            return;
        }
        if app.items.is_empty() {
            if app.route.id.is_none() {
                let mut open = false;
                placeholder(ui, |ui| {
                    ui.label(egui::RichText::new("No folders are indexed yet.").color(p.muted));
                    ui.add_space(6.0);
                    open = widgets::button(ui, "Add a folder or drive", Kind::Primary, true).clicked();
                });
                if open {
                    app.open_settings();
                }
            } else {
                placeholder(ui, |ui| {
                    ui.label(egui::RichText::new("This folder is empty.").color(p.muted));
                });
            }
            return;
        }
        grid(app, ui, p);
    });
}

fn placeholder(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let rect = ui.max_rect();
    let mut child = ui.new_child(
        egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(Align::Center)),
    );
    // Vertically centered: a rough fixed offset is enough for one or two lines.
    child.add_space((rect.height() / 2.0 - 30.0).max(0.0));
    add(&mut child);
}

fn grid(app: &mut App, ui: &mut Ui, p: Palette) {
    let n = app.items.len();
    let icon = app.prefs.icon_size;
    let cell = cell_size(icon);
    let outer = ui.max_rect();
    let cols = (((outer.width() - PAD * 2.0) / cell.x).floor() as usize).max(1);
    let rows = n.div_ceil(cols);
    let canvas_h = rows as f32 * cell.y + PAD * 2.0;
    let vh = outer.height();
    let g = &mut app.grid;
    g.cols = cols;
    g.page_rows = ((vh / cell.y).floor() as usize).saturating_sub(1).max(1);

    // Keep the scroll position proportional when the icon size changes.
    if g.last_icon_size != 0 && g.last_icon_size != icon && g.set_scroll.is_none() {
        let old = cell_size(g.last_icon_size);
        g.set_scroll = Some(g.scroll * cell.y / old.y);
    }
    g.last_icon_size = icon;
    let mut target = g.set_scroll.take();
    if let Some(i) = g.ensure.take() {
        let scroll = target.unwrap_or(g.scroll);
        let top = PAD + (i / cols) as f32 * cell.y;
        if top < scroll {
            target = Some(top - PAD);
        } else if top + cell.y > scroll + vh {
            target = Some(top + cell.y - vh + PAD);
        }
    }

    let mut sa = egui::ScrollArea::vertical()
        .id_salt(("grid", app.route.id))
        .auto_shrink([false, false])
        .scroll_source(egui::scroll_area::ScrollSource { drag: false, ..egui::scroll_area::ScrollSource::ALL });
    if let Some(y) = target {
        sa = sa.vertical_scroll_offset(y.clamp(0.0, (canvas_h - vh).max(0.0)));
    }

    let mut pressed: Option<(Option<usize>, bool)> = None;
    let mut double: Option<usize> = None;
    let out = sa.show_viewport(ui, |ui, viewport| {
        let origin = ui.max_rect().min;
        let (_, bg) = ui.allocate_exact_size(egui::vec2(outer.width(), canvas_h.max(vh)), Sense::click());
        let tile_at = |pos: Pos2| -> Option<usize> {
            let local = pos - origin;
            let (cx, cy) = ((local.x - PAD) / cell.x, (local.y - PAD) / cell.y);
            if cx < 0.0 || cy < 0.0 || cx as usize >= cols {
                return None;
            }
            let i = cy as usize * cols + cx as usize;
            let r = tile_rect(origin, i, cols, cell);
            (i < n && r.contains(pos)).then_some(i)
        };
        let hover_pos = if bg.hovered() { ui.input(|i| i.pointer.hover_pos()) } else { None };
        let hovered = hover_pos.and_then(tile_at);
        if bg.hovered() {
            let (prim, sec, dbl, pos) = ui.input(|i| {
                (
                    i.pointer.primary_pressed(),
                    i.pointer.secondary_pressed(),
                    i.pointer.button_double_clicked(egui::PointerButton::Primary),
                    i.pointer.interact_pos(),
                )
            });
            if let Some(pos) = pos {
                if prim || sec {
                    pressed = Some((tile_at(pos), sec));
                }
                if dbl {
                    double = tile_at(pos);
                }
            }
        }

        let first = ((((viewport.min.y - PAD) / cell.y).floor() as i64) - OVERSCAN_ROWS).max(0) as usize;
        let last = ((((viewport.max.y) / cell.y).ceil() as i64) + OVERSCAN_ROWS).clamp(0, rows as i64) as usize;
        let show_focus = app.grid.focused && app.overlay == Overlay::None && !app.address.editing;
        let focus = app.focus;
        let ppp = ui.ctx().pixels_per_point();
        for i in (first * cols)..(last * cols).min(n) {
            let rect = tile_rect(origin, i, cols, cell);
            let it = &app.items[i];
            let selected = app.selected.contains(&it.id);
            tile(
                ui,
                &mut app.icons,
                &mut app.thumbs,
                it,
                rect,
                icon,
                ppp,
                p,
                TileState { selected, hovered: hovered == Some(i), focused: show_focus && focus == Some(it.id) },
            );
        }
        if let Some(i) = hovered {
            let it = &app.items[i];
            let rect = tile_rect(origin, i, cols, cell);
            let tip = tooltip(it);
            ui.interact(rect, Id::new(("tile-tip", it.id)), Sense::hover()).on_hover_text(tip);
        }
    });
    app.grid.scroll = out.state.offset.y;

    if let Some((hit, secondary)) = pressed {
        let m = ui.input(|i| i.modifiers);
        match hit {
            Some(i) => app.item_pressed(i, secondary, m),
            None if !secondary => app.background_pressed(),
            None => {}
        }
    }
    if let Some(i) = double {
        app.open_index(i);
    }
}

fn tile_rect(origin: Pos2, i: usize, cols: usize, cell: egui::Vec2) -> Rect {
    let (r, c) = (i / cols, i % cols);
    Rect::from_min_size(
        origin + egui::vec2(PAD + c as f32 * cell.x, PAD + r as f32 * cell.y),
        cell - egui::vec2(6.0, 6.0),
    )
}

struct TileState {
    selected: bool,
    hovered: bool,
    focused: bool,
}

#[allow(clippy::too_many_arguments)]
fn tile(
    ui: &Ui,
    icons: &mut crate::icons::Icons,
    thumbs: &mut Thumbs,
    it: &Item,
    rect: Rect,
    icon: u32,
    ppp: f32,
    p: Palette,
    st: TileState,
) {
    let painter = ui.painter_at(rect.intersect(ui.clip_rect()));
    let r = CornerRadius::same(6);
    if st.selected {
        painter.rect(rect, r, p.sel_bg, Stroke::new(1.0, p.sel_border), StrokeKind::Inside);
    } else if st.hovered {
        painter.rect_filled(rect, r, p.hover_bg);
    }
    if st.focused {
        dotted_rect(&painter, rect.shrink(3.0), p.focus_ring);
    }

    let s = icon as f32;
    let icon_rect = Rect::from_min_size(egui::pos2(rect.center().x - s / 2.0, rect.top() + 7.0), egui::vec2(s, s));
    if it.root {
        icons.drive(&painter, icon_rect, it.offline);
    } else if it.is_dir {
        icons.folder(&painter, icon_rect, 1.0);
    } else {
        let key = ThumbKey { id: it.id, px: Thumbs::px_for(s, ppp), mtime: it.mtime, size: it.size };
        match thumbs.get(key) {
            Thumb::Ready(tex) => {
                let [w, h] = tex.size();
                // CSS: the bitmap's natural size, capped at the icon box, aspect kept.
                let k = (s / w as f32).min(s / h as f32).min(1.0);
                let size = egui::vec2(w as f32 * k, h as f32 * k);
                let img = Rect::from_center_size(icon_rect.center(), size);
                let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                painter.image(tex.id(), img, uv, Color32::WHITE);
            }
            Thumb::Loading => icons.file(&painter, icon_rect, &it.ext, p.dark, 0.35),
            Thumb::Failed => icons.file(&painter, icon_rect, &it.ext, p.dark, 1.0),
        }
    }

    // Name: centered, wraps, clamped to 2 lines (4 when selected; the tile clips it).
    let mut job = egui::text::LayoutJob::single_section(
        it.name.clone(),
        egui::TextFormat { font_id: theme::body(13.0), color: p.fg, ..Default::default() },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: rect.width() - 10.0,
        max_rows: if st.selected { 4 } else { 2 },
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    job.halign = Align::Center;
    let galley = ui.painter().layout_job(job);
    let name_top = icon_rect.bottom() + 6.0;
    let name_h = galley.size().y;
    painter.galley(egui::pos2(rect.center().x, name_top), galley, p.fg);
    if let Some(sub) = &it.subtitle {
        painter.text(
            egui::pos2(rect.center().x, name_top + name_h),
            egui::Align2::CENTER_TOP,
            sub,
            theme::body(11.0),
            p.muted,
        );
    }
}

/// `outline: 1px dotted` drawn as 1 px dashes.
fn dotted_rect(painter: &egui::Painter, r: Rect, color: Color32) {
    let stroke = Stroke::new(1.0, color);
    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    painter.extend(Shape::dashed_line(&pts, stroke, 1.0, 1.0));
}

fn tooltip(it: &Item) -> String {
    if it.root {
        match &it.subtitle {
            Some(s) => format!("{}\n{s}", it.name),
            None => it.name.clone(),
        }
    } else if it.is_dir {
        format!("{}\nModified: {}", it.name, crate::format::date(it.mtime))
    } else {
        format!(
            "{}\nSize: {}\nModified: {}",
            it.name,
            crate::format::size(it.size),
            crate::format::date(it.mtime)
        )
    }
}
