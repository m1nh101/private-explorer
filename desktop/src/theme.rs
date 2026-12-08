//! Colors (light and dark palettes), fonts and egui style.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, Theme,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub bg2: Color32,
    pub bg3: Color32,
    pub fg: Color32,
    pub muted: Color32,
    pub border: Color32,
    pub accent: Color32,
    pub sel_bg: Color32,
    pub sel_border: Color32,
    pub hover_bg: Color32,
    pub focus_ring: Color32,
    pub file_bg: Color32,
    pub file_stroke: Color32,
    pub mark: Color32,
    pub danger: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const LIGHT: Palette = Palette {
    dark: false,
    bg: hex(0xffffff),
    bg2: hex(0xf3f4f6),
    bg3: hex(0xe8eaee),
    fg: hex(0x1c1f24),
    muted: hex(0x6b7280),
    border: hex(0xdfe2e7),
    accent: hex(0x2563eb),
    sel_bg: hex(0xcce4ff),
    sel_border: hex(0x8ec2ff),
    hover_bg: hex(0xe9f3ff),
    focus_ring: hex(0x2563eb),
    file_bg: hex(0xffffff),
    file_stroke: hex(0x9aa3af),
    mark: hex(0xfde68a),
    danger: hex(0xe5484d),
};

pub const DARK: Palette = Palette {
    dark: true,
    bg: hex(0x1b1d21),
    bg2: hex(0x24272c),
    bg3: hex(0x2e3238),
    fg: hex(0xe7e9ec),
    muted: hex(0x9aa1ab),
    border: hex(0x353a41),
    accent: hex(0x5b9bff),
    sel_bg: hex(0x29456b),
    sel_border: hex(0x3f6aa3),
    hover_bg: hex(0x2a3442),
    focus_ring: hex(0x5b9bff),
    file_bg: hex(0x2c3036),
    file_stroke: hex(0x6b7380),
    mark: hex(0x7c5f12),
    danger: hex(0xe5484d),
};

/// Video player colors (fixed dark, as in the CSS).
pub mod player {
    use super::{hex, Color32};
    pub const BG: Color32 = hex(0x111318);
    pub const FG: Color32 = hex(0xe7e9ec);
    pub const META: Color32 = hex(0x9aa1ab);
    pub const LINK: Color32 = hex(0x9cc3ff);
    pub const BORDER: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 20); // rgba(255,255,255,.08)
    pub const HOVER: Color32 = Color32::from_rgba_premultiplied(26, 26, 26, 26); // rgba(255,255,255,.1)
    pub const LIST_HOVER: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18); // rgba(255,255,255,.07)
}

pub fn palette(ctx: &egui::Context) -> Palette {
    if ctx.style().visuals.dark_mode {
        DARK
    } else {
        LIGHT
    }
}

/// `rgba(r,g,b,a)` with `a` in 0..1.
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, (a * 255.0).round() as u8)
}

pub const SEMIBOLD: &str = "semibold";

pub fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Segoe UI (body), Segoe UI Semibold, Consolas, with a CJK font (Microsoft YaHei UI),
/// Segoe UI Symbol and egui's own fonts as fallbacks. Missing files are skipped.
///
/// Row height and baseline come from the first font of a family, so the CJK fallback
/// doesn't change the layout of Latin text.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("Fonts");
    // `index` picks a face inside a .ttc collection.
    //
    // Fonts are memory-mapped, not read: epaint clones `from_owned` bytes into its glyph
    // reader (and again on every atlas rebuild), which held msyh.ttc (~20 MB) twice in
    // private memory. A mapping is file-backed and only the pages touched stay resident.
    let mut load = |name: &str, file: &str, index: u32| -> bool {
        let path = dir.join(file);
        let data = match map_static(&path) {
            Some(bytes) => FontData { index, ..FontData::from_static(bytes) },
            None => match std::fs::read(&path) {
                Ok(bytes) => FontData { index, ..FontData::from_owned(bytes) },
                Err(_) => return false,
            },
        };
        fonts.font_data.insert(name.to_owned(), Arc::new(data));
        true
    };
    let ui = load("segoe", "segoeui.ttf", 0);
    let sb = load("segoe-sb", "seguisb.ttf", 0);
    let sym = load("segoe-sym", "seguisym.ttf", 0);
    let mono = load("consolas", "consola.ttf", 0);
    // Chinese (and kana): Microsoft YaHei UI, else JhengHei UI, else SimSun.
    let cjk = [("msyh.ttc", 1), ("msjh.ttc", 1), ("simsun.ttc", 0)]
        .iter()
        .any(|&(file, index)| load("cjk", file, index));

    let defaults_prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let defaults_mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let with = |first: &[(&str, bool)], rest: &[String]| -> Vec<String> {
        let mut v: Vec<String> = first.iter().filter(|(_, ok)| *ok).map(|(n, _)| n.to_string()).collect();
        if cjk {
            v.push("cjk".into());
        }
        if sym {
            v.push("segoe-sym".into());
        }
        v.extend(rest.iter().cloned());
        v
    };
    fonts.families.insert(FontFamily::Proportional, with(&[("segoe", ui)], &defaults_prop));
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), with(&[("segoe-sb", sb), ("segoe", ui)], &defaults_prop));
    fonts.families.insert(FontFamily::Monospace, with(&[("consolas", mono)], &defaults_mono));
    ctx.set_fonts(fonts);
}

/// Map a read-only file for the rest of the process lifetime (the mapping is leaked on
/// purpose: fonts are installed once and egui needs `'static` bytes).
fn map_static(path: &std::path::Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: system font files are protected and not modified while mapped.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    let map: &'static memmap2::Mmap = Box::leak(Box::new(map));
    Some(&map[..])
}

/// egui style for both themes; the OS theme picks one (`ThemePreference::System`).
pub fn install_style(ctx: &egui::Context) {
    for (theme, p) in [(Theme::Light, LIGHT), (Theme::Dark, DARK)] {
        ctx.style_mut_of(theme, |s| {
            use egui::TextStyle::*;
            s.text_styles = [
                (Small, body(11.0)),
                (Body, body(13.0)),
                (Monospace, mono(12.0)),
                (Button, body(13.0)),
                (Heading, semibold(16.0)),
            ]
            .into();
            s.spacing.item_spacing = egui::vec2(6.0, 6.0);
            s.spacing.button_padding = egui::vec2(12.0, 5.0);
            s.spacing.interact_size.y = 26.0;
            s.spacing.window_margin = Margin::same(16);
            s.spacing.scroll = egui::style::ScrollStyle::thin();
            s.interaction.tooltip_delay = 0.5;
            s.interaction.selectable_labels = false;

            let v = &mut s.visuals;
            *v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
            v.override_text_color = Some(p.fg);
            v.panel_fill = p.bg;
            v.window_fill = p.bg;
            v.extreme_bg_color = p.bg;
            v.faint_bg_color = p.bg2;
            v.code_bg_color = p.bg3;
            v.hyperlink_color = p.accent;
            v.error_fg_color = p.danger;
            v.selection.bg_fill = theme_alpha(p.accent, 0.35);
            v.selection.stroke = Stroke::new(1.0, p.fg);
            v.text_cursor.stroke = Stroke::new(1.5, p.fg);
            v.window_stroke = Stroke::new(1.0, p.border);
            v.window_corner_radius = CornerRadius::same(12);
            v.menu_corner_radius = CornerRadius::same(8);
            v.window_shadow = shadow(p);
            v.popup_shadow = Shadow { offset: [0, 4], blur: 16, spread: 0, color: rgba(0, 0, 0, if p.dark { 0.5 } else { 0.18 }) };
            let r = CornerRadius::same(6);
            for w in [
                &mut v.widgets.noninteractive,
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                w.corner_radius = r;
                w.fg_stroke = Stroke::new(1.0, p.fg);
                w.expansion = 0.0;
            }
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
            v.widgets.noninteractive.bg_fill = p.bg;
            v.widgets.noninteractive.weak_bg_fill = p.bg;
            v.widgets.inactive.bg_fill = p.bg;
            v.widgets.inactive.weak_bg_fill = p.bg;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
            v.widgets.hovered.bg_fill = p.hover_bg;
            v.widgets.hovered.weak_bg_fill = p.hover_bg;
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border);
            v.widgets.active.bg_fill = p.bg3;
            v.widgets.active.weak_bg_fill = p.bg3;
            v.widgets.active.bg_stroke = Stroke::new(1.0, p.border);
            v.widgets.open.bg_fill = p.bg;
            v.widgets.open.weak_bg_fill = p.bg;
            v.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
        });
    }
}

fn theme_alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a * 255.0) as u8)
}

/// `--shadow`.
pub fn shadow(p: Palette) -> Shadow {
    Shadow { offset: [0, 24], blur: 64, spread: 0, color: rgba(0, 0, 0, if p.dark { 0.6 } else { 0.25 }) }
}
