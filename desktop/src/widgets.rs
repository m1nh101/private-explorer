//! Small widgets: buttons, select, text inputs, `kbd` keys, modal backdrop and card.

use crate::icons::{Glyph, Icons};
use crate::theme::{self, Palette};
use eframe::egui::{
    self, Color32, CornerRadius, FontId, Galley, Id, Rect, Response, Sense, Stroke, StrokeKind, TextEdit,
    Ui, Vec2, WidgetText,
};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Normal,
    Primary,
    Ghost,
    Danger,
}

/// `.btn` (`.primary`, `.ghost`, `.danger`). Disabled buttons draw at 40% opacity.
pub fn button(ui: &mut Ui, text: &str, kind: Kind, enabled: bool) -> Response {
    button_sized(ui, text, kind, enabled, egui::vec2(12.0, 5.0), None)
}

pub fn button_sized(ui: &mut Ui, text: &str, kind: Kind, enabled: bool, pad: Vec2, width: Option<f32>) -> Response {
    let p = theme::palette(ui.ctx());
    let galley = ui.painter().layout_no_wrap(text.to_string(), theme::body(13.0), p.fg);
    let mut size = galley.size() + pad * 2.0 + egui::vec2(2.0, 2.0);
    if let Some(w) = width {
        size.x = w;
    }
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let hovered = enabled && resp.hovered();
        let (mut fill, mut stroke, mut fg) = match kind {
            Kind::Normal | Kind::Danger => (if hovered { p.hover_bg } else { p.bg }, p.border, p.fg),
            Kind::Ghost => (if hovered { p.hover_bg } else { Color32::TRANSPARENT }, Color32::TRANSPARENT, p.fg),
            Kind::Primary => {
                let a = if hovered { brighten(p.accent, 1.08) } else { p.accent };
                (a, a, Color32::WHITE)
            }
        };
        if kind == Kind::Danger && hovered {
            stroke = p.danger;
            fg = p.danger;
        }
        if !enabled {
            fill = fill.gamma_multiply(0.4);
            stroke = stroke.gamma_multiply(0.4);
            fg = fg.gamma_multiply(0.4);
        }
        let painter = ui.painter();
        painter.rect(rect, CornerRadius::same(6), fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
        painter.galley_with_override_text_color(rect.center() - galley.size() / 2.0, galley, fg);
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

pub fn brighten(c: Color32, f: f32) -> Color32 {
    let m = |v: u8| ((v as f32) * f).min(255.0) as u8;
    Color32::from_rgb(m(c.r()), m(c.g()), m(c.b()))
}

/// `.btn.icon`: a 16 px glyph with 5/7 padding, `--bg-3` on hover.
pub fn icon_button(ui: &mut Ui, icons: &mut Icons, g: Glyph, enabled: bool, tooltip: &str) -> Response {
    let p = theme::palette(ui.ctx());
    icon_button_colored(ui, icons, g, enabled, tooltip, p.fg, p.bg3, 16.0)
}

#[allow(clippy::too_many_arguments)]
pub fn icon_button_colored(
    ui: &mut Ui,
    icons: &mut Icons,
    g: Glyph,
    enabled: bool,
    tooltip: &str,
    fg: Color32,
    hover: Color32,
    glyph: f32,
) -> Response {
    let size = egui::vec2(glyph + 14.0 + 2.0, glyph + 10.0 + 2.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    if ui.is_rect_visible(rect) {
        if enabled && resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(6), hover);
        }
        let c = if enabled { fg } else { fg.gamma_multiply(0.4) };
        icons.glyph(ui.painter(), g, Rect::from_center_size(rect.center(), egui::vec2(glyph, glyph)), c);
    }
    let resp = if tooltip.is_empty() { resp } else { resp.on_hover_text(tooltip) };
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// `.link-button`.
pub fn link(ui: &mut Ui, text: &str, color: Color32, font: FontId) -> Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::click());
    let hovered = resp.hovered();
    ui.painter().galley(rect.min, galley, color);
    if hovered {
        let y = rect.bottom() - 1.0;
        ui.painter().hline(rect.x_range(), y, Stroke::new(1.0, color));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// `<kbd>` chip.
pub fn kbd(ui: &mut Ui, text: &str) {
    let p = theme::palette(ui.ctx());
    let galley = ui.painter().layout_no_wrap(text.to_string(), theme::mono(11.0), p.fg);
    let size = galley.size() + egui::vec2(10.0 + 2.0, 4.0 + 3.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect(rect, CornerRadius::same(4), p.bg2, Stroke::new(1.0, p.border), StrokeKind::Inside);
    painter.hline(rect.x_range().shrink(2.0), rect.bottom() - 1.0, Stroke::new(1.0, p.border));
    painter.galley(egui::pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 2.0), galley, p.fg);
}

/// `<code>` chip.
pub fn code(ui: &mut Ui, text: &str) {
    let p = theme::palette(ui.ctx());
    let galley = ui.painter().layout_no_wrap(text.to_string(), theme::mono(12.0), p.fg);
    let size = galley.size() + egui::vec2(8.0, 2.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(3), p.bg3);
    ui.painter().galley(rect.min + egui::vec2(4.0, 1.0), galley, p.fg);
}

/// A bordered text input (`.root-add input`, `.modal.auth input`) with the accent focus outline.
pub fn text_input(
    ui: &mut Ui,
    id: Id,
    text: &mut String,
    hint: &str,
    password: bool,
    width: f32,
    font_size: f32,
    pad: Vec2,
) -> Response {
    let p = theme::palette(ui.ctx());
    let h = font_size * 1.35 + pad.y * 2.0 + 2.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), Sense::hover());
    let inner = rect.shrink2(pad + egui::vec2(1.0, 1.0));
    // A child UI, not `ui.put`: `put` would move the cursor back to `inner`'s right edge,
    // so the next widget would overlap the field's padding.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let resp = child
        .add_sized(
            inner.size(),
            TextEdit::singleline(text)
                .id(id)
                .password(password)
                .frame(false)
                .hint_text(WidgetText::from(hint).color(p.muted))
                .font(theme::body(font_size))
                .text_color(p.fg)
                .vertical_align(egui::Align::Center)
                .desired_width(inner.width()),
        )
        .on_hover_cursor(egui::CursorIcon::Text);
    let painter = ui.painter();
    if resp.has_focus() {
        painter.rect(rect, CornerRadius::same(6), Color32::TRANSPARENT, Stroke::new(1.0, p.border), StrokeKind::Inside);
        painter.rect_stroke(rect.shrink(1.0), CornerRadius::same(5), Stroke::new(2.0, p.accent), StrokeKind::Middle);
    } else {
        painter.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, p.border), StrokeKind::Inside);
    }
    resp
}

/// A `select`-like combo box.
pub fn select<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: &str,
    current: &mut T,
    options: &[(T, &str)],
    tooltip: &str,
) -> bool {
    let p = theme::palette(ui.ctx());
    let label = options.iter().find(|(v, _)| v == current).map(|(_, l)| *l).unwrap_or("");
    let mut changed = false;
    let width = options
        .iter()
        .map(|(_, l)| ui.painter().layout_no_wrap(l.to_string(), theme::body(13.0), p.fg).size().x)
        .fold(0.0, f32::max)
        + 34.0;
    ui.scope(|ui| {
        let s = ui.style_mut();
        s.spacing.button_padding = egui::vec2(6.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        let r = egui::ComboBox::from_id_salt(id)
            .selected_text(label)
            .width(width)
            .show_ui(ui, |ui| {
                for (v, l) in options {
                    if ui.selectable_label(*current == *v, *l).clicked() && *current != *v {
                        *current = *v;
                        changed = true;
                    }
                }
            });
        r.response.on_hover_text(tooltip);
    });
    changed
}

/// Full-window dim layer under a modal (`.modal-backdrop`). Returns true when it was
/// pressed outside `keep` (the dialog rect of the previous frame).
pub fn backdrop(ctx: &egui::Context, id: &str, color: Color32, opacity: f32, keep: Option<Rect>) -> bool {
    let screen = ctx.content_rect();
    let mut pressed = false;
    egui::Area::new(Id::new(id))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(rect, CornerRadius::ZERO, color.gamma_multiply(opacity));
            if resp.is_pointer_button_down_on() || resp.clicked() {
                let pos = ctx.input(|i| i.pointer.press_origin());
                if ctx.input(|i| i.pointer.any_pressed()) && pos.is_some_and(|p| !keep.is_some_and(|k| k.contains(p))) {
                    pressed = true;
                }
            }
        });
    pressed
}

/// The `.modal` / `.spotlight` card: bg, border, radius and the `--shadow`.
pub fn card(p: Palette, radius: u8) -> egui::Frame {
    egui::Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(radius))
        .shadow(theme::shadow(p))
}

/// Draw `galley` truncated from the left with a leading "…" (CSS `direction: rtl` ellipsis).
pub fn elide_left(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let full = ui.painter().layout_no_wrap(text.to_string(), font.clone(), color);
    if full.size().x <= max_width {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    // Smallest cut such that "…" + tail fits.
    while lo < hi {
        let mid = (lo + hi) / 2;
        let s: String = std::iter::once('…').chain(chars[mid..].iter().copied()).collect();
        if ui.painter().layout_no_wrap(s, font.clone(), color).size().x <= max_width {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let s: String = std::iter::once('…').chain(chars[lo..].iter().copied()).collect();
    ui.painter().layout_no_wrap(s, font, color)
}

/// One-line galley truncated at the end with "…".
pub fn elide(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(1.0));
    ui.painter().layout_job(job)
}
