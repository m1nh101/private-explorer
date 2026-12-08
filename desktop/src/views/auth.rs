//! Password gate: first run sets a password; every app start unlocks
//! with it. Nothing else is shown or loaded while locked.

use crate::app::App;
use crate::bridge::AuthOp;
use crate::theme;
use crate::widgets::{self, Kind};
use eframe::egui::{self, Align2, Id, Key};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    #[default]
    Loading,
    Setup,
    Login,
    Offline,
}

pub struct AuthState {
    pub mode: AuthMode,
    pw: String,
    pw2: String,
    error: Option<String>,
    busy: bool,
    focus_req: bool,
}

impl Default for AuthState {
    fn default() -> Self {
        AuthState { mode: AuthMode::Loading, pw: String::new(), pw2: String::new(), error: None, busy: false, focus_req: true }
    }
}

impl AuthState {
    /// Password configured? Returns true when the app should unlock (never at start).
    pub fn on_status(&mut self, r: Result<bool, String>) -> bool {
        self.mode = match r {
            Ok(false) => AuthMode::Setup,
            Ok(true) => AuthMode::Login,
            Err(e) => {
                tracing::error!("auth status: {e}");
                AuthMode::Offline
            }
        };
        self.focus_req = true;
        false
    }

    /// Result of setup / login. Returns true when unlocked.
    pub fn on_result(&mut self, r: Result<(), String>) -> bool {
        self.busy = false;
        match r {
            Ok(()) => {
                self.pw.clear();
                self.pw2.clear();
                true
            }
            Err(e) => {
                self.error = Some(e);
                self.pw.clear();
                self.focus_req = true;
                false
            }
        }
    }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let p = theme::palette(ctx);
    egui::CentralPanel::default().frame(egui::Frame::new().fill(p.bg)).show(ctx, |_| {});
    let t = super::appear(ctx, "auth", 0.12);
    widgets::backdrop(ctx, "auth-backdrop", theme::rgba(0, 0, 0, 0.25), t, None);
    if app.auth.mode == AuthMode::Loading {
        return;
    }
    let screen = ctx.content_rect();
    let width = 380f32.min(screen.width() - 32.0).max(200.0);
    let top = screen.top() + screen.height() * 0.20;
    egui::Area::new(Id::new("auth-modal"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(egui::pos2(screen.center().x, top - 6.0 * (1.0 - t)))
        .show(ctx, |ui| {
            ui.set_opacity(t);
            widgets::card(p, 12).inner_margin(egui::Margin { left: 20, right: 20, top: 16, bottom: 20 }).show(ui, |ui| {
                let inner = width - 40.0 - 2.0;
                ui.set_width(inner);
                ui.spacing_mut().item_spacing.y = 10.0;
                form(app, ui, inner);
            });
        });
}

fn form(app: &mut App, ui: &mut egui::Ui, w: f32) {
    let p = theme::palette(ui.ctx());
    let st = &mut app.auth;
    if st.mode == AuthMode::Offline {
        ui.label(egui::RichText::new(crate::platform::TITLE).font(theme::semibold(16.0)));
        ui.label(egui::RichText::new("The index could not be opened.").color(p.muted));
        if widgets::button_sized(ui, "Retry", Kind::Primary, true, egui::vec2(8.0, 8.0), Some(w)).clicked() {
            st.mode = AuthMode::Loading;
            app.bridge.auth_status();
        }
        return;
    }
    let setup = st.mode == AuthMode::Setup;
    // Debug builds only: UI automation can pass the password (still verified) through
    // `PE_TEST_PASSWORD`, since synthetic typing is unreliable with input methods.
    #[cfg(debug_assertions)]
    if matches!(st.mode, AuthMode::Login | AuthMode::Setup) && !st.busy && st.error.is_none() && st.pw.is_empty() {
        if let Ok(pw) = std::env::var("PE_TEST_PASSWORD") {
            st.busy = true;
            let op = if setup { AuthOp::Setup } else { AuthOp::Login };
            app.bridge.auth(op, pw, String::new());
            return;
        }
    }
    ui.label(egui::RichText::new(if setup { "Set a password" } else { "Unlock Private Explorer" }).font(theme::semibold(16.0)));
    ui.label(
        egui::RichText::new(if setup {
            "Choose the password that unlocks this app. You will be asked for it every time the app starts."
        } else {
            "Enter your password to continue."
        })
        .font(theme::body(12.0))
        .color(p.muted),
    );
    let pad = egui::vec2(10.0, 8.0);
    let r1 = widgets::text_input(ui, Id::new("auth-pw"), &mut st.pw, "Password", true, w, 14.0, pad);
    let mut submit = r1.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let mut any_focus = r1.has_focus();
    if setup {
        let r2 = widgets::text_input(ui, Id::new("auth-pw2"), &mut st.pw2, "Confirm password", true, w, 14.0, pad);
        if r2.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            submit = true;
        }
        any_focus |= r2.has_focus();
    }
    // Like `autofocus`, and keep it: typing always goes to the form.
    if st.focus_req || (!any_focus && !submit) {
        r1.request_focus();
        st.focus_req = false;
    }
    if let Some(e) = &st.error {
        ui.label(egui::RichText::new(e).color(p.danger));
    }
    let enabled = !st.busy && !st.pw.is_empty();
    let label = if setup { "Set password" } else { "Unlock" };
    if widgets::button_sized(ui, label, Kind::Primary, enabled, egui::vec2(8.0, 8.0), Some(w)).clicked() {
        submit = true;
    }
    if submit && enabled {
        if setup && st.pw.chars().count() < crate::engine::MIN_PASSWORD_LEN {
            st.error = Some("Use at least 4 characters.".into());
            st.focus_req = true;
            return;
        }
        if setup && st.pw != st.pw2 {
            st.error = Some("The passwords do not match.".into());
            st.focus_req = true;
            return;
        }
        st.busy = true;
        st.error = None;
        let op = if setup { AuthOp::Setup } else { AuthOp::Login };
        app.bridge.auth(op, st.pw.clone(), String::new());
    }
}
