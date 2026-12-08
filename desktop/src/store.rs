//! State kept between runs: sort, icon size, volume and
//! video resume positions. Saved through eframe's storage.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const ICON_SIZES: [u32; 4] = [48, 96, 160, 256];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
pub enum SortKey {
    #[default]
    Name,
    Mtime,
    Size,
    Type,
}

impl SortKey {
    pub const ALL: [SortKey; 4] = [SortKey::Name, SortKey::Mtime, SortKey::Size, SortKey::Type];
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Mtime => "Date modified",
            SortKey::Size => "Size",
            SortKey::Type => "Type",
        }
    }
}

pub fn icon_size_label(s: u32) -> &'static str {
    match s {
        48 => "Small icons",
        96 => "Medium icons",
        160 => "Large icons",
        _ => "Extra large icons",
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub sort: SortKey,
    pub desc: bool,
    pub icon_size: u32,
    pub volume: f64,
    /// Player: start the next video in the playlist when one ends.
    pub autoplay_next: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { sort: SortKey::Name, desc: false, icon_size: 96, volume: 1.0, autoplay_next: true }
    }
}

const RESUME_MAX: usize = 300;
const RESUME_MIN_S: f64 = 5.0;
const RESUME_TAIL_S: f64 = 10.0;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ResumePos {
    pub t: f64,
    pub at: i64,
}

/// Video resume positions, keyed `"id:size"`, most recent [`RESUME_MAX`] kept.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Resume(pub HashMap<String, ResumePos>);

/// A position worth coming back to: past the first seconds and not at the very end.
pub fn worth_resuming(t: f64, duration: Option<f64>) -> bool {
    if t < RESUME_MIN_S {
        return false;
    }
    match duration {
        Some(d) if d.is_finite() && d > 0.0 => d - t >= RESUME_TAIL_S.min(d * 0.1),
        _ => true,
    }
}

impl Resume {
    pub fn key(id: i64, size: i64) -> String {
        format!("{id}:{size}")
    }

    pub fn get(&self, key: &str) -> Option<f64> {
        self.0.get(key).map(|p| p.t)
    }

    /// Store (or, with `t` None / not worth resuming, forget) the position of one file.
    pub fn store(&mut self, key: &str, t: Option<f64>, duration: Option<f64>) {
        match t.filter(|t| worth_resuming(*t, duration)) {
            Some(t) => {
                let at = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                self.0.insert(key.to_string(), ResumePos { t, at });
            }
            None => {
                self.0.remove(key);
            }
        }
        if self.0.len() > RESUME_MAX {
            let mut keys: Vec<(i64, String)> = self.0.iter().map(|(k, v)| (v.at, k.clone())).collect();
            keys.sort();
            for (_, k) in keys.into_iter().take(self.0.len() - RESUME_MAX) {
                self.0.remove(&k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_rules() {
        assert!(!worth_resuming(3.0, Some(100.0)));
        assert!(worth_resuming(50.0, Some(100.0)));
        assert!(!worth_resuming(95.0, Some(100.0))); // within 10 s of the end
        assert!(!worth_resuming(28.0, Some(30.0))); // within 10% of a short clip
        assert!(worth_resuming(26.0, Some(30.0)));
        assert!(worth_resuming(10.0, None));
    }
}

/// Window geometry, kept in `window.json` next to eframe's storage. eframe's own
/// `persist_window` records a minimized window as 0×0 at (-32000, -32000), which then
/// reopens as a 64×64 window, so the app tracks the last *normal* geometry itself.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowGeom {
    /// Outer position in points.
    pub x: f32,
    pub y: f32,
    /// Inner size in points.
    pub w: f32,
    pub h: f32,
    pub maximized: bool,
}

pub const MIN_WINDOW: [f32; 2] = [640.0, 420.0];

impl WindowGeom {
    fn path() -> Option<std::path::PathBuf> {
        Some(eframe::storage_dir(crate::platform::APP_ID)?.join("window.json"))
    }

    /// The saved geometry, if it is sane and its top-left area is on a screen now.
    pub fn load() -> Option<WindowGeom> {
        let g: WindowGeom = serde_json::from_slice(&std::fs::read(Self::path()?).ok()?).ok()?;
        (g.w >= MIN_WINDOW[0] && g.h >= MIN_WINDOW[1] && crate::platform::on_screen(g.x + 40.0, g.y + 20.0)).then_some(g)
    }

    pub fn save(&self) {
        if let (Some(p), Ok(json)) = (Self::path(), serde_json::to_vec(self)) {
            let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
            let _ = std::fs::write(p, json);
        }
    }

    /// Geometry from the current viewport; `None` while minimized or not known yet.
    /// When maximized or fullscreen, keeps the previous normal rect and only sets the flag.
    pub fn track(prev: Option<WindowGeom>, vp: &eframe::egui::ViewportInfo) -> Option<WindowGeom> {
        if vp.minimized != Some(false) {
            return prev;
        }
        let maximized = vp.maximized == Some(true) || vp.fullscreen == Some(true);
        if maximized {
            return prev.map(|g| WindowGeom { maximized: true, ..g });
        }
        let (outer, inner) = (vp.outer_rect?, vp.inner_rect?);
        let g = WindowGeom { x: outer.min.x, y: outer.min.y, w: inner.width(), h: inner.height(), maximized: false };
        (g.w >= MIN_WINDOW[0] - 1.0 && g.h >= MIN_WINDOW[1] - 1.0).then_some(g).or(prev)
    }
}
