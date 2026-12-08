//! Media Foundation's media engine (`IMFMediaEngine`) in frame-server mode: MF opens the file,
//! decodes it (DXVA on the shared D3D11 device), plays the audio (WASAPI) and keeps A/V in
//! sync; we only ask, once per UI frame, whether a new video frame is due and copy it into a
//! D3D11 texture. No window, no GL: the benchmark uses this module headless.

use super::d3d::Device;
use parking_lot::Mutex;
use std::sync::{Arc, OnceLock};
use windows::core::{implement, Interface, BSTR, HRESULT, HSTRING};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::Audio::AudioCategory_Movie;
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFMediaEngine, IMFMediaEngineClassFactory, IMFMediaEngineEx,
    IMFMediaEngineNotify, IMFMediaEngineNotify_Impl, MFCreateAttributes, MFCreateFile, MFStartup, MFARGB,
    MFSTARTUP_LITE, MF_ACCESSMODE_READ, MF_FILEFLAGS_NONE, MF_MEDIA_ENGINE_AUDIO_CATEGORY, MF_MEDIA_ENGINE_CALLBACK,
    MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT, MF_MEDIA_ENGINE_EVENT_CANPLAY, MF_MEDIA_ENGINE_EVENT_ENDED,
    MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_EVENT_SEEKED,
    MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE, MF_MEDIA_ENGINE_SEEK_MODE_NORMAL, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
    MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_VERSION,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};

/// What the engine reported (from MF's worker threads).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Duration and video size are known.
    Loaded,
    CanPlay,
    Seeked,
    Ended,
    Failed(String),
}

type Wake = Arc<dyn Fn() + Send + Sync>;

#[implement(IMFMediaEngineNotify)]
struct Notify {
    queue: Arc<Mutex<Vec<Event>>>,
    wake: Wake,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    /// Runs on an MF thread: only queue the event (calling back into the engine here can deadlock).
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> windows::core::Result<()> {
        let ev = match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => Event::Loaded,
            MF_MEDIA_ENGINE_EVENT_CANPLAY => Event::CanPlay,
            MF_MEDIA_ENGINE_EVENT_SEEKED => Event::Seeked,
            MF_MEDIA_ENGINE_EVENT_ENDED => Event::Ended,
            MF_MEDIA_ENGINE_EVENT_ERROR => Event::Failed(describe_error(param1, HRESULT(param2 as i32))),
            _ => return Ok(()),
        };
        self.queue.lock().push(ev);
        (self.wake)();
        Ok(())
    }
}

/// `MF_MEDIA_ENGINE_ERR` (HTML5 MediaError codes) plus the underlying HRESULT.
fn describe_error(code: usize, hr: HRESULT) -> String {
    let kind = match code {
        1 => "aborted",
        2 => "read error",
        3 => "decode error",
        4 => "format or codec not supported",
        _ => "playback error",
    };
    if hr.is_err() {
        format!("{kind} ({})", windows::core::Error::from_hresult(hr).message().trim())
    } else {
        kind.into()
    }
}

/// COM on the calling thread (once; an apartment set up by someone else, e.g. winit's OLE
/// STA on the UI thread, is fine) and `MFStartup` for the process. MF is never shut down,
/// as libmpv was never unloaded: it costs nothing while idle.
fn startup() -> Result<(), String> {
    thread_local! { static COM: () = unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }; }
    COM.with(|_| ());
    static MF: OnceLock<Result<(), String>> = OnceLock::new();
    MF.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map_err(|e| format!("MFStartup: {e}"))).clone()
}

pub struct Media {
    engine: IMFMediaEngine,
    ex: IMFMediaEngineEx,
    events: Arc<Mutex<Vec<Event>>>,
}

impl Media {
    /// `wake` is called (from any thread) whenever an event was queued.
    pub fn new(device: &Device, wake: Wake) -> Result<Media, String> {
        startup()?;
        let events = Arc::new(Mutex::new(Vec::new()));
        let notify: IMFMediaEngineNotify = Notify { queue: events.clone(), wake }.into();
        let create = || -> windows::core::Result<IMFMediaEngine> {
            unsafe {
                let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
                let mut attrs: Option<IMFAttributes> = None;
                MFCreateAttributes(&mut attrs, 4)?;
                let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
                attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
                attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &device.manager)?;
                attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
                attrs.SetUINT32(&MF_MEDIA_ENGINE_AUDIO_CATEGORY, AudioCategory_Movie.0 as u32)?;
                factory.CreateInstance(0, &attrs)
            }
        };
        let engine = create().map_err(|e| format!("Media Foundation: {}", e.message().trim()))?;
        let ex: IMFMediaEngineEx = engine.cast().map_err(|e| format!("IMFMediaEngineEx: {e}"))?;
        Ok(Media { engine, ex, events })
    }

    /// Open a file and start playing it. Through a byte stream, not a URL, so `#`, `%` and
    /// any Unicode in the path need no escaping; the path is still passed as a format hint.
    pub fn open(&self, path: &str) -> Result<(), String> {
        self.events.lock().clear();
        unsafe {
            let bs = MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, &HSTRING::from(path))
                .map_err(|e| e.message().trim().to_string())?;
            self.ex.SetSourceFromByteStream(&bs, &BSTR::from(path)).map_err(|e| e.message().trim().to_string())?;
            self.engine.Play().map_err(|e| e.message().trim().to_string())
        }
    }

    pub fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.lock())
    }

    pub fn play(&self) {
        let _ = unsafe { self.engine.Play() };
    }

    pub fn pause(&self) {
        let _ = unsafe { self.engine.Pause() };
    }

    /// Frame-exact seek.
    pub fn seek(&self, t: f64) {
        let _ = unsafe { self.ex.SetCurrentTimeEx(t.max(0.0), MF_MEDIA_ENGINE_SEEK_MODE_NORMAL) };
    }

    /// Seek to the nearest key frame: much cheaper (no decoding up to the exact frame).
    pub fn seek_fast(&self, t: f64) {
        let _ = unsafe { self.ex.SetCurrentTimeEx(t.max(0.0), MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE) };
    }

    #[cfg_attr(not(test), allow(dead_code))] // benchmark
    pub fn set_rate(&self, rate: f64) {
        unsafe {
            let _ = self.engine.SetDefaultPlaybackRate(rate);
            let _ = self.engine.SetPlaybackRate(rate);
        }
    }

    pub fn time(&self) -> f64 {
        unsafe { self.engine.GetCurrentTime() }
    }

    /// NaN before metadata, +∞ for live sources.
    pub fn duration(&self) -> f64 {
        unsafe { self.engine.GetDuration() }
    }

    pub fn is_paused(&self) -> bool {
        unsafe { self.engine.IsPaused().as_bool() }
    }

    pub fn is_ended(&self) -> bool {
        unsafe { self.engine.IsEnded().as_bool() }
    }

    pub fn is_seeking(&self) -> bool {
        unsafe { self.engine.IsSeeking().as_bool() }
    }

    /// Linear amplitude, 0..1.
    pub fn set_volume(&self, v: f64) {
        let _ = unsafe { self.engine.SetVolume(v.clamp(0.0, 1.0)) };
    }

    pub fn set_muted(&self, m: bool) {
        let _ = unsafe { self.engine.SetMuted(m) };
    }

    /// Display size (pixel aspect ratio applied), once metadata is loaded.
    pub fn video_size(&self) -> Option<[u32; 2]> {
        unsafe {
            if !self.engine.HasVideo().as_bool() {
                return None;
            }
            let (mut w, mut h) = (0u32, 0u32);
            self.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h)).ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            let (mut ax, mut ay) = (0u32, 0u32);
            if self.engine.GetVideoAspectRatio(Some(&mut ax), Some(&mut ay)).is_ok() && ax > 0 && ay > 0 {
                // Picture aspect ax:ay; keep the height, stretch the width.
                let dw = (h as f64 * ax as f64 / ay as f64).round() as u32;
                if dw > 0 && (dw as i64 - w as i64).abs() > 1 {
                    return Some([dw, h]);
                }
            }
            Some([w, h])
        }
    }

    /// The presentation time (100 ns) of a new frame that is due now, or `None` when the
    /// frame on screen is still current. Calls the vtable directly: the generated wrapper
    /// turns S_FALSE ("no new frame") into success as well.
    pub fn tick(&self) -> Option<i64> {
        let mut pts = 0i64;
        let hr = unsafe { (Interface::vtable(&self.engine).OnVideoStreamTick)(Interface::as_raw(&self.engine), &mut pts) };
        (hr.0 == 0).then_some(pts)
    }

    /// Scale and convert the current frame into `dst` (BGRA, `w`×`h`), on the GPU.
    pub fn transfer(&self, dst: &ID3D11Texture2D, w: u32, h: u32) -> windows::core::Result<()> {
        let rect = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        let black = MFARGB { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbAlpha: 255 };
        unsafe { self.engine.TransferVideoFrame(dst, None, &rect, Some(&black)) }
    }
}

impl Media {
    /// Stop everything: releases the source, decoders, audio renderer and the engine's
    /// references to the D3D device and to our callback (the COM pointers alone could keep
    /// them alive). Idempotent; the engine is unusable afterwards.
    pub fn shutdown(&self) {
        let _ = unsafe { self.engine.Shutdown() };
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        self.shutdown();
    }
}
