//! `WGL_NV_DX_interop2`: GL reads a D3D11 texture in place (no round trip through system
//! memory). NVIDIA, AMD and Intel drivers expose it; when it is missing or the GL context
//! runs on another adapter than the D3D device, `open` returns `None` and the caller copies
//! frames through the CPU instead.
//!
//! All calls need the GL context current (inside `update`).

use eframe::glow::{self, HasContext};
use std::ffi::c_void;
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::OpenGL::wglGetProcAddress;

type Handle = *mut c_void;
const WGL_ACCESS_READ_ONLY_NV: u32 = 0;

struct Fns {
    open: unsafe extern "system" fn(Handle) -> Handle,
    close: unsafe extern "system" fn(Handle) -> i32,
    register: unsafe extern "system" fn(Handle, Handle, u32, u32, u32) -> Handle,
    unregister: unsafe extern "system" fn(Handle, Handle) -> i32,
    lock: unsafe extern "system" fn(Handle, i32, *mut Handle) -> i32,
    unlock: unsafe extern "system" fn(Handle, i32, *mut Handle) -> i32,
}

impl Fns {
    fn load() -> Option<Fns> {
        unsafe fn get<T>(name: PCSTR) -> Option<T> {
            // `wglGetProcAddress` signals failure with null and, on some drivers, 1, 2, 3 or -1.
            let p = unsafe { wglGetProcAddress(name) }?;
            let v = p as usize as isize;
            if (-1..=3).contains(&v) {
                return None;
            }
            Some(unsafe { std::mem::transmute_copy(&p) })
        }
        unsafe {
            Some(Fns {
                open: get(s!("wglDXOpenDeviceNV"))?,
                close: get(s!("wglDXCloseDeviceNV"))?,
                register: get(s!("wglDXRegisterObjectNV"))?,
                unregister: get(s!("wglDXUnregisterObjectNV"))?,
                lock: get(s!("wglDXLockObjectsNV"))?,
                unlock: get(s!("wglDXUnlockObjectsNV"))?,
            })
        }
    }
}

/// The D3D device opened for GL sharing.
pub struct Interop {
    fns: Fns,
    device: Handle,
}

/// A D3D texture registered with GL, with a framebuffer to blit from.
pub struct Shared {
    object: Handle,
    tex: glow::Texture,
    fbo: glow::Framebuffer,
}

impl Interop {
    pub fn open(device: &ID3D11Device) -> Option<Interop> {
        let Some(fns) = Fns::load() else {
            tracing::info!("video: WGL_NV_DX_interop2 not available; frames are copied through the CPU");
            return None;
        };
        let handle = unsafe { (fns.open)(device.as_raw()) };
        if handle.is_null() {
            tracing::info!("video: wglDXOpenDeviceNV failed (GL on another GPU?); frames are copied through the CPU");
            return None;
        }
        Some(Interop { fns, device: handle })
    }

    pub fn register(&self, gl: &glow::Context, tex: &ID3D11Texture2D) -> Option<Shared> {
        unsafe {
            let gl_tex = gl.create_texture().ok()?;
            let object = (self.fns.register)(self.device, tex.as_raw(), gl_tex.0.get(), glow::TEXTURE_2D, WGL_ACCESS_READ_ONLY_NV);
            if object.is_null() {
                gl.delete_texture(gl_tex);
                tracing::info!("video: wglDXRegisterObjectNV failed; frames are copied through the CPU");
                return None;
            }
            match gl.create_framebuffer() {
                Ok(fbo) => Some(Shared { object, tex: gl_tex, fbo }),
                Err(_) => {
                    (self.fns.unregister)(self.device, object);
                    gl.delete_texture(gl_tex);
                    None
                }
            }
        }
    }

    /// Copy the shared texture (`w`×`h`) into `dst` on the GPU. The D3D object is locked only
    /// for the blit, so MF can write the next frame while egui paints.
    pub fn blit(&self, gl: &glow::Context, src: &mut Shared, dst: glow::Framebuffer, w: i32, h: i32) -> bool {
        unsafe {
            if (self.fns.lock)(self.device, 1, &mut src.object) == 0 {
                return false;
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(src.fbo));
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(src.tex), 0);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(dst));
            gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            (self.fns.unlock)(self.device, 1, &mut src.object);
        }
        true
    }

    pub fn unregister(&self, gl: &glow::Context, s: Shared) {
        unsafe {
            (self.fns.unregister)(self.device, s.object);
            gl.delete_framebuffer(s.fbo);
            gl.delete_texture(s.tex);
        }
    }
}

impl Drop for Interop {
    fn drop(&mut self) {
        unsafe { (self.fns.close)(self.device) };
    }
}
