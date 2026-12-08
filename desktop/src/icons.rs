//! Vector icons (SVG path data), rasterized with resvg at the exact
//! physical pixel size and cached as textures. Toolbar glyphs are rendered white and
//! tinted when drawn.

use crate::theme::{self, Palette};
use eframe::egui::{self, Align2, Color32, Painter, Rect, TextureHandle, TextureOptions};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Glyph {
    Back,
    Forward,
    Up,
    Refresh,
    Search,
    Gear,
    Chevron,
    Home,
    Prev,
    Next,
    Close,
    Play,
    Pause,
    Volume,
    Mute,
    Fullscreen,
    Autoplay,
}

impl Glyph {
    fn path(self) -> &'static str {
        match self {
            Glyph::Back => "M19 12H5M12 19l-7-7 7-7",
            Glyph::Forward => "M5 12h14M12 5l7 7-7 7",
            Glyph::Up => "M12 19V5M5 12l7-7 7 7",
            Glyph::Refresh => "M21 12a9 9 0 1 1-3-6.7L21 8M21 3v5h-5",
            Glyph::Search => "M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM21 21l-4.3-4.3",
            Glyph::Gear => "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z",
            Glyph::Chevron => "M9 18l6-6-6-6",
            Glyph::Home => "M3 10l9-7 9 7v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM9 22V12h6v10",
            Glyph::Prev => "M19 20L9 12l10-8zM5 19V5",
            Glyph::Next => "M5 4l10 8-10 8zM19 5v14",
            Glyph::Close => "M18 6L6 18M6 6l12 12",
            Glyph::Play => "M7 4l13 8-13 8z",
            Glyph::Pause => "M7 4h3v16H7zM14 4h3v16h-3z",
            Glyph::Volume => "M11 5L6 9H2v6h4l5 4zM15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14",
            Glyph::Mute => "M11 5L6 9H2v6h4l5 4zM23 9l-6 6M17 9l6 6",
            Glyph::Fullscreen => "M8 3H5a2 2 0 0 0-2 2v3M21 8V5a2 2 0 0 0-2-2h-3M3 16v3a2 2 0 0 0 2 2h3M16 21h3a2 2 0 0 0 2-2v-3",
            Glyph::Autoplay => "M4 5l9 7-9 7zM17 5v14M21 5v14",
        }
    }

    fn svg(self) -> String {
        let fill = if matches!(self, Glyph::Play | Glyph::Pause) { "#fff" } else { "none" };
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="{fill}" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="{}"/></svg>"##,
            self.path()
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Key {
    Glyph(Glyph),
    Folder,
    Drive { offline: bool },
    File { dark: bool, color: [u8; 3], badge: bool },
}

fn ext_color(ext: &str) -> Color32 {
    let hex = match ext {
        "pdf" => 0xe5484d,
        "doc" | "docx" => 0x2b6cdf,
        "xls" | "xlsx" | "csv" => 0x1f9d55,
        "ppt" | "pptx" => 0xe5672f,
        "zip" | "rar" | "7z" => 0x8e6bd8,
        "mp4" | "mkv" | "mov" | "avi" => 0xd6409f,
        "mp3" | "wav" | "flac" => 0xf59e0b,
        "exe" | "msi" => 0x475569,
        "js" => 0xc9a400,
        "ts" => 0x3178c6,
        "rs" => 0xb7410e,
        "py" => 0x3572a5,
        _ => 0x7c8798,
    };
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn css(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

impl Key {
    fn svg(self) -> String {
        const OPEN: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48">"#;
        match self {
            Key::Glyph(g) => g.svg(),
            Key::Folder => format!(
                r##"{OPEN}<path d="M4 10a3 3 0 0 1 3-3h11l4 4h19a3 3 0 0 1 3 3v3H4z" fill="#d99a06"/><path d="M4 16h40v22a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3z" fill="#ffc83d"/><path d="M4 16h40v3H4z" fill="#ffd864"/></svg>"##
            ),
            Key::Drive { offline } => format!(
                r##"{OPEN}<g opacity="{}"><rect x="4" y="14" width="40" height="22" rx="3" fill="#9aa4b2"/><rect x="4" y="27" width="40" height="9" rx="3" fill="#6b7685"/><circle cx="37" cy="31.5" r="1.8" fill="{}"/><path d="M12 9h12l4 5H8z" fill="#ffc83d"/></g></svg>"##,
                if offline { "0.45" } else { "1" },
                if offline { "#c94a4a" } else { "#4ade80" }
            ),
            Key::File { dark, color, badge } => {
                let p: Palette = if dark { theme::DARK } else { theme::LIGHT };
                let badge = if badge {
                    format!(
                        r#"<rect x="4" y="26" width="30" height="12" rx="2" fill="{}"/>"#,
                        css(Color32::from_rgb(color[0], color[1], color[2]))
                    )
                } else {
                    String::new()
                };
                format!(
                    r#"{OPEN}<path d="M10 4h19l11 11v27a2 2 0 0 1-2 2H10a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z" fill="{fb}" stroke="{fs}"/><path d="M29 4v9a2 2 0 0 0 2 2h9" fill="none" stroke="{fs}"/>{badge}</svg>"#,
                    fb = css(p.file_bg),
                    fs = css(p.file_stroke)
                )
            }
        }
    }
}

#[derive(Default)]
pub struct Icons {
    cache: HashMap<(Key, u32), Option<TextureHandle>>,
}

impl Icons {
    fn texture(&mut self, ctx: &egui::Context, key: Key, px: u32) -> Option<TextureHandle> {
        let px = px.clamp(4, 1024);
        if self.cache.len() > 600 {
            self.cache.clear();
        }
        self.cache
            .entry((key, px))
            .or_insert_with(|| {
                let svg = key.svg();
                let img = egui_extras::image::load_svg_bytes_with_size(
                    svg.as_bytes(),
                    egui::SizeHint::Size { width: px, height: px, maintain_aspect_ratio: true },
                    &Default::default(),
                )
                .map_err(|e| tracing::warn!("icon {key:?}: {e}"))
                .ok()?;
                Some(ctx.load_texture(format!("icon-{key:?}-{px}"), img, TextureOptions::LINEAR))
            })
            .clone()
    }

    fn draw(&mut self, painter: &Painter, key: Key, rect: Rect, tint: Color32) {
        let ppp = painter.ctx().pixels_per_point();
        let px = (rect.width().max(rect.height()) * ppp).round() as u32;
        if let Some(t) = self.texture(painter.ctx(), key, px) {
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            painter.image(t.id(), rect, uv, tint);
        }
    }

    /// A stroked toolbar glyph in `color`.
    pub fn glyph(&mut self, painter: &Painter, g: Glyph, rect: Rect, color: Color32) {
        self.draw(painter, Key::Glyph(g), rect, color);
    }

    pub fn folder(&mut self, painter: &Painter, rect: Rect, opacity: f32) {
        self.draw(painter, Key::Folder, rect, Color32::WHITE.gamma_multiply(opacity));
    }

    pub fn drive(&mut self, painter: &Painter, rect: Rect, offline: bool) {
        self.draw(painter, Key::Drive { offline }, rect, Color32::WHITE);
    }

    /// The generic file icon with its extension badge (first 4 letters, uppercase).
    pub fn file(&mut self, painter: &Painter, rect: Rect, ext: &str, dark: bool, opacity: f32) {
        let color = ext_color(ext);
        let label: String = ext.chars().take(4).collect::<String>().to_uppercase();
        let key = Key::File { dark, color: [color.r(), color.g(), color.b()], badge: !label.is_empty() };
        let tint = Color32::WHITE.gamma_multiply(opacity);
        self.draw(painter, key, rect, tint);
        if !label.is_empty() {
            // The SVG text is drawn by egui (resvg is built without text support).
            let s = rect.width() / 48.0;
            let center = rect.min + egui::vec2(19.0 * s, 32.0 * s);
            let size = (8.5 * s).max(4.0);
            painter.text(center, Align2::CENTER_CENTER, label, theme::semibold(size), tint);
        }
    }
}
