//! Status bar: counts, selection, item details, indexing state and
//! the CPU / RAM monitor.

use crate::app::App;
use crate::format;
use crate::theme;
use crate::widgets;
use eframe::egui::{self, Align, Layout, Sense};

pub fn show(app: &mut App, ctx: &egui::Context) {
    let p = theme::palette(ctx);
    egui::TopBottomPanel::bottom("statusbar")
        .exact_height(26.0)
        .frame(egui::Frame::new().fill(p.bg2).inner_margin(egui::Margin::symmetric(12, 0)))
        .show_separator_line(true)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let font = theme::body(12.0);
            ui.horizontal_centered(|ui| {
                let label = |ui: &mut egui::Ui, text: &str, color| {
                    ui.label(egui::RichText::new(text).font(font.clone()).color(color));
                };
                label(ui, &format::plural(app.items.len() as u64, "item", "items"), p.muted);
                if !app.selected.is_empty() {
                    let (mut total, mut files) = (0i64, 0);
                    for id in &app.selected {
                        if let Some(&i) = app.index_by_id.get(id) {
                            if !app.items[i].is_dir {
                                total += app.items[i].size;
                                files += 1;
                            }
                        }
                    }
                    let mut s = format!("{} selected", format::count(app.selected.len() as u64));
                    if files > 0 {
                        s += &format!(" · {}", format::size(total));
                    }
                    label(ui, &s, p.muted);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    monitor(app, ui);
                    scan_state(app, ui);
                    // What is left: details of the single selection, then the flash message.
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let flash = app.flash.as_ref().map(|(m, _)| m.clone());
                        let flash_w = flash
                            .as_ref()
                            .map(|m| ui.painter().layout_no_wrap(m.clone(), font.clone(), p.fg).size().x + 16.0)
                            .unwrap_or(0.0);
                        if let Some(text) = info_text(app) {
                            let max = (ui.available_width() - flash_w).max(20.0);
                            let g = widgets::elide(ui, &text, font.clone(), p.fg, max);
                            let (rect, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
                            ui.painter().galley(rect.min, g, p.fg);
                            resp.on_hover_text(text);
                        }
                        if let Some(m) = flash {
                            label(ui, &m, p.fg);
                        }
                    });
                });
            });
        });
}

fn info_text(app: &App) -> Option<String> {
    if app.selected.len() != 1 {
        return None;
    }
    let id = *app.selected.iter().next()?;
    let it = &app.items[*app.index_by_id.get(&id)?];
    let info = app.info.as_ref().filter(|i| i.id == id)?;
    let mut parts = vec![it.name.clone()];
    if info.is_dir {
        let files = info.files.unwrap_or(0);
        let dirs = info.dirs.unwrap_or(0);
        parts.push(format::plural(files, "file", "files"));
        parts.push(format::plural(dirs, "folder", "folders"));
        parts.push(format::size(info.size));
    } else {
        parts.push(format::size(info.size));
        if let (Some(w), Some(h)) = (info.media.width, info.media.height) {
            parts.push(format!("{w}×{h}"));
        }
        if let Some(d) = info.media.duration_ms {
            parts.push(format::duration_ms(d as f64));
        }
        parts.push(format!("Modified {}", format::date(info.mtime)));
    }
    Some(parts.join(" · "))
}

fn scan_state(app: &mut App, ui: &mut egui::Ui) {
    let p = theme::palette(ui.ctx());
    let font = theme::body(12.0);
    let scanning: Vec<(String, u64)> = app.roots.iter().filter(|r| r.scanning).map(|r| (r.path.clone(), r.count)).collect();
    if !scanning.is_empty() {
        // Right-to-left layout: add the last one first.
        for (path, count) in scanning.iter().rev() {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    egui::RichText::new(format!("Indexing {path} · {} folders", format::count(*count)))
                        .font(font.clone())
                        .color(p.fg),
                );
                let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
                // `pulse`: 1.2 s ease-in-out, opacity 1 → 0.3 → 1.
                let t = ui.input(|i| i.time) as f32;
                let phase = (t / 1.2).fract();
                let a = 0.65 + 0.35 * (phase * std::f32::consts::TAU).cos();
                ui.painter().circle_filled(rect.center(), 4.0, p.accent.gamma_multiply(a));
            });
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        return;
    }
    let need = app
        .roots
        .iter()
        .filter(|r| r.online && !r.scanning && (r.stale || r.last_scan.is_none()))
        .count();
    if need > 0 {
        let text = format!(
            "{} {} a rescan",
            format::plural(need as u64, "folder", "folders"),
            if need == 1 { "needs" } else { "need" }
        );
        if widgets::link(ui, &text, p.accent, font).clicked() {
            app.open_settings();
        }
    } else if !app.roots.is_empty() {
        let text = if app.bridge.core.watching() { "Cached index · watching for changes" } else { "Cached index · live updates off" };
        ui.label(egui::RichText::new(text).font(font).color(p.muted));
    }
}

fn monitor(app: &App, ui: &mut egui::Ui) {
    let Some(m) = app.monitor else { return };
    let p = theme::palette(ui.ctx());
    let font = theme::body(12.0);
    let text = format!(
        "App {:.1}% · {}",
        m.app_cpu,
        format::size(m.app_mem as i64)
    );
    let sys = format!(
        "System {}% · {} / {}",
        m.sys_cpu.round() as i64,
        format::size(m.sys_mem_used as i64),
        format::size(m.sys_mem_total as i64)
    );
    let tip = format!(
        "Private Explorer: {:.1}% CPU, {} RAM (working set)\nSystem: {:.1}% CPU, {} of {} RAM in use",
        m.app_cpu,
        format::size(m.app_mem as i64),
        m.sys_cpu,
        format::size(m.sys_mem_used as i64),
        format::size(m.sys_mem_total as i64)
    );
    let resp = ui
        .scope(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(egui::RichText::new(sys).font(font.clone()).color(p.muted));
            ui.label(egui::RichText::new("│").font(font.clone()).color(p.muted.gamma_multiply(0.5)));
            ui.label(egui::RichText::new(text).font(font).color(p.muted));
        })
        .response;
    resp.on_hover_text(tip);
}
