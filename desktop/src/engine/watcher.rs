//! Recursive directory watcher built directly on `ReadDirectoryChangesW`.
//!
//! One blocking thread per root (it sleeps in the kernel, so it costs no CPU). Compared
//! with general-purpose crates this one:
//! * pairs RENAMED_OLD_NAME / RENAMED_NEW_NAME into a single rename, so moving a folder
//!   is a cheap path rewrite instead of delete + full rescan;
//! * detects buffer overflow (the call succeeds with 0 bytes) and asks for a rescan;
//! * does not walk the tree or keep a per-file cache in RAM.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum FsChange {
    Added(PathBuf),
    Removed(PathBuf),
    Modified(PathBuf),
    Renamed(PathBuf, PathBuf),
    /// Events were lost; the whole root must be reconciled.
    Overflow,
}

#[cfg(windows)]
mod imp {
    use super::FsChange;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
        FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows::Win32::System::IO::CancelIoEx;

    const BUF_SIZE: usize = 64 * 1024;

    pub struct Watcher {
        handle: usize,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Watcher {
        pub fn start(
            root: &Path,
            mut sink: impl FnMut(Vec<FsChange>) -> bool + Send + 'static,
        ) -> anyhow::Result<Watcher> {
            let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
            let handle = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    FILE_LIST_DIRECTORY.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                    None,
                )?
            };
            let raw = handle.0 as usize;
            let stop = Arc::new(AtomicBool::new(false));
            let stop2 = stop.clone();
            let root = root.to_path_buf();
            let thread = std::thread::Builder::new()
                .name("fs-watch".into())
                .spawn(move || {
                    let h = HANDLE(raw as *mut _);
                    // u32-aligned buffer, as FILE_NOTIFY_INFORMATION requires.
                    let mut buf = vec![0u32; BUF_SIZE / 4];
                    let mut pending_old: Option<PathBuf> = None;
                    while !stop2.load(Ordering::Acquire) {
                        let mut bytes = 0u32;
                        let r = unsafe {
                            ReadDirectoryChangesW(
                                h,
                                buf.as_mut_ptr() as *mut _,
                                BUF_SIZE as u32,
                                true,
                                FILE_NOTIFY_CHANGE_FILE_NAME
                                    | FILE_NOTIFY_CHANGE_DIR_NAME
                                    | FILE_NOTIFY_CHANGE_SIZE
                                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
                                Some(&mut bytes),
                                None,
                                None,
                            )
                        };
                        if stop2.load(Ordering::Acquire) {
                            break;
                        }
                        let changes = match r {
                            Err(e) => {
                                tracing::warn!("watch on {} ended: {e}", root.display());
                                // The root itself may be gone; let the sync thread reconcile.
                                let _ = sink(vec![FsChange::Overflow]);
                                break;
                            }
                            Ok(()) if bytes == 0 => vec![FsChange::Overflow],
                            Ok(()) => parse(&root, &buf, bytes as usize, &mut pending_old),
                        };
                        if !changes.is_empty() && !sink(changes) {
                            break;
                        }
                    }
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                })?;
            Ok(Watcher { handle: raw, stop, thread: Some(thread) })
        }
    }

    impl Drop for Watcher {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let Some(t) = self.thread.take() else { return };
            let deadline = Instant::now() + Duration::from_secs(2);
            while !t.is_finished() && Instant::now() < deadline {
                unsafe {
                    let _ = CancelIoEx(HANDLE(self.handle as *mut _), None);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }

    fn parse(
        root: &Path,
        buf: &[u32],
        len: usize,
        pending_old: &mut Option<PathBuf>,
    ) -> Vec<FsChange> {
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, len.min(buf.len() * 4)) };
        let mut out = Vec::new();
        let mut off = 0usize;
        loop {
            if off + 12 > bytes.len() {
                break;
            }
            let rd = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
            let next = rd(off) as usize;
            let action = rd(off + 4);
            let name_len = rd(off + 8) as usize;
            let start = off + 12;
            if start + name_len > bytes.len() {
                break;
            }
            let name: Vec<u16> = bytes[start..start + name_len]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let path = root.join(PathBuf::from(std::ffi::OsString::from_wide(&name)));

            // A lone OLD_NAME (moved out of the tree) becomes a removal.
            if action != 5 {
                if let Some(old) = pending_old.take() {
                    out.push(FsChange::Removed(old));
                }
            }
            match action {
                1 => out.push(FsChange::Added(path)),
                2 => out.push(FsChange::Removed(path)),
                3 => out.push(FsChange::Modified(path)),
                4 => *pending_old = Some(path),
                5 => match pending_old.take() {
                    Some(old) => out.push(FsChange::Renamed(old, path)),
                    None => out.push(FsChange::Added(path)),
                },
                _ => {}
            }
            if next == 0 {
                break;
            }
            off += next;
        }
        // OLD_NAME is always immediately followed by NEW_NAME in the same buffer when the
        // target is inside the tree; anything left over moved out.
        if let Some(old) = pending_old.take() {
            out.push(FsChange::Removed(old));
        }
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::FsChange;
    use std::path::Path;

    /// Live watching is only implemented for Windows; elsewhere use manual rescans.
    pub struct Watcher;

    impl Watcher {
        pub fn start(
            _root: &Path,
            _sink: impl FnMut(Vec<FsChange>) -> bool + Send + 'static,
        ) -> anyhow::Result<Watcher> {
            Ok(Watcher)
        }
    }
}

pub use imp::Watcher;
