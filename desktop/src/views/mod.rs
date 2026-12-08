//! Screens and overlays.

pub mod auth;
pub mod grid;
pub mod player;
pub mod settings;
pub mod spotlight;
pub mod statusbar;
pub mod toolbar;

use eframe::egui;

/// Fade/pop animation progress (0..1) of an overlay identified by `id`.
pub fn appear(ctx: &egui::Context, id: &str, secs: f32) -> f32 {
    let id = egui::Id::new(("appear", id));
    // Start from 0 the first frame the overlay is shown.
    // (No `ctx` calls inside `data_mut`: the context lock is not re-entrant.)
    let frame = ctx.cumulative_frame_nr();
    let shown = ctx.data_mut(|d| {
        let last: Option<u64> = d.get_temp(id.with("last"));
        d.insert_temp(id.with("last"), frame);
        last.is_some_and(|l| l + 1 >= frame)
    });
    if !shown {
        ctx.animate_value_with_time(id, 0.0, 0.0);
    }
    ctx.animate_value_with_time(id, 1.0, secs)
}
