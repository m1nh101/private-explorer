//! Media properties (dimensions, duration) read through the Windows property system,
//! the same handlers Explorer's Details pane uses. No decoder is linked into the app.

use serde::Serialize;

#[derive(Debug, Default, Clone, Serialize)]
pub struct MediaProps {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// Best effort: missing handlers, locked files etc. give empty fields.
#[cfg(windows)]
pub fn read(path: &str) -> MediaProps {
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::StructuredStorage::{
        PropVariantClear, PropVariantToUInt32, PropVariantToUInt64,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, SHGetPropertyStoreFromParsingName, GPS_DEFAULT,
    };

    // Same values as PKEY_* in propkey.h (kept here to avoid the EnhancedStorage feature).
    const fn key(fmtid: u128, pid: u32) -> PROPERTYKEY {
        PROPERTYKEY { fmtid: GUID::from_u128(fmtid), pid }
    }
    const MEDIA_DURATION: PROPERTYKEY = key(0x64440490_4c8b_11d1_8b70_080036b11a03, 3);
    const VIDEO_FRAME_WIDTH: PROPERTYKEY = key(0x64440491_4c8b_11d1_8b70_080036b11a03, 3);
    const VIDEO_FRAME_HEIGHT: PROPERTYKEY = key(0x64440491_4c8b_11d1_8b70_080036b11a03, 4);
    const IMAGE_HORIZONTAL_SIZE: PROPERTYKEY = key(0x6444048f_4c8b_11d1_8b70_080036b11a03, 3);
    const IMAGE_VERTICAL_SIZE: PROPERTYKEY = key(0x6444048f_4c8b_11d1_8b70_080036b11a03, 4);

    thread_local! {
        // Blocking-pool threads are reused: initialize COM once per thread (MTA).
        static COM: () = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        };
    }
    COM.with(|_| {});

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let store: IPropertyStore =
        match unsafe { SHGetPropertyStoreFromParsingName(PCWSTR(wide.as_ptr()), None, GPS_DEFAULT) } {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!("no property store for {path}: {e}");
                return MediaProps::default();
            }
        };
    let u64_of = |k: &PROPERTYKEY| unsafe {
        let mut v = store.GetValue(k).ok()?;
        let r = PropVariantToUInt64(&v).ok();
        let _ = PropVariantClear(&mut v);
        r
    };
    let u32_of = |k: &PROPERTYKEY| unsafe {
        let mut v = store.GetValue(k).ok()?;
        let r = PropVariantToUInt32(&v).ok();
        let _ = PropVariantClear(&mut v);
        r.filter(|n| *n > 0)
    };

    let mut out = MediaProps {
        // 100 ns units
        duration_ms: u64_of(&MEDIA_DURATION).filter(|d| *d > 0).map(|d| d / 10_000),
        width: u32_of(&VIDEO_FRAME_WIDTH),
        height: u32_of(&VIDEO_FRAME_HEIGHT),
    };
    if out.width.is_none() || out.height.is_none() {
        out.width = u32_of(&IMAGE_HORIZONTAL_SIZE);
        out.height = u32_of(&IMAGE_VERTICAL_SIZE);
    }
    out
}

#[cfg(not(windows))]
pub fn read(_path: &str) -> MediaProps {
    MediaProps::default()
}
