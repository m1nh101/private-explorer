//! Video playback through libmpv (`mpv-2.dll`), loaded at runtime so the app still runs
//! without it. mpv decodes (hardware when possible) and renders through its OpenGL render
//! API into a framebuffer whose texture egui draws, so controls can be drawn over it.
//!
//! Only the handful of C functions the player needs are bound (client API 2.x).

use eframe::egui;
use eframe::glow::{self, HasContext};
use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::{Arc, OnceLock};

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct OpenGlInitParams {
    get_proc_address: unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char) -> *mut c_void,
    get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
struct OpenGlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

const RENDER_PARAM_INVALID: c_int = 0;
const RENDER_PARAM_API_TYPE: c_int = 1;
const RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const RENDER_PARAM_OPENGL_FBO: c_int = 3;
const RENDER_PARAM_FLIP_Y: c_int = 4;
const RENDER_UPDATE_FRAME: u64 = 1;

const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;

const EVENT_NONE: c_int = 0;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const END_FILE_REASON_ERROR: c_int = 4;

type Handle = *mut c_void;
type RenderCtx = *mut c_void;
type Callback = unsafe extern "C" fn(*mut c_void);

struct Api {
    _lib: Library,
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, f64) -> *mut MpvEvent,
    set_wakeup_callback: unsafe extern "C" fn(Handle, Option<Callback>, *mut c_void),
    terminate_destroy: unsafe extern "C" fn(Handle),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    render_create: unsafe extern "C" fn(*mut RenderCtx, Handle, *mut RenderParam) -> c_int,
    render_set_update_callback: unsafe extern "C" fn(RenderCtx, Option<Callback>, *mut c_void),
    render_update: unsafe extern "C" fn(RenderCtx) -> u64,
    render_render: unsafe extern "C" fn(RenderCtx, *mut RenderParam) -> c_int,
    render_free: unsafe extern "C" fn(RenderCtx),
}

/// libmpv stays loaded once opened: mpv instances are created and destroyed per player
/// session, but unloading the DLL itself is not safe (its threading runtime registers
/// TLS destructors and atexit handlers) and its code pages are file-backed anyway.
static API: OnceLock<Result<Api, String>> = OnceLock::new();

impl Api {
    fn get() -> Result<&'static Api, String> {
        API.get_or_init(Api::load).as_ref().map_err(Clone::clone)
    }

    fn load() -> Result<Api, String> {
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Some(p) = std::env::var_os("PE_MPV_DLL") {
            candidates.push(p.into());
        }
        if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
            candidates.push(dir.join("mpv-2.dll"));
            candidates.push(dir.join("libmpv-2.dll"));
        }
        candidates.push("mpv-2.dll".into());
        candidates.push("libmpv-2.dll".into());
        let mut last = String::new();
        for c in &candidates {
            match unsafe { Library::new(c) } {
                Ok(lib) => return Self::bind(lib).map_err(|e| format!("{}: {e}", c.display())),
                Err(e) => last = format!("{}: {e}", c.display()),
            }
        }
        tracing::warn!("libmpv not loaded; last attempt {last}");
        Err("mpv-2.dll was not found next to the app".into())
    }

    fn bind(lib: Library) -> Result<Api, libloading::Error> {
        unsafe {
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes())?
                };
            }
            Ok(Api {
                create: sym!("mpv_create"),
                initialize: sym!("mpv_initialize"),
                set_option_string: sym!("mpv_set_option_string"),
                command: sym!("mpv_command"),
                set_property: sym!("mpv_set_property"),
                get_property: sym!("mpv_get_property"),
                wait_event: sym!("mpv_wait_event"),
                set_wakeup_callback: sym!("mpv_set_wakeup_callback"),
                terminate_destroy: sym!("mpv_terminate_destroy"),
                error_string: sym!("mpv_error_string"),
                render_create: sym!("mpv_render_context_create"),
                render_set_update_callback: sym!("mpv_render_context_set_update_callback"),
                render_update: sym!("mpv_render_context_update"),
                render_render: sym!("mpv_render_context_render"),
                render_free: sym!("mpv_render_context_free"),
                _lib: lib,
            })
        }
    }

    fn err(&self, code: c_int) -> String {
        unsafe { CStr::from_ptr((self.error_string)(code)).to_string_lossy().into_owned() }
    }
}

/// OpenGL function lookup for mpv: `wglGetProcAddress`, then `opengl32.dll` exports
/// (GL 1.1 functions are only exported, never returned by wglGetProcAddress).
unsafe extern "C" fn get_proc_address(_ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    #[cfg(windows)]
    {
        use std::sync::OnceLock;
        type WglGetProcAddress = unsafe extern "system" fn(*const c_char) -> *mut c_void;
        static GL: OnceLock<Option<Library>> = OnceLock::new();
        let Some(lib) = GL.get_or_init(|| unsafe { Library::new("opengl32.dll") }.ok()) else {
            return std::ptr::null_mut();
        };
        unsafe {
            if let Ok(wgl) = lib.get::<WglGetProcAddress>(b"wglGetProcAddress\0") {
                let p = wgl(name);
                let v = p as isize;
                if !(-1..=3).contains(&v) {
                    return p;
                }
            }
            match lib.get::<*mut c_void>(CStr::from_ptr(name).to_bytes_with_nul()) {
                Ok(s) => *s,
                Err(_) => std::ptr::null_mut(),
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        std::ptr::null_mut()
    }
}

unsafe extern "C" fn wake(ctx: *mut c_void) {
    let ctx = unsafe { &*(ctx as *const egui::Context) };
    ctx.request_repaint();
}

/// What happened since the last poll.
#[derive(Debug, Default)]
pub struct Events {
    pub loaded: bool,
    pub failed: Option<String>,
}

/// The GL texture mpv renders into and egui draws. It outlives `Engine` and is created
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
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
    }

    /// Black the surface (between files, so the last frame of the previous one does not show).
    pub fn clear(&mut self) {
        if self.size == [0, 0] {
            return;
        }
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
    }

    /// Free the window-sized storage (keeps a 1×1 texture so the registered id stays valid).
    pub fn release(&mut self) {
        if self.size != [0, 0] {
            self.alloc(1, 1);
            self.size = [0, 0];
        }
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

/// One mpv instance with its render context. Dropped when the player closes, which frees
/// the decoder, demuxer, audio output and mpv's GL resources.
pub struct Engine {
    api: &'static Api,
    mpv: Handle,
    render: RenderCtx,
    wake_ctx: *mut egui::Context,
}

impl Engine {
    /// Load libmpv and create a player. Must run with the GL context current (in `update`).
    pub fn new(ctx: &egui::Context) -> Result<Engine, String> {
        let api = Api::get()?;
        unsafe {
            let mpv = (api.create)();
            if mpv.is_null() {
                return Err("mpv_create failed".into());
            }
            let opt = |k: &str, v: &str| {
                let (k, v) = (CString::new(k).unwrap(), CString::new(v).unwrap());
                let r = (api.set_option_string)(mpv, k.as_ptr(), v.as_ptr());
                if r < 0 {
                    tracing::warn!("mpv option {k:?}={v:?}: {}", api.err(r));
                }
            };
            opt("config", "no");
            opt("vo", "libmpv");
            opt("hwdec", "auto-safe");
            opt("keep-open", "yes");
            opt("idle", "yes");
            opt("osc", "no");
            opt("input-default-bindings", "no");
            opt("input-vo-keyboard", "no");
            opt("terminal", "no");
            opt("ytdl", "no");
            opt("audio-client-name", "Private Explorer");
            opt("volume-max", "100");
            // Bound the demuxer's packet queues (defaults: 150 MiB ahead, 50 MiB back);
            // seeking in local files is cheap, so a back buffer buys nothing.
            opt("demuxer-max-bytes", "32MiB");
            opt("demuxer-max-back-bytes", "0");
            let r = (api.initialize)(mpv);
            if r < 0 {
                (api.terminate_destroy)(mpv);
                return Err(format!("mpv_initialize: {}", api.err(r)));
            }

            let wake_ctx = Box::into_raw(Box::new(ctx.clone()));
            (api.set_wakeup_callback)(mpv, Some(wake), wake_ctx as *mut c_void);

            let mut init = OpenGlInitParams { get_proc_address, get_proc_address_ctx: std::ptr::null_mut() };
            let api_type = CString::new("opengl").unwrap();
            let mut params = [
                RenderParam { kind: RENDER_PARAM_API_TYPE, data: api_type.as_ptr() as *mut c_void },
                RenderParam { kind: RENDER_PARAM_OPENGL_INIT_PARAMS, data: &mut init as *mut _ as *mut c_void },
                RenderParam { kind: RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
            ];
            let mut render: RenderCtx = std::ptr::null_mut();
            let r = (api.render_create)(&mut render, mpv, params.as_mut_ptr());
            if r < 0 {
                (api.set_wakeup_callback)(mpv, None, std::ptr::null_mut());
                (api.terminate_destroy)(mpv);
                drop(Box::from_raw(wake_ctx));
                return Err(format!("mpv render context: {}", api.err(r)));
            }
            (api.render_set_update_callback)(render, Some(wake), wake_ctx as *mut c_void);
            Ok(Engine { api, mpv, render, wake_ctx })
        }
    }

    fn command(&self, args: &[&str]) {
        let owned: Vec<CString> = args.iter().map(|a| CString::new(*a).unwrap_or_default()).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let r = unsafe { (self.api.command)(self.mpv, ptrs.as_ptr()) };
        if r < 0 {
            tracing::debug!("mpv {:?}: {}", args, self.api.err(r));
        }
    }

    pub fn load(&self, path: &str) {
        self.command(&["loadfile", path, "replace"]);
        self.set_flag("pause", false);
    }

    pub fn seek_to(&self, t: f64) {
        self.command(&["seek", &format!("{t:.3}"), "absolute"]);
    }

    fn get_double(&self, name: &str) -> Option<f64> {
        let n = CString::new(name).unwrap();
        let mut v = 0f64;
        let r = unsafe { (self.api.get_property)(self.mpv, n.as_ptr(), FORMAT_DOUBLE, &mut v as *mut f64 as *mut c_void) };
        (r >= 0).then_some(v)
    }

    fn get_flag(&self, name: &str) -> Option<bool> {
        let n = CString::new(name).unwrap();
        let mut v: c_int = 0;
        let r = unsafe { (self.api.get_property)(self.mpv, n.as_ptr(), FORMAT_FLAG, &mut v as *mut c_int as *mut c_void) };
        (r >= 0).then_some(v != 0)
    }

    pub fn set_flag(&self, name: &str, v: bool) {
        let n = CString::new(name).unwrap();
        let mut v: c_int = v as c_int;
        unsafe { (self.api.set_property)(self.mpv, n.as_ptr(), FORMAT_FLAG, &mut v as *mut c_int as *mut c_void) };
    }

    pub fn set_double(&self, name: &str, v: f64) {
        let n = CString::new(name).unwrap();
        let mut v = v;
        unsafe { (self.api.set_property)(self.mpv, n.as_ptr(), FORMAT_DOUBLE, &mut v as *mut f64 as *mut c_void) };
    }

    pub fn time_pos(&self) -> Option<f64> {
        self.get_double("time-pos")
    }

    pub fn duration(&self) -> Option<f64> {
        self.get_double("duration").filter(|d| *d > 0.0)
    }

    pub fn paused(&self) -> bool {
        self.get_flag("pause").unwrap_or(true)
    }

    pub fn eof(&self) -> bool {
        self.get_flag("eof-reached").unwrap_or(false)
    }

    pub fn seeking(&self) -> bool {
        self.get_flag("seeking").unwrap_or(false)
    }

    pub fn set_volume(&self, v: f64) {
        self.set_double("volume", (v * 100.0).clamp(0.0, 100.0));
    }

    pub fn poll(&self) -> Events {
        let mut ev = Events::default();
        loop {
            let e = unsafe { &*(self.api.wait_event)(self.mpv, 0.0) };
            match e.event_id {
                EVENT_NONE => break,
                EVENT_FILE_LOADED => ev.loaded = true,
                EVENT_END_FILE if !e.data.is_null() => {
                    let end = unsafe { &*(e.data as *const EndFile) };
                    if end.reason == END_FILE_REASON_ERROR {
                        ev.failed = Some(self.api.err(end.error));
                    }
                }
                _ => {}
            }
        }
        ev
    }

    /// Render the current frame into `surface` at `w`×`h` pixels (when mpv has a new one or
    /// the size changed) and return the texture to draw. Call from `update` (GL context current).
    pub fn render(&mut self, surface: &mut Surface, frame: &mut eframe::Frame, w: i32, h: i32) -> Option<egui::TextureId> {
        let (w, h) = (w.max(16), h.max(16));
        let resized = surface.size != [w, h];
        if resized {
            surface.alloc(w, h);
            surface.size = [w, h];
        }
        unsafe {
            let flags = (self.api.render_update)(self.render);
            if resized || flags & RENDER_UPDATE_FRAME != 0 {
                let mut fbo = OpenGlFbo { fbo: surface.fbo.0.get() as c_int, w, h, internal_format: 0 };
                let mut flip: c_int = 0;
                let mut params = [
                    RenderParam { kind: RENDER_PARAM_OPENGL_FBO, data: &mut fbo as *mut _ as *mut c_void },
                    RenderParam { kind: RENDER_PARAM_FLIP_Y, data: &mut flip as *mut _ as *mut c_void },
                    RenderParam { kind: RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
                ];
                (self.api.render_render)(self.render, params.as_mut_ptr());
                surface.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            }
        }
        if surface.texture_id.is_none() {
            // Registered once; later size changes re-specify the same GL texture.
            surface.texture_id = Some(frame.register_native_glow_texture(surface.tex));
        }
        surface.texture_id
    }
}

impl Drop for Engine {
    /// Must run with the GL context current (mpv frees its GL objects here).
    fn drop(&mut self) {
        unsafe {
            (self.api.render_free)(self.render);
            (self.api.set_wakeup_callback)(self.mpv, None, std::ptr::null_mut());
            (self.api.terminate_destroy)(self.mpv);
            drop(Box::from_raw(self.wake_ctx));
        }
    }
}
