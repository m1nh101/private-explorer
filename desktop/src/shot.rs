//! Debug aid: with `PE_SCREENSHOT=<dir>`, save one PNG of each screen the app shows
//! (`<label>-<light|dark>.png`), once it has been stable for a moment. Writing a name into
//! `<dir>/request.txt` saves `<name>.png` on demand. The frame is read back from the app's
//! own GL surface, so the window needs neither focus nor visibility on screen.
//!
//! `<dir>/input.txt` injects input without touching the real mouse or keyboard (one command
//! per line, coordinates in points): `click x y`, `dblclick x y`, `rclick x y`,
//! `move x y`, `wheel x y dy`, `ctrlwheel x y dy`, `theme light|dark|system`.

use eframe::egui;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(1500);

pub struct Shot {
    dir: Option<PathBuf>,
    done: HashSet<String>,
    label: String,
    since: Instant,
    pending: bool,
}

impl Shot {
    pub fn from_env() -> Shot {
        let dir = std::env::var_os("PE_SCREENSHOT").map(PathBuf::from);
        if let Some(d) = &dir {
            let _ = std::fs::create_dir_all(d);
        }
        Shot { dir, done: HashSet::new(), label: String::new(), since: Instant::now(), pending: false }
    }

    /// Apply queued `input.txt` commands to this frame's raw input.
    pub fn inject(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Debug builds only: a release exe takes input from the user alone.
        if !cfg!(debug_assertions) {
            return;
        }
        let Some(dir) = &self.dir else { return };
        let path = dir.join("input.txt");
        let Ok(text) = std::fs::read_to_string(&path) else { return };
        let _ = std::fs::remove_file(&path);
        use egui::{Event, Modifiers, PointerButton, pos2, vec2};
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            let num = |i: usize| f.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
            let pos = pos2(num(1), num(2));
            let click = |raw: &mut egui::RawInput, button| {
                for pressed in [true, false] {
                    raw.events.push(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
                }
            };
            match f.first().copied() {
                Some("move") => raw.events.push(Event::PointerMoved(pos)),
                Some("click") => {
                    raw.events.push(Event::PointerMoved(pos));
                    click(raw, PointerButton::Primary);
                }
                Some("dblclick") => {
                    raw.events.push(Event::PointerMoved(pos));
                    click(raw, PointerButton::Primary);
                    click(raw, PointerButton::Primary);
                }
                Some("rclick") => {
                    raw.events.push(Event::PointerMoved(pos));
                    click(raw, PointerButton::Secondary);
                }
                Some(w @ ("wheel" | "ctrlwheel")) => {
                    let ctrl = w == "ctrlwheel";
                    raw.events.push(Event::PointerMoved(pos));
                    raw.modifiers.ctrl = ctrl;
                    raw.modifiers.command = ctrl;
                    let modifiers = if ctrl { Modifiers::CTRL } else { Modifiers::NONE };
                    raw.events.push(Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, num(3)), modifiers });
                }
                Some("theme") => ctx.set_theme(match f.get(1).copied() {
                    Some("light") => egui::ThemePreference::Light,
                    Some("dark") => egui::ThemePreference::Dark,
                    _ => egui::ThemePreference::System,
                }),
                _ => tracing::warn!("input.txt: unknown command {line:?}"),
            }
        }
    }

    pub fn tick(&mut self, ctx: &egui::Context, label: &str) {
        let Some(dir) = &self.dir else { return };
        let theme = if ctx.style().visuals.dark_mode { "dark" } else { "light" };
        let label = format!("{label}-{theme}");
        let shots: Vec<(String, std::sync::Arc<egui::ColorImage>)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Screenshot { user_data, image, .. } => user_data
                        .data
                        .as_ref()
                        .and_then(|d| d.downcast_ref::<String>())
                        .map(|l| (l.clone(), image.clone())),
                    _ => None,
                })
                .collect()
        });
        for (l, img) in shots {
            self.pending = false;
            let path = dir.join(format!("{l}.png"));
            let [w, h] = img.size;
            let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            match image::save_buffer(&path, &bytes, w as u32, h as u32, image::ExtendedColorType::Rgba8) {
                Ok(()) => tracing::info!("screenshot {}", path.display()),
                Err(e) => tracing::warn!("screenshot {}: {e}", path.display()),
            }
            self.done.insert(l);
        }
        // On-demand capture.
        ctx.request_repaint_after(Duration::from_millis(250));
        let req = dir.join("request.txt");
        if !self.pending {
            if let Ok(name) = std::fs::read_to_string(&req) {
                let _ = std::fs::remove_file(&req);
                let name = name.trim().to_string();
                if !name.is_empty() {
                    self.pending = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::new(name)));
                    return;
                }
            }
        }
        if label != self.label {
            self.label = label.clone();
            self.since = Instant::now();
        }
        if self.done.contains(&label) || self.pending {
            return;
        }
        if self.since.elapsed() >= SETTLE {
            self.pending = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::new(label)));
        }
    }
}
