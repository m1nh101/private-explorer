//! Thumbnails through the Windows Shell (`IShellItemImageFactory`), the same source
//! Explorer uses: image/video/PDF/Office previews where a handler exists, otherwise the
//! file type icon. Rendering happens on a few COM STA worker threads; results are
//! cached on disk as lossless WebP and served with immutable HTTP caching.

use anyhow::{anyhow, Result};
use crossbeam_channel::{bounded, Sender, TrySendError};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::oneshot;

pub const SIZES: [u32; 2] = [96, 256];

struct Job {
    path: PathBuf,
    size: u32,
    out: PathBuf,
    reply: oneshot::Sender<Result<Vec<u8>>>,
}

#[derive(Clone)]
pub struct Thumbs {
    tx: Sender<Job>,
    dir: PathBuf,
    written: Arc<AtomicU64>,
    cap_bytes: u64,
}

impl Thumbs {
    pub fn start(dir: PathBuf, workers: usize, cap_mb: u64) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let (tx, rx) = bounded::<Job>(512);
        for i in 0..workers {
            let rx = rx.clone();
            std::thread::Builder::new().name(format!("thumb-{i}")).spawn(move || {
                crate::scanner::background_priority();
                imp::init_thread();
                while let Ok(job) = rx.recv() {
                    // The browser dropped the request (scrolled away): skip the work.
                    if job.reply.is_closed() {
                        continue;
                    }
                    let r = imp::render(&job.path, job.size).inspect(|bytes| {
                        let _ = std::fs::write(&job.out, bytes);
                    });
                    let _ = job.reply.send(r);
                }
            })?;
        }
        let t = Thumbs { tx, dir, written: Arc::new(AtomicU64::new(0)), cap_bytes: cap_mb * 1024 * 1024 };
        let t2 = t.clone();
        std::thread::spawn(move || t2.evict());
        Ok(t)
    }

    pub fn cache_key(path: &str, mtime: i64, size: i64, px: u32) -> String {
        let h = xxhash_rust::xxh3::xxh3_64(format!("{}|{mtime}|{size}|{px}", path.to_lowercase()).as_bytes());
        format!("{h:016x}")
    }

    fn cache_path(&self, key: &str) -> PathBuf {
        self.dir.join(&key[..2]).join(format!("{key}.webp"))
    }

    /// Cached bytes, or render now (waiting for a worker).
    pub async fn get(&self, path: &str, key: &str, px: u32) -> Result<Vec<u8>> {
        let out = self.cache_path(key);
        if let Ok(b) = tokio::fs::read(&out).await {
            return Ok(b);
        }
        if let Some(p) = out.parent() {
            let _ = tokio::fs::create_dir_all(p).await;
        }
        let (reply, rx) = oneshot::channel();
        match self.tx.try_send(Job { path: PathBuf::from(path), size: px, out, reply }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return Err(anyhow!("busy")),
            Err(TrySendError::Disconnected(_)) => return Err(anyhow!("thumbnail workers stopped")),
        }
        let bytes = rx.await.map_err(|_| anyhow!("worker dropped job"))??;
        if self.written.fetch_add(1, Ordering::Relaxed) % 500 == 499 {
            let t = self.clone();
            std::thread::spawn(move || t.evict());
        }
        Ok(bytes)
    }

    /// Keep the cache under its cap by deleting the oldest files first.
    fn evict(&self) {
        let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
        let mut total = 0u64;
        let Ok(dirs) = std::fs::read_dir(&self.dir) else { return };
        for d in dirs.flatten() {
            let Ok(rd) = std::fs::read_dir(d.path()) else { continue };
            for f in rd.flatten() {
                if let Ok(md) = f.metadata() {
                    total += md.len();
                    files.push((md.modified().unwrap_or(std::time::UNIX_EPOCH), md.len(), f.path()));
                }
            }
        }
        if total <= self.cap_bytes {
            return;
        }
        files.sort_by_key(|f| f.0);
        let target = self.cap_bytes * 8 / 10;
        for (_, len, p) in files {
            if total <= target {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total -= len;
            }
        }
    }
}

fn encode_webp(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out).encode(
        rgba,
        w,
        h,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

#[cfg(windows)]
mod imp {
    use super::encode_webp;
    use anyhow::{anyhow, Result};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_RESIZETOFIT,
    };

    pub fn init_thread() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
    }

    pub fn render(path: &Path, px: u32) -> Result<Vec<u8>> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            let factory: IShellItemImageFactory =
                SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
            let hbmp = factory.GetImage(
                SIZE { cx: px as i32, cy: px as i32 },
                SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
            )?;
            let obj = HGDIOBJ(hbmp.0);
            let result = (|| {
                let mut bm = BITMAP::default();
                if GetObjectW(obj, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
                    return Err(anyhow!("GetObject failed"));
                }
                let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
                if w <= 0 || h <= 0 {
                    return Err(anyhow!("empty bitmap"));
                }
                let mut bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h, // top-down rows
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut buf = vec![0u8; (w * h * 4) as usize];
                let hdc = GetDC(None);
                let lines = GetDIBits(hdc, hbmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
                ReleaseDC(None, hdc);
                if lines == 0 {
                    return Err(anyhow!("GetDIBits failed"));
                }
                bgra_to_rgba(&mut buf);
                let (w, h, rgba) = shrink_to_fit(buf, w as u32, h as u32, px);
                encode_webp(&rgba, w, h)
            })();
            let _ = DeleteObject(obj);
            result
        }
    }

    /// Shell bitmaps are BGRA with premultiplied alpha; photo thumbnails often carry
    /// an all-zero alpha channel, which means "opaque".
    fn bgra_to_rgba(buf: &mut [u8]) {
        let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
        for p in buf.chunks_exact_mut(4) {
            p.swap(0, 2);
            if !has_alpha {
                p[3] = 255;
            } else if p[3] != 0 && p[3] != 255 {
                let a = p[3] as u32;
                for c in &mut p[..3] {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
    }

    fn shrink_to_fit(buf: Vec<u8>, w: u32, h: u32, px: u32) -> (u32, u32, Vec<u8>) {
        if w <= px && h <= px {
            return (w, h, buf);
        }
        let Some(img) = image::RgbaImage::from_raw(w, h, buf.clone()) else { return (w, h, buf) };
        let scale = px as f32 / w.max(h) as f32;
        let (nw, nh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
        let r = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
        (nw, nh, r.into_raw())
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::{anyhow, Result};
    use std::path::Path;
    pub fn init_thread() {}
    pub fn render(_path: &Path, _px: u32) -> Result<Vec<u8>> {
        Err(anyhow!("thumbnails are only available on Windows"))
    }
}
