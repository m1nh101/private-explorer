//! Video player: centered modal with a playlist, keyboard control,
//! resume positions and an on-screen display. Frames come from Media Foundation (`video`).

use crate::app::App;
use crate::format;
use crate::icons::Glyph;
use crate::video::{Engine, Surface};
use crate::store::{worth_resuming, Resume};
use crate::theme::{self, player as pc};
use crate::thumbs::{Key as ThumbKey, Thumb};
use crate::widgets;
use eframe::egui::{
    self, epaint::RectShape, Align2, Color32, CornerRadius, Id, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind,
};
use crate::engine::Child;
use std::time::{Duration, Instant};

const SEEK_S: f64 = 5.0;
const OSD_FOR: Duration = Duration::from_millis(1200);
const RESUME_TOAST_FOR: Duration = Duration::from_secs(5);
const SAVE_EVERY: Duration = Duration::from_secs(5);
const CONTROLS_HIDE_AFTER: Duration = Duration::from_millis(2500);

/// Last known position of the current file.
struct Pos {
    key: String,
    t: f64,
    dur: Option<f64>,
    saved: Instant,
}

pub struct Player {
    playlist: Vec<Child>,
    index: usize,
    osd: Option<(String, Instant)>,
    resumed: Option<(f64, Instant)>,
    failed: bool,
    pos: Pos,
    volume: f64,
    muted: bool,
    /// The current file still has to be handed to the engine.
    need_load: bool,
    /// Resume position to apply once the file is loaded.
    pending_resume: Option<f64>,
    fullscreen: bool,
    last_activity: Instant,
    seek_drag: Option<f64>,
    scroll_to_active: bool,
    ended_handled: bool,
    list_scroll: f32,
    list_view_h: f32,
}

impl Player {
    pub fn new(playlist: Vec<Child>, start_id: i64, _resume: &Resume, volume: f64) -> Player {
        let index = playlist.iter().position(|c| c.id == start_id).unwrap_or(0);
        let key = Resume::key(playlist[index].id, playlist[index].size);
        Player {
            playlist,
            index,
            osd: None,
            resumed: None,
            failed: false,
            pos: Pos { key, t: 0.0, dur: None, saved: Instant::now() },
            volume: volume.clamp(0.0, 1.0),
            muted: false,
            need_load: true,
            pending_resume: None,
            fullscreen: false,
            last_activity: Instant::now(),
            seek_drag: None,
            scroll_to_active: true,
            ended_handled: false,
            list_scroll: 0.0,
            list_view_h: 0.0,
        }
    }

    fn cur(&self) -> &Child {
        &self.playlist[self.index]
    }

    pub fn volume(&self) -> f64 {
        self.volume
    }

    /// Save the current position (nothing is known before the file has loaded).
    pub fn save_position(&self, resume: &mut Resume) {
        if let Some(d) = self.pos.dur {
            resume.store(&self.pos.key, Some(self.pos.t), Some(d));
        }
    }

    /// Save and return the id of the last video shown.
    pub fn close(self, resume: &mut Resume) -> i64 {
        self.save_position(resume);
        self.cur().id
    }

    fn flash(&mut self, msg: String) {
        self.osd = Some((msg, Instant::now()));
    }

    fn go_to(&mut self, i: isize, resume: &mut Resume) {
        if i < 0 {
            return self.flash("First video".into());
        }
        if i as usize >= self.playlist.len() {
            return self.flash("Last video".into());
        }
        self.save_position(resume);
        let i = i as usize;
        self.index = i;
        self.pos = Pos { key: Resume::key(self.playlist[i].id, self.playlist[i].size), t: 0.0, dur: None, saved: Instant::now() };
        self.failed = false;
        self.resumed = None;
        self.need_load = true;
        self.pending_resume = None;
        self.scroll_to_active = true;
        self.ended_handled = false;
    }
}

/// Lazily start the video engine (needs the GL context, only available during `update`).
fn engine<'a>(app: &'a mut App, ctx: &egui::Context, frame: &eframe::Frame) -> Result<&'a mut Engine, String> {
    if app.video.is_none() {
        let r = match frame.gl() {
            Some(gl) => {
                let surface = match app.video_surface.take() {
                    Some(s) => Ok(s),
                    None => Surface::new(gl.clone()),
                };
                surface.and_then(|s| {
                    app.video_surface = Some(s);
                    Engine::new(ctx, gl)
                })
            }
            None => Err("OpenGL is not available".into()),
        };
        if let Err(e) = &r {
            tracing::error!("video engine: {e}");
        }
        app.video = Some(r);
    }
    match app.video.as_mut().unwrap() {
        Ok(e) => Ok(e),
        Err(e) => Err(e.clone()),
    }
}

pub fn show(app: &mut App, ctx: &egui::Context, frame: &mut eframe::Frame) {
    let Some(mut pl) = app.player.take() else { return };
    let close = run(app, &mut pl, ctx, frame);
    app.player = Some(pl);
    if close {
        if app.player.as_ref().is_some_and(|p| p.fullscreen) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        app.close_player();
    }
}

/// One frame of the player. Returns true to close it.
fn run(app: &mut App, pl: &mut Player, ctx: &egui::Context, frame: &mut eframe::Frame) -> bool {
    let mut close = false;
    let engine_err = engine(app, ctx, frame).err();
    let path_of = |app: &App, id: i64| app.bridge.core.get(id).ok().flatten().map(|e| e.path);

    // ---- media state ----
    if engine_err.is_none() {
        if pl.need_load {
            pl.need_load = false;
            let id = pl.cur().id;
            match path_of(app, id) {
                Some(path) => {
                    if let Some(s) = &mut app.video_surface {
                        s.clear();
                    }
                    let e = app.video.as_mut().unwrap().as_mut().unwrap();
                    e.set_volume(pl.volume);
                    e.set_muted(pl.muted);
                    e.load(&path);
                    pl.pending_resume = app.resume.get(&pl.pos.key);
                }
                None => pl.failed = true,
            }
        }
        let e = app.video.as_mut().unwrap().as_mut().unwrap();
        let ev = e.poll();
        if ev.failed.is_some() {
            tracing::info!("playback failed: {:?}", ev.failed);
            pl.failed = true;
        }
        if ev.loaded {
            pl.pos.dur = e.duration();
            if let Some(t) = pl.pending_resume.take() {
                if worth_resuming(t, pl.pos.dur) {
                    e.seek_to(t);
                    pl.pos.t = t;
                    pl.resumed = Some((t, Instant::now()));
                }
            }
        }
        if !e.seeking() {
            if let Some(t) = e.time_pos() {
                pl.pos.t = t;
            }
            if let Some(d) = e.duration() {
                pl.pos.dur = Some(d);
            }
        }
        if pl.pos.dur.is_some() && pl.pos.saved.elapsed() > SAVE_EVERY && !e.paused() {
            pl.save_position(&mut app.resume);
            pl.pos.saved = Instant::now();
        }
        if e.eof() && pl.pos.dur.is_some() && !pl.ended_handled {
            pl.ended_handled = true;
            pl.pos.t = pl.pos.dur.unwrap_or(0.0); // watched: forget the position
            if app.prefs.autoplay_next && pl.index + 1 < pl.playlist.len() {
                let next = pl.index as isize + 1;
                pl.go_to(next, &mut app.resume);
            } else {
                pl.save_position(&mut app.resume);
            }
        }
    }

    // ---- keyboard (ignored with Ctrl / Alt) ----
    let events = ctx.input(|i| i.events.clone());
    for ev in events {
        let egui::Event::Key { key, pressed: true, modifiers: m, .. } = ev else { continue };
        if m.ctrl || m.alt || m.command {
            continue;
        }
        pl.last_activity = Instant::now();
        let e = app.video.as_mut().and_then(|r| r.as_mut().ok());
        match key {
            Key::ArrowUp | Key::ArrowDown => {
                let step = if key == Key::ArrowUp { 0.1 } else { -0.1 };
                pl.volume = ((pl.volume + step).clamp(0.0, 1.0) * 100.0).round() / 100.0;
                if pl.volume > 0.0 {
                    pl.muted = false;
                }
                if let Some(e) = e {
                    e.set_volume(pl.volume);
                    e.set_muted(pl.muted);
                }
                pl.flash(format!("Volume {}%", (pl.volume * 100.0).round()));
            }
            Key::ArrowLeft | Key::ArrowRight => {
                let back = key == Key::ArrowLeft;
                if m.shift {
                    let i = pl.index as isize + if back { -1 } else { 1 };
                    pl.go_to(i, &mut app.resume);
                } else if let (Some(e), Some(d)) = (e, pl.pos.dur) {
                    let t = (pl.pos.t + if back { -SEEK_S } else { SEEK_S }).clamp(0.0, d);
                    e.seek_fast(t);
                    pl.pos.t = t;
                    pl.ended_handled = false;
                    pl.flash(format!("{}{}s · {}", if back { "−" } else { "+" }, SEEK_S, format::duration_s(t)));
                }
            }
            Key::Space => {
                if let Some(e) = e {
                    toggle_pause(pl, e, &mut app.resume);
                }
            }
            Key::F => {
                pl.fullscreen = !pl.fullscreen;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(pl.fullscreen));
            }
            Key::Escape => {
                if pl.fullscreen {
                    pl.fullscreen = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                } else {
                    close = true;
                }
            }
            _ => {}
        }
    }
    // Keys used here must not reach other widgets.
    ctx.input_mut(|i| {
        for k in [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::Space, Key::Escape, Key::F] {
            i.consume_key(Modifiers::NONE, k);
            i.consume_key(Modifiers::SHIFT, k);
        }
    });

    // ---- layout ----
    let screen = ctx.content_rect();
    let t = super::appear(ctx, "player", 0.14);
    let panel = if pl.fullscreen {
        screen
    } else {
        let w = 1400f32.min(screen.width() - 48.0).max(200.0);
        let h = 820f32.min(screen.height() - 48.0).max(150.0);
        Rect::from_center_size(screen.center() - egui::vec2(0.0, 6.0 * (1.0 - t)), egui::vec2(w, h))
    };
    let dim = if pl.fullscreen { Color32::BLACK } else { theme::rgba(0, 0, 0, 0.72) };
    if widgets::backdrop(ctx, "player-backdrop", dim, if pl.fullscreen { 1.0 } else { t }, Some(panel)) && !pl.fullscreen {
        close = true;
    }

    egui::Area::new(Id::new("player"))
        .order(egui::Order::Foreground)
        .fixed_pos(panel.min)
        .show(ctx, |ui| {
            ui.set_opacity(if pl.fullscreen { 1.0 } else { t });
            let (rect, _) = ui.allocate_exact_size(panel.size(), Sense::hover());
            let painter = ui.painter();
            if !pl.fullscreen {
                let shadow = egui::Shadow { offset: [0, 24], blur: 64, spread: 0, color: theme::rgba(0, 0, 0, 0.6) };
                painter.add(shadow.as_shape(rect, CornerRadius::same(12)));
                painter.rect(rect, CornerRadius::same(12), pc::BG, Stroke::new(1.0, pc::BORDER), StrokeKind::Inside);
            }
            let (bar, body) = if pl.fullscreen {
                (Rect::NOTHING, rect)
            } else {
                let bar = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 40.0));
                (bar, Rect::from_min_max(egui::pos2(rect.left(), bar.bottom()), rect.max))
            };
            if !pl.fullscreen && top_bar(app, pl, ui, bar) {
                close = true;
            }
            let show_list = !pl.fullscreen && screen.width() >= 760.0;
            let stage = if show_list {
                Rect::from_min_max(body.min, egui::pos2(body.right() - 300.0, body.bottom()))
            } else {
                body
            };
            stage_ui(app, pl, ui, frame, stage, engine_err.as_deref());
            if show_list {
                let list = Rect::from_min_max(egui::pos2(stage.right(), body.top()), body.max);
                playlist(app, pl, ui, list);
            }
        });
    close
}

fn toggle_pause(pl: &mut Player, e: &Engine, resume: &mut Resume) {
    let paused = e.paused();
    if paused && e.eof() {
        e.seek_to(0.0);
        pl.ended_handled = false;
    }
    e.set_paused(!paused);
    if !paused {
        pl.save_position(resume);
        pl.pos.saved = Instant::now();
    }
}

/// Title, "i / n", prev / next / close. Returns true on close.
fn top_bar(app: &mut App, pl: &mut Player, ui: &mut egui::Ui, bar: Rect) -> bool {
    let painter = ui.painter();
    painter.hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, pc::BORDER));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bar.shrink2(egui::vec2(0.0, 0.0)).with_min_x(bar.left() + 14.0).with_max_x(bar.right() - 6.0))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    child.spacing_mut().item_spacing.x = 4.0;
    let mut close = false;
    let n = pl.playlist.len();
    let (fg, hover) = (pc::FG, pc::HOVER);
    if widgets::icon_button_colored(&mut child, &mut app.icons, Glyph::Close, true, "Close (Esc)", fg, hover, 16.0).clicked() {
        close = true;
    }
    if widgets::icon_button_colored(&mut child, &mut app.icons, Glyph::Next, pl.index + 1 < n, "Next video (Shift+Right)", fg, hover, 16.0)
        .clicked()
    {
        let i = pl.index as isize + 1;
        pl.go_to(i, &mut app.resume);
    }
    if widgets::icon_button_colored(&mut child, &mut app.icons, Glyph::Prev, pl.index > 0, "Previous video (Shift+Left)", fg, hover, 16.0)
        .clicked()
    {
        let i = pl.index as isize - 1;
        pl.go_to(i, &mut app.resume);
    }
    child.add_space(4.0);
    child.label(egui::RichText::new(format!("{} / {}", pl.index + 1, n)).font(theme::body(12.0)).color(pc::META));
    let w = child.available_width();
    let name = pl.cur().name.clone();
    let g = widgets::elide(&child, &name, theme::semibold(13.0), fg, w);
    let (r, resp) = child.allocate_exact_size(egui::vec2(w, g.size().y), Sense::hover());
    child.painter().galley(egui::pos2(r.left(), r.center().y - g.size().y / 2.0), g, fg);
    resp.on_hover_text(name);
    close
}

fn stage_ui(app: &mut App, pl: &mut Player, ui: &mut egui::Ui, frame: &mut eframe::Frame, stage: Rect, engine_err: Option<&str>) {
    let painter = ui.painter_at(stage);
    if pl.fullscreen {
        painter.rect_filled(stage, CornerRadius::ZERO, Color32::BLACK);
    } else {
        painter.rect_filled(stage, CornerRadius { sw: 12, ..CornerRadius::ZERO }, Color32::BLACK);
    }
    let resp = ui.interact(stage, Id::new("player-stage"), Sense::click());
    if ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) && resp.hovered() {
        pl.last_activity = Instant::now();
    }

    // Video, fitted into the stage (only the picture is copied, never the bars).
    if let (Some(Ok(e)), Some(surface)) = (&mut app.video, &mut app.video_surface) {
        if let Some(size) = e.video_size() {
            let ppp = ui.ctx().pixels_per_point();
            let (fit, w, h) = fit_px(stage, size, ppp);
            if let Some(tex) = e.render(surface, frame, w, h) {
                let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                painter.image(tex, fit, uv, Color32::WHITE);
            }
        }
        if let Some(after) = e.next_repaint() {
            // egui fires a timed repaint `predicted_dt` (a display frame) early; undo that, or
            // every video frame costs an extra, empty repaint.
            let early = ui.ctx().input(|i| i.predicted_dt).clamp(0.0, 0.05);
            ui.ctx().request_repaint_after(after + Duration::from_secs_f32(early));
        }
    }

    // Errors.
    if let Some(err) = engine_err {
        error_overlay(app, pl, ui, stage, &format!("Video playback is unavailable: {err}."), true);
        return;
    }
    if pl.failed {
        error_overlay(app, pl, ui, stage, "This video can't be played (unsupported format or codec).", true);
        return;
    }

    let Some(Ok(e)) = &app.video else { return };
    let paused = e.paused();
    // A click on the video does not play/pause (only the control-bar button and Space do).
    if resp.double_clicked() {
        pl.fullscreen = !pl.fullscreen;
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(pl.fullscreen));
    }

    // OSD (top right).
    if let Some((msg, at)) = &pl.osd {
        if at.elapsed() < OSD_FOR {
            let g = ui.painter().layout_no_wrap(msg.clone(), theme::body(13.0), Color32::WHITE);
            let r = Align2::RIGHT_TOP.anchor_size(stage.right_top() + egui::vec2(-12.0, 12.0), g.size() + egui::vec2(24.0, 12.0));
            painter.rect_filled(r, CornerRadius::same(8), theme::rgba(0, 0, 0, 0.7));
            painter.galley(r.min + egui::vec2(12.0, 6.0), g, Color32::WHITE);
            ui.ctx().request_repaint_after(OSD_FOR - at.elapsed());
        } else {
            pl.osd = None;
        }
    }

    // "Resumed at m:ss · Start over" (top left).
    if let Some((t, at)) = pl.resumed {
        if at.elapsed() < RESUME_TOAST_FOR {
            let text = format!("Resumed at {}", format::duration_s(t));
            let g = ui.painter().layout_no_wrap(text, theme::body(13.0), Color32::WHITE);
            let link = ui.painter().layout_no_wrap("Start over".into(), theme::body(13.0), pc::LINK);
            let size = egui::vec2(g.size().x + 10.0 + link.size().x + 24.0, g.size().y + 12.0);
            let r = Rect::from_min_size(stage.left_top() + egui::vec2(12.0, 12.0), size);
            painter.rect_filled(r, CornerRadius::same(8), theme::rgba(0, 0, 0, 0.7));
            painter.galley(r.min + egui::vec2(12.0, 6.0), g.clone(), Color32::WHITE);
            let lr = Rect::from_min_size(r.min + egui::vec2(12.0 + g.size().x + 10.0, 6.0), link.size());
            let lresp = ui.interact(lr, Id::new("start-over"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            painter.galley(lr.min, link, pc::LINK);
            if lresp.hovered() {
                painter.hline(lr.x_range(), lr.bottom() - 1.0, Stroke::new(1.0, pc::LINK));
            }
            if lresp.clicked() {
                e.seek_to(0.0);
                pl.pos.t = 0.0;
                app.resume.store(&pl.pos.key, None, None);
                pl.resumed = None;
            }
            ui.ctx().request_repaint_after(RESUME_TOAST_FOR - at.elapsed());
        } else {
            pl.resumed = None;
        }
    }

    // Controls (bottom), auto-hidden while playing.
    let pointer_in = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| stage.contains(p));
    let idle = pl.last_activity.elapsed() > CONTROLS_HIDE_AFTER;
    let visible = paused || pl.seek_drag.is_some() || (pointer_in && !idle);
    let alpha = ui.ctx().animate_bool_with_time(Id::new("controls-visible"), visible, 0.15);
    if visible && !paused {
        ui.ctx().request_repaint_after(CONTROLS_HIDE_AFTER);
    }
    if !visible && pointer_in {
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
    }
    if alpha > 0.0 {
        controls(app, pl, ui, stage, alpha);
    }
}

/// The largest rect with the video's aspect that fits `stage`, centered and snapped to
/// whole pixels, with its size in pixels.
fn fit_px(stage: Rect, [vw, vh]: [u32; 2], ppp: f32) -> (Rect, i32, i32) {
    let (sw, sh) = ((stage.width() * ppp).max(2.0), (stage.height() * ppp).max(2.0));
    let scale = (sw / vw.max(1) as f32).min(sh / vh.max(1) as f32);
    let (w, h) = ((vw as f32 * scale).round().max(2.0), (vh as f32 * scale).round().max(2.0));
    let min = egui::pos2(
        ((stage.left() * ppp + (sw - w) / 2.0).round()) / ppp,
        ((stage.top() * ppp + (sh - h) / 2.0).round()) / ppp,
    );
    (Rect::from_min_size(min, egui::vec2(w / ppp, h / ppp)), w as i32, h as i32)
}

fn controls(app: &mut App, pl: &mut Player, ui: &mut egui::Ui, stage: Rect, alpha: f32) {
    let Some(Ok(e)) = &app.video else { return };
    let h = 52.0;
    let bar = Rect::from_min_max(egui::pos2(stage.left(), stage.bottom() - h), stage.max);
    let painter = ui.painter_at(stage);
    // Gradient shade under the controls.
    let mut mesh = egui::Mesh::default();
    let top = Color32::TRANSPARENT;
    let bottom = theme::rgba(0, 0, 0, 0.65 * alpha);
    let shade = Rect::from_min_max(egui::pos2(stage.left(), stage.bottom() - h - 30.0), stage.max);
    mesh.colored_vertex(shade.left_top(), top);
    mesh.colored_vertex(shade.right_top(), top);
    mesh.colored_vertex(shade.right_bottom(), bottom);
    mesh.colored_vertex(shade.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));

    let white = Color32::WHITE.gamma_multiply(alpha);
    let dur = pl.pos.dur.unwrap_or(0.0);

    // Seek bar.
    let track = Rect::from_min_max(egui::pos2(bar.left() + 14.0, bar.top() + 4.0), egui::pos2(bar.right() - 14.0, bar.top() + 16.0));
    let sresp = ui.interact(track, Id::new("seek"), Sense::click_and_drag());
    let pos_at = |p: Pos2| (((p.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64) * dur;
    if dur > 0.0 {
        if let Some(p) = sresp.interact_pointer_pos() {
            if sresp.dragged() || sresp.is_pointer_button_down_on() {
                pl.seek_drag = Some(pos_at(p));
            }
        }
        if sresp.drag_stopped() || sresp.clicked() {
            if let Some(t) = pl.seek_drag.take().or_else(|| sresp.interact_pointer_pos().map(pos_at)) {
                e.seek_to(t);
                pl.pos.t = t;
                pl.ended_handled = false;
            }
        }
    }
    let shown_t = pl.seek_drag.unwrap_or(pl.pos.t);
    let frac = if dur > 0.0 { (shown_t / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let line = Rect::from_min_max(egui::pos2(track.left(), track.center().y - 2.0), egui::pos2(track.right(), track.center().y + 2.0));
    painter.rect_filled(line, CornerRadius::same(2), theme::rgba(255, 255, 255, 0.3 * alpha));
    let done = Rect::from_min_max(line.min, egui::pos2(line.left() + line.width() * frac, line.bottom()));
    let p = theme::palette(ui.ctx());
    painter.rect_filled(done, CornerRadius::same(2), p.accent.gamma_multiply(alpha));
    if sresp.hovered() || pl.seek_drag.is_some() {
        painter.circle_filled(egui::pos2(done.right(), line.center().y), 6.0, white);
        if let Some(hp) = sresp.hover_pos() {
            let tip = format::duration_s(pos_at(hp));
            let g = ui.painter().layout_no_wrap(tip, theme::body(12.0), Color32::WHITE);
            let r = Align2::CENTER_BOTTOM.anchor_size(egui::pos2(hp.x, track.top() - 4.0), g.size() + egui::vec2(12.0, 6.0));
            painter.rect_filled(r, CornerRadius::same(4), theme::rgba(0, 0, 0, 0.8));
            painter.galley(r.min + egui::vec2(6.0, 3.0), g, Color32::WHITE);
        }
    }
    let sresp = sresp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let _ = sresp;

    // Buttons row.
    let row = Rect::from_min_max(egui::pos2(bar.left() + 8.0, track.bottom() + 2.0), egui::pos2(bar.right() - 8.0, bar.bottom() - 4.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)));
    child.set_opacity(alpha);
    child.spacing_mut().item_spacing.x = 2.0;
    let hover = pc::HOVER;
    let paused = e.paused();
    let play_tip = if paused { "Play (Space)" } else { "Pause (Space)" };
    if widgets::icon_button_colored(&mut child, &mut app.icons, if paused { Glyph::Play } else { Glyph::Pause }, true, play_tip, Color32::WHITE, hover, 16.0)
        .clicked()
    {
        toggle_pause(pl, e, &mut app.resume);
    }
    let vol_glyph = if pl.muted || pl.volume == 0.0 { Glyph::Mute } else { Glyph::Volume };
    if widgets::icon_button_colored(&mut child, &mut app.icons, vol_glyph, true, if pl.muted { "Unmute" } else { "Mute" }, Color32::WHITE, hover, 16.0)
        .clicked()
    {
        pl.muted = !pl.muted;
        e.set_muted(pl.muted);
    }
    // Volume slider.
    let (vr, vresp) = child.allocate_exact_size(egui::vec2(70.0, 20.0), Sense::click_and_drag());
    if let Some(p) = vresp.interact_pointer_pos() {
        if vresp.dragged() || vresp.clicked() || vresp.is_pointer_button_down_on() {
            pl.volume = (((p.x - vr.left()) / vr.width()).clamp(0.0, 1.0) as f64 * 100.0).round() / 100.0;
            pl.muted = false;
            e.set_volume(pl.volume);
            e.set_muted(false);
        }
    }
    let vl = Rect::from_min_max(egui::pos2(vr.left(), vr.center().y - 2.0), egui::pos2(vr.right(), vr.center().y + 2.0));
    child.painter().rect_filled(vl, CornerRadius::same(2), theme::rgba(255, 255, 255, 0.3));
    let v = if pl.muted { 0.0 } else { pl.volume as f32 };
    let vd = Rect::from_min_max(vl.min, egui::pos2(vl.left() + vl.width() * v, vl.bottom()));
    child.painter().rect_filled(vd, CornerRadius::same(2), Color32::WHITE);
    child.painter().circle_filled(egui::pos2(vd.right(), vl.center().y), 5.0, Color32::WHITE);
    child.add_space(10.0);
    let time = format!("{} / {}", format::duration_s(shown_t), if dur > 0.0 { format::duration_s(dur) } else { "--:--".into() });
    child.label(egui::RichText::new(time).font(theme::body(12.0)).color(Color32::WHITE));
    child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let tip = if pl.fullscreen { "Exit full screen (F)" } else { "Full screen (F)" };
        if widgets::icon_button_colored(ui, &mut app.icons, Glyph::Fullscreen, true, tip, Color32::WHITE, hover, 16.0).clicked() {
            pl.fullscreen = !pl.fullscreen;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(pl.fullscreen));
        }
        let on = app.prefs.autoplay_next;
        let (tip, color) = if on { ("Autoplay next: on", Color32::WHITE) } else { ("Autoplay next: off", theme::rgba(255, 255, 255, 0.4)) };
        if widgets::icon_button_colored(ui, &mut app.icons, Glyph::Autoplay, true, tip, color, hover, 16.0).clicked() {
            app.prefs.autoplay_next = !on;
            pl.flash(format!("Autoplay next: {}", if on { "off" } else { "on" }));
        }
    });
}

fn error_overlay(app: &mut App, pl: &mut Player, ui: &mut egui::Ui, stage: Rect, msg: &str, offer_open: bool) {
    let painter = ui.painter_at(stage);
    painter.rect_filled(stage, CornerRadius::ZERO, theme::rgba(0, 0, 0, 0.85));
    let mut child = ui.new_child(
        egui::UiBuilder::new().max_rect(stage.shrink(24.0)).layout(egui::Layout::top_down(egui::Align::Center)),
    );
    child.add_space((stage.height() / 2.0 - 50.0).max(0.0));
    child.label(egui::RichText::new(msg).color(Color32::from_rgb(0xe5, 0xe7, 0xeb)));
    if offer_open {
        child.add_space(12.0);
        if widgets::button(&mut child, "Open in default player", widgets::Kind::Primary, true).clicked() {
            if let Some(path) = app.bridge.core.get(pl.cur().id).ok().flatten().map(|e| e.path) {
                if !crate::platform::shell_open(&path) {
                    pl.flash("Could not open the file".into());
                }
            }
        }
    }
}

fn playlist(app: &mut App, pl: &mut Player, ui: &mut egui::Ui, list: Rect) {
    ui.painter().vline(list.left(), list.y_range(), Stroke::new(1.0, pc::BORDER));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list.shrink(6.0)).layout(egui::Layout::top_down(egui::Align::Min)));
    child.set_clip_rect(list);
    let row_h = 60.0;
    let n = pl.playlist.len();
    let scroll_to = pl.scroll_to_active.then_some(pl.index);
    pl.scroll_to_active = false;
    let mut pick = None;
    let p = theme::palette(child.ctx());
    let mut sa = egui::ScrollArea::vertical().id_salt("playlist").auto_shrink([false, false]);
    if let Some(i) = scroll_to {
        // `scrollIntoView({block: "nearest"})`; the first time, the view height is unknown.
        let (top, s, vh) = (i as f32 * row_h, pl.list_scroll, pl.list_view_h.max(list.height() - 12.0));
        if top < s {
            sa = sa.vertical_scroll_offset(top);
        } else if top + row_h > s + vh {
            sa = sa.vertical_scroll_offset(top + row_h - vh);
        }
    }
    let out = sa.show_rows(&mut child, row_h, n, |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for i in range {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), Sense::click());
            let c = &pl.playlist[i];
            let active = i == pl.index;
            let painter = ui.painter_at(rect);
            if active {
                painter.rect_filled(rect, CornerRadius::same(8), p.accent);
            } else if resp.hovered() {
                painter.rect_filled(rect, CornerRadius::same(8), pc::LIST_HOVER);
            }
            let img = Rect::from_min_size(egui::pos2(rect.left() + 6.0, rect.center().y - 24.0), egui::vec2(72.0, 48.0));
            painter.rect_filled(img, CornerRadius::same(4), Color32::BLACK);
            let key = ThumbKey { id: c.id, px: 96, mtime: c.mtime, size: c.size };
            if let Thumb::Ready(tex) = app.thumbs.get(key) {
                // object-fit: cover.
                let [w, h] = tex.size();
                let (tw, th) = (w as f32, h as f32);
                let (box_a, img_a) = (72.0 / 48.0, tw / th);
                let uv = if img_a > box_a {
                    let f = box_a / img_a;
                    Rect::from_min_max(egui::pos2((1.0 - f) / 2.0, 0.0), egui::pos2((1.0 + f) / 2.0, 1.0))
                } else {
                    let f = img_a / box_a;
                    Rect::from_min_max(egui::pos2(0.0, (1.0 - f) / 2.0), egui::pos2(1.0, (1.0 + f) / 2.0))
                };
                painter.add(RectShape::filled(img, CornerRadius::same(4), Color32::WHITE).with_texture(tex.id(), uv));
            }
            let text_left = img.right() + 10.0;
            let tw = rect.right() - 6.0 - text_left;
            let fg = if active { Color32::WHITE } else { pc::FG };
            let meta_c = if active { theme::rgba(255, 255, 255, 0.8) } else { pc::META };
            let mut job = egui::text::LayoutJob::single_section(
                c.name.clone(),
                egui::TextFormat { font_id: theme::body(13.0), color: fg, ..Default::default() },
            );
            job.wrap = egui::text::TextWrapping { max_width: tw, max_rows: 2, break_anywhere: false, overflow_character: Some('…') };
            let name = ui.painter().layout_job(job);
            let meta = ui.painter().layout_no_wrap(format::size(c.size), theme::body(11.0), meta_c);
            let total = name.size().y + 2.0 + meta.size().y;
            let top = rect.center().y - total / 2.0;
            let nh = name.size().y;
            painter.galley(egui::pos2(text_left, top), name, fg);
            painter.galley(egui::pos2(text_left, top + nh + 2.0), meta, meta_c);
            let resp = resp.on_hover_text(c.name.clone());
            if resp.clicked() && !active {
                pick = Some(i);
            }
            if !active {
                resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            }
        }
    });
    pl.list_scroll = out.state.offset.y;
    pl.list_view_h = out.inner_rect.height();
    if let Some(i) = pick {
        pl.go_to(i as isize, &mut app.resume);
    }
}
