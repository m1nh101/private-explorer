//! Small Win32 helpers: single instance, locale dates, shell open, error box.
//! Non-Windows builds get harmless fallbacks.

pub const TITLE: &str = "Private Explorer";
/// Window class / storage folder name (`%APPDATA%\PrivateExplorer\data`).
pub const APP_ID: &str = "PrivateExplorer";

#[cfg(windows)]
mod imp {
    use super::TITLE;
    use windows::core::{w, BOOL, HSTRING, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, FILETIME, HANDLE, HWND, LPARAM, SYSTEMTIME,
    };
    use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, ENUM_DATE_FORMATS_FLAGS, TIME_NOSECONDS};
    use windows::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible, MessageBoxW,
        SetForegroundWindow, ShowWindow, GW_OWNER, MB_ICONERROR, MB_OK, SW_RESTORE, SW_SHOWNORMAL,
    };

    /// Holds the single-instance mutex for the life of the process.
    pub struct InstanceGuard(#[allow(dead_code)] HANDLE);

    /// `None` when another instance runs (its window was brought to the front).
    pub fn single_instance() -> Option<InstanceGuard> {
        let h = unsafe { CreateMutexW(None, false, w!("Local\\PrivateExplorerDesktop")) }.ok()?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            focus_other_instance();
            unsafe {
                let _ = CloseHandle(h);
            }
            return None;
        }
        Some(InstanceGuard(h))
    }

    fn exe_of(pid: u32) -> Option<String> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
            let _ = CloseHandle(h);
            r.ok()?;
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    struct Search {
        exe: String,
        me: u32,
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lp: LPARAM) -> BOOL {
        let s = unsafe { &mut *(lp.0 as *mut Search) };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
                return true.into();
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != s.me && exe_of(pid).is_some_and(|e| e.eq_ignore_ascii_case(&s.exe)) {
                s.found = Some(hwnd);
                return false.into();
            }
        }
        true.into()
    }

    fn focus_other_instance() {
        let Some(exe) = std::env::current_exe().ok().map(|p| p.to_string_lossy().to_string()) else { return };
        let mut s = Search { exe, me: unsafe { GetCurrentProcessId() }, found: None };
        unsafe {
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut s as *mut Search as isize));
            if let Some(h) = s.found {
                if IsIconic(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                let _ = SetForegroundWindow(h);
            }
        }
    }


    /// Is this point (in points, scaled to pixels roughly) inside the virtual screen?
    pub fn on_screen(x: f32, y: f32) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        };
        let (l, t, w, h) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN) as f32,
                GetSystemMetrics(SM_YVIRTUALSCREEN) as f32,
                GetSystemMetrics(SM_CXVIRTUALSCREEN) as f32,
                GetSystemMetrics(SM_CYVIRTUALSCREEN) as f32,
            )
        };
        x >= l && y >= t && x < l + w && y < t + h
    }

    pub fn error_box(msg: &str) {
        unsafe {
            MessageBoxW(None, &HSTRING::from(msg), &HSTRING::from(TITLE), MB_OK | MB_ICONERROR);
        }
    }

    /// Open a file with its default app (like a double-click in Explorer).
    pub fn shell_open(path: &str) -> bool {
        let r = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        r.0 as isize > 32
    }

    /// `ms` since the epoch → "Dec 7, 2026, 3:04 PM" in the user's locale.
    /// After a large teardown (the video player), compact the process heap and empty the
    /// working set once, a moment later so the last frees have landed. Pages still in use
    /// fault back in; this only returns idle resident pages (what Task Manager shows).
    pub fn trim_working_set_soon() {
        trim_working_set_after(std::time::Duration::from_secs(1));
    }

    static LAST_TRIM_WS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// Working set right after the last trim (0 before the first).
    pub fn last_trim_ws() -> u64 {
        LAST_TRIM_WS.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Same, after `delay`. Also used once after startup has settled, so the pages only
    /// touched while starting (GL/driver init, index open, password hash) don't linger.
    pub fn trim_working_set_after(delay: std::time::Duration) {
        use windows::Win32::System::Memory::{GetProcessHeap, HeapCompact, HEAP_FLAGS};
        use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        let _ = std::thread::Builder::new().name("trim".into()).spawn(move || {
            std::thread::sleep(delay);
            let before = crate::engine::process_sample();
            unsafe {
                if let Ok(h) = GetProcessHeap() {
                    HeapCompact(h, HEAP_FLAGS(0));
                }
                let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            }
            let after = crate::engine::process_sample();
            LAST_TRIM_WS.store(after.working_set, std::sync::atomic::Ordering::Relaxed);
            const MB: u64 = 1024 * 1024;
            tracing::info!(
                "trim: working set {} → {} MB (private {} MB)",
                before.working_set / MB,
                after.working_set / MB,
                after.private_bytes / MB
            );
        });
    }

    pub fn format_date(ms: i64) -> String {
        if ms <= 0 {
            return String::new();
        }
        // FILETIME: 100 ns units since 1601-01-01.
        let ft = (ms as u64) * 10_000 + 116_444_736_000_000_000;
        let ft = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        unsafe {
            if FileTimeToSystemTime(&ft, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
                return String::new();
            }
            let mut d = [0u16; 64];
            let n = GetDateFormatEx(PCWSTR::null(), ENUM_DATE_FORMATS_FLAGS(0), Some(&local), w!("MMM d, yyyy"), Some(&mut d), PCWSTR::null());
            let mut t = [0u16; 64];
            let m = GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(&local), PCWSTR::null(), Some(&mut t));
            if n <= 1 || m <= 1 {
                return String::new();
            }
            format!(
                "{}, {}",
                String::from_utf16_lossy(&d[..n as usize - 1]),
                String::from_utf16_lossy(&t[..m as usize - 1])
            )
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct InstanceGuard;
    pub fn single_instance() -> Option<InstanceGuard> {
        Some(InstanceGuard)
    }
    pub fn on_screen(_x: f32, _y: f32) -> bool {
        true
    }
    pub fn error_box(msg: &str) {
        eprintln!("{msg}");
    }
    pub fn shell_open(path: &str) -> bool {
        std::process::Command::new("xdg-open").arg(path).spawn().is_ok()
    }
    pub fn trim_working_set_soon() {}
    pub fn trim_working_set_after(_delay: std::time::Duration) {}
    pub fn last_trim_ws() -> u64 {
        u64::MAX
    }

    pub fn format_date(ms: i64) -> String {
        if ms <= 0 { String::new() } else { format!("{ms}") }
    }
}

pub use imp::*;
