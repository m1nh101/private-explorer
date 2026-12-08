//! Video playback through Windows Media Foundation (no external DLL).
//!
//! `IMFMediaEngine` runs in frame-server mode on a D3D11 device: it decodes with DXVA,
//! plays the audio and keeps A/V sync. On each UI frame we ask it whether a new frame is due
//! and, only then, have it scale and convert that frame (GPU video processor) into a BGRA
//! D3D11 texture at the size it is shown. That texture reaches GL either in place through
//! `WGL_NV_DX_interop2` and a framebuffer blit, or through the CPU (staging copy + upload)
//! when the driver can't share it. It lands in the GL texture egui draws (`Surface`), so the
//! controls are painted over the video.
//!
//! Everything but `Surface` lives in `Engine`, which exists only while the player is open.

#[cfg(all(test, windows))]
mod bench;
#[cfg(windows)]
mod d3d;
#[cfg(windows)]
mod interop;
#[cfg(windows)]
mod mf;

use eframe::egui;
use eframe::glow::{self, HasContext};
use std::sync::Arc;

#[cfg(windows)]
pub use imp::Engine;
#[cfg(not(windows))]
pub use stub::Engine;

/// What happened since the last poll.
#[derive(Debug, Default)]
pub struct Events {
    pub loaded: bool,
    pub failed: Option<String>,
}

/// The GL texture video frames land in and egui draws. It outlives `Engine` and is created
/// once: eframe can't unregister a native texture, so the same id is reused for every
/// player session and the storage is shrunk to 1×1 in between (`release`).
pub struct Surface {
    gl: Arc<glow::Context>,
    tex: glow::Texture,
    fbo: glow::Framebuffer,
    size: [i32; 2],
    texture_id: Option<egui::TextureId>,
}

impl Surface {
    /// Must run with the GL context current (in `update`).
    pub fn new(gl: Arc<glow::Context>) -> Result<Surface, String> {
        unsafe {
            let tex = gl.create_texture()?;
            let fbo = match gl.create_framebuffer() {
                Ok(f) => f,
                Err(e) => {
                    gl.delete_texture(tex);
                    return Err(e);
                }
            };
            Ok(Surface { gl, tex, fbo, size: [0, 0], texture_id: None })
        }
    }

    /// (Re)allocate the texture storage at `w`×`h` and clear it to black.
    fn alloc(&mut self, w: i32, h: i32) {
        let gl = &self.gl;
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.tex), 0);
        }
        self.size = [w, h];
        self.clear();
    }

    /// Black the surface (between files, so the last frame of the previous one does not show).
    pub fn clear(&mut self) {
        if self.size == [0, 0] {
            return;
        }
        unsafe {
            // egui leaves the scissor test on after painting; it would clip the clear.
            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
    }

    /// Upload a top-down BGRA image (`pitch` bytes per row) of the surface's size.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn upload_bgra(&mut self, data: &[u8], pitch: usize) {
        let [w, h] = self.size;
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            self.gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, (pitch / 4) as i32);
            self.gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                w,
                h,
                glow::BGRA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(data)),
            );
            self.gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            self.gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }

    /// Free the window-sized storage (keeps a 1×1 texture so the registered id stays valid).
    pub fn release(&mut self) {
        if self.size != [0, 0] {
            self.alloc(1, 1);
            self.size = [0, 0];
        }
    }

    /// The egui id of the texture (registered on first use).
    fn texture_id(&mut self, frame: &mut eframe::Frame) -> egui::TextureId {
        // Registered once; later size changes re-specify the same GL texture.
        *self.texture_id.get_or_insert_with(|| frame.register_native_glow_texture(self.tex))
    }
}

impl Drop for Surface {
    /// Must run with the GL context current (on exit).
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_framebuffer(self.fbo);
            // The texture belongs to egui once registered.
            if self.texture_id.is_none() {
                self.gl.delete_texture(self.tex);
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{d3d, interop, mf, Events, Surface};
    use eframe::egui;
    use eframe::glow;
    use std::sync::Arc;
    use std::time::Duration;
    use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ};

    /// The D3D texture frames are transferred into, at the size they are shown.
    struct Target {
        tex: ID3D11Texture2D,
        size: [i32; 2],
        /// Registered with GL (zero-copy path).
        shared: Option<interop::Shared>,
        /// CPU-readable copy (fallback path), made on first use.
        staging: Option<ID3D11Texture2D>,
    }

    /// One playback session: the media engine, its D3D11 device and the GL sharing state.
    /// Dropped when the player closes, which frees the decoder, audio output and all
    /// video memory. Create and drop it with the GL context current (in `update`).
    pub struct Engine {
        media: mf::Media,
        gl: Arc<glow::Context>,
        target: Option<Target>,
        /// `None`: frames go through the CPU.
        interop: Option<interop::Interop>,
        device: d3d::Device,
        /// A frame is due (new, or after a seek, load or resize) but not on the surface yet.
        pending: bool,
        last_pts: Option<i64>,
        frame_dur: Option<Duration>,
        load_error: Option<String>,
        /// Renders / new frames / presents since `stats_at` (logged at debug level).
        stats: [u32; 3],
        /// Time in `render` / in `present`, µs.
        stats_us: [u64; 3],
        stats_at: std::time::Instant,
    }

    impl Engine {
        pub fn new(ctx: &egui::Context, gl: &Arc<glow::Context>) -> Result<Engine, String> {
            let device = d3d::Device::new().map_err(|e| format!("Direct3D 11 video device: {}", e.message().trim()))?;
            let wake_ctx = ctx.clone();
            let media = mf::Media::new(&device, Arc::new(move || wake_ctx.request_repaint()))?;
            let interop = if std::env::var_os("PE_VIDEO_CPU_COPY").is_some() {
                tracing::info!("video: PE_VIDEO_CPU_COPY set; frames are copied through the CPU");
                None
            } else {
                interop::Interop::open(&device.device)
            };
            if interop.is_some() {
                tracing::info!("video: zero-copy D3D11 → GL sharing (WGL_NV_DX_interop2)");
            }
            Ok(Engine {
                media,
                gl: gl.clone(),
                target: None,
                interop,
                device,
                pending: false,
                last_pts: None,
                frame_dur: None,
                load_error: None,
                stats: [0; 3],
                stats_us: [0; 3],
                stats_at: std::time::Instant::now(),
            })
        }

        pub fn load(&mut self, path: &str) {
            self.pending = false;
            self.last_pts = None;
            self.load_error = self.media.open(path).err();
        }

        /// Exact seek (seek bar, "Start over", resume).
        pub fn seek_to(&self, t: f64) {
            self.media.seek(t);
        }

        /// Key-frame seek (arrow keys): fast, lands within a GOP of `t`.
        pub fn seek_fast(&self, t: f64) {
            self.media.seek_fast(t);
        }

        pub fn time_pos(&self) -> Option<f64> {
            Some(self.media.time()).filter(|t| t.is_finite())
        }

        pub fn duration(&self) -> Option<f64> {
            Some(self.media.duration()).filter(|d| d.is_finite() && *d > 0.0)
        }

        /// Ended counts as paused: the Play button shows, and Space starts over.
        pub fn paused(&self) -> bool {
            self.media.is_paused() || self.media.is_ended()
        }

        pub fn playing(&self) -> bool {
            !self.paused()
        }

        pub fn eof(&self) -> bool {
            self.media.is_ended()
        }

        pub fn seeking(&self) -> bool {
            self.media.is_seeking()
        }

        pub fn set_paused(&self, p: bool) {
            if p {
                self.media.pause()
            } else {
                self.media.play()
            }
        }

        pub fn set_muted(&self, m: bool) {
            self.media.set_muted(m);
        }

        /// `v` in 0..1 on the same cubic curve mpv used, so loudness feels linear.
        pub fn set_volume(&self, v: f64) {
            let v = v.clamp(0.0, 1.0);
            self.media.set_volume(v * v * v);
        }

        /// Display size of the video, once known (none for audio-only files).
        pub fn video_size(&self) -> Option<[u32; 2]> {
            self.media.video_size()
        }

        pub fn poll(&mut self) -> Events {
            let mut ev = Events { failed: self.load_error.take(), ..Default::default() };
            for e in self.media.take_events() {
                match e {
                    mf::Event::Loaded => {
                        ev.loaded = true;
                        self.pending = true;
                    }
                    mf::Event::Seeked => self.pending = true,
                    mf::Event::Failed(m) => ev.failed = Some(m),
                    mf::Event::CanPlay | mf::Event::Ended => {}
                }
            }
            ev
        }

        /// When to look for the next frame. MF has no frame callback in frame-server mode, so
        /// the UI wakes when the next frame is due by the media clock: one repaint per video
        /// frame, not per display refresh, and none while paused. This matters beyond the
        /// frames themselves: repainting at the display rate makes the GL driver busy-wait in
        /// `SwapBuffers` under vsync (measured: ~95% of a core at 60 Hz vs ~13% at 30 Hz).
        pub fn next_repaint(&self) -> Option<Duration> {
            const SOON: Duration = Duration::from_millis(8);
            let has_video = self.video_size().is_some();
            if (self.pending && has_video) || self.seeking() {
                return Some(SOON);
            }
            if !self.playing() {
                return None;
            }
            if !has_video {
                return Some(Duration::from_millis(250)); // audio only: just the clock
            }
            let (Some(pts), Some(d)) = (self.last_pts, self.frame_dur) else { return Some(SOON) };
            let due = pts as f64 / 1e7 + d.as_secs_f64();
            // 4 ms late rather than early: a wake before the frame is due is a wasted repaint
            // and swap. (The caller must undo egui's own early firing; see `player.rs`.)
            let wait = (due - self.media.time()).max(0.0) + 0.004;
            Some(Duration::from_secs_f64(wait).clamp(Duration::from_millis(4), Duration::from_millis(50)))
        }

        fn note_pts(&mut self, pts: i64) {
            if let Some(last) = self.last_pts {
                let d = pts - last; // 100 ns units; ignore seeks and stalls
                if d > 0 && d < 2_000_000 {
                    self.frame_dur = Some(Duration::from_nanos(d as u64 * 100));
                }
            }
            self.last_pts = Some(pts);
        }

        fn make_target(&mut self, w: i32, h: i32) -> Option<Target> {
            let tex = match self.device.target(w as u32, h as u32) {
                Ok(t) => t,
                Err(e) => {
                    tracing::warn!("video: target texture {w}x{h}: {e}");
                    return None;
                }
            };
            let shared = self.interop.as_ref().and_then(|i| i.register(&self.gl, &tex));
            if shared.is_none() && self.interop.is_some() {
                self.interop = None; // registration fails for good; use the CPU path
            }
            Some(Target { tex, size: [w, h], shared, staging: None })
        }

        fn drop_target(&mut self) {
            if let Some(t) = self.target.take() {
                if let (Some(i), Some(s)) = (&self.interop, t.shared) {
                    i.unregister(&self.gl, s);
                }
            }
        }

        /// Copy the target into the surface. False if that failed (retried next frame).
        fn present(&mut self, surface: &mut Surface) -> bool {
            let Some(t) = &mut self.target else { return false };
            let [w, h] = t.size;
            if let (Some(i), Some(s)) = (&self.interop, &mut t.shared) {
                return i.blit(&self.gl, s, surface.fbo, w, h);
            }
            if t.staging.is_none() {
                t.staging = self.device.staging(w as u32, h as u32).ok();
            }
            let Some(staging) = &t.staging else { return false };
            let ctx = &self.device.context;
            unsafe {
                ctx.CopyResource(staging, &t.tex);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                if ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).is_err() {
                    return false;
                }
                let pitch = m.RowPitch as usize;
                let len = pitch * (h as usize - 1) + w as usize * 4;
                surface.upload_bgra(std::slice::from_raw_parts(m.pData as *const u8, len), pitch);
                ctx.Unmap(staging, 0);
            }
            true
        }

        /// Bring the surface up to date at `w`×`h` pixels (the fitted video size) when a new
        /// frame is due or the size changed, and return the texture to draw.
        pub fn render(&mut self, surface: &mut Surface, frame: &mut eframe::Frame, w: i32, h: i32) -> Option<egui::TextureId> {
            let (w, h) = (w.clamp(2, 8192), h.clamp(2, 8192));
            if surface.size != [w, h] {
                surface.alloc(w, h);
            }
            if self.target.as_ref().is_none_or(|t| t.size != [w, h]) {
                self.drop_target();
                self.target = self.make_target(w, h);
                self.pending = true;
            }
            self.stats[0] += 1;
            self.stats_us[2] += (frame.info().cpu_usage.unwrap_or(0.0) * 1e6) as u64;
            let t_render = std::time::Instant::now();
            if let Some(pts) = self.media.tick() {
                self.stats[1] += 1;
                self.note_pts(pts);
                self.pending = true;
            }
            if self.pending {
                if let Some(t) = &self.target {
                    // Fails until the first frame is decoded; then it's retried.
                    if self.media.transfer(&t.tex, w as u32, h as u32).is_ok() {
                        let t = std::time::Instant::now();
                        self.pending = !self.present(surface);
                        self.stats_us[1] += t.elapsed().as_micros() as u64;
                        self.stats[2] += u32::from(!self.pending);
                    }
                }
            }
            self.stats_us[0] += t_render.elapsed().as_micros() as u64;
            if self.stats_at.elapsed() >= Duration::from_secs(5) {
                let [r, f, p] = std::mem::take(&mut self.stats);
                let [ru, pu, uu] = std::mem::take(&mut self.stats_us);
                tracing::debug!(
                    "video: last 5 s: {r} renders ({} ms), {f} new frames, {p} presented ({} ms), egui update {} ms, next wake {:?}",
                    ru / 1000,
                    pu / 1000,
                    uu / 1000,
                    self.next_repaint()
                );
                self.stats_at = std::time::Instant::now();
            }
            Some(surface.texture_id(frame))
        }
    }

    impl Drop for Engine {
        /// Must run with the GL context current. Stop MF first (it writes into the target),
        /// then release the GL registrations; the fields drop afterwards.
        fn drop(&mut self) {
            self.media.shutdown();
            self.drop_target();
        }
    }
}

#[cfg(not(windows))]
mod stub {
    use super::{Events, Surface};
    use eframe::{egui, glow};
    use std::sync::Arc;
    use std::time::Duration;

    enum Never {}

    /// Video playback needs Media Foundation; elsewhere `new` fails and the player shows why.
    pub struct Engine(Never);

    impl Engine {
        pub fn new(_ctx: &egui::Context, _gl: &Arc<glow::Context>) -> Result<Engine, String> {
            Err("video playback is only available on Windows".into())
        }
        pub fn load(&mut self, _: &str) { match self.0 {} }
        pub fn seek_to(&self, _: f64) { match self.0 {} }
        pub fn seek_fast(&self, _: f64) { match self.0 {} }
        pub fn time_pos(&self) -> Option<f64> { match self.0 {} }
        pub fn duration(&self) -> Option<f64> { match self.0 {} }
        pub fn paused(&self) -> bool { match self.0 {} }
        pub fn playing(&self) -> bool { match self.0 {} }
        pub fn eof(&self) -> bool { match self.0 {} }
        pub fn seeking(&self) -> bool { match self.0 {} }
        pub fn set_paused(&self, _: bool) { match self.0 {} }
        pub fn set_muted(&self, _: bool) { match self.0 {} }
        pub fn set_volume(&self, _: f64) { match self.0 {} }
        pub fn video_size(&self) -> Option<[u32; 2]> { match self.0 {} }
        pub fn poll(&mut self) -> Events { match self.0 {} }
        pub fn next_repaint(&self) -> Option<Duration> { match self.0 {} }
        pub fn render(&mut self, _: &mut Surface, _: &mut eframe::Frame, _: i32, _: i32) -> Option<egui::TextureId> {
            match self.0 {}
        }
    }
}
