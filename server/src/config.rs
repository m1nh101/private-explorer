use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Runtime configuration, loaded from `config.toml`.
///
/// Lookup order: `--config <path>` argument, `config.toml` next to the executable,
/// `config.toml` in the working directory, otherwise defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Address the HTTP server binds to. Keep it on loopback: the app is local-only.
    pub bind: String,
    /// Folders that are added as index roots on startup (more can be added from the UI).
    pub roots: Vec<String>,
    /// Where the database, search index and thumbnail cache live.
    pub data_dir: Option<PathBuf>,
    /// I/O threads used while scanning a root (directory listing is I/O bound).
    pub scan_threads: usize,
    /// Threads rendering thumbnails through the Windows Shell.
    pub thumb_workers: usize,
    /// Upper bound of the on-disk thumbnail cache, in MiB.
    pub thumb_cache_mb: u64,
    /// File or folder names that are skipped everywhere (case-insensitive, exact name).
    pub exclude: Vec<String>,
    /// When non-empty, only these folders (and the folder chain leading to them) are
    /// scanned and shown. Each must lie inside a root; a root containing none of them
    /// shows nothing. Empty = no filter.
    pub include: Vec<String>,
    /// Index only files whose extension is in `media_extensions` (folders are always kept).
    pub media_only: bool,
    /// Extensions (without dot, case-insensitive) kept when `media_only` is on.
    /// Default: common video and image formats.
    pub media_extensions: Vec<String>,
    /// Open the UI in the default browser on startup.
    pub open_browser: bool,
    /// Rescan every root on startup. Off by default: the cached index is served and
    /// scans run only when the user asks (Rescan in the UI).
    pub scan_on_startup: bool,
    /// `--reset-password`: forget the UI password so the next visit sets a new one.
    #[serde(skip)]
    pub reset_password: bool,
}

pub const DEFAULT_MEDIA_EXTENSIONS: &[&str] = &[
    // video
    "mp4", "m4v", "mkv", "avi", "mov", "wmv", "flv", "webm", "mpg", "mpeg", "m2ts", "mts", "ts",
    "3gp", "vob", "ogv",
    // image
    "jpg", "jpeg", "jfif", "png", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "avif",
    "svg", "ico", "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2",
];

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7878".into(),
            roots: vec![],
            data_dir: None,
            scan_threads: 2,
            thumb_workers: 2,
            thumb_cache_mb: 512,
            exclude: vec![
                "$RECYCLE.BIN".into(),
                "System Volume Information".into(),
                "$WinREAgent".into(),
                "node_modules".into(),
                ".git".into(),
            ],
            include: vec![],
            media_only: false,
            media_extensions: DEFAULT_MEDIA_EXTENSIONS.iter().map(|s| s.to_string()).collect(),
            open_browser: false,
            scan_on_startup: false,
            reset_password: false,
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        let mut args = std::env::args().skip(1);
        let mut explicit: Option<PathBuf> = None;
        let mut open = false;
        let mut reset_password = false;
        while let Some(a) = args.next() {
            match a.as_str() {
                "--config" | "-c" => explicit = args.next().map(PathBuf::from),
                "--open" => open = true,
                "--reset-password" => reset_password = true,
                _ => {}
            }
        }

        let candidates: Vec<PathBuf> = match explicit {
            Some(p) => vec![p],
            None => {
                let mut v = vec![];
                if let Ok(exe) = std::env::current_exe() {
                    if let Some(dir) = exe.parent() {
                        v.push(dir.join("config.toml"));
                    }
                }
                v.push(PathBuf::from("config.toml"));
                v
            }
        };

        let mut cfg = Config::default();
        let mut loaded = false;
        for p in &candidates {
            if p.is_file() {
                let text = std::fs::read_to_string(p)
                    .with_context(|| format!("reading {}", p.display()))?;
                cfg = toml::from_str(&text).with_context(|| format!("parsing {}", p.display()))?;
                tracing::info!("loaded config from {}", p.display());
                loaded = true;
                break;
            }
        }
        if !loaded {
            tracing::warn!(
                "no config file found (looked at {}); using defaults",
                candidates.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
            );
        }
        cfg.open_browser |= open;
        cfg.reset_password = reset_password;
        cfg.scan_threads = cfg.scan_threads.clamp(1, 16);
        cfg.thumb_workers = cfg.thumb_workers.clamp(1, 8);
        cfg.include = cfg
            .include
            .iter()
            .map(|s| s.trim().trim_matches('"'))
            .filter(|s| !s.is_empty())
            .map(|s| match normalize_path(Path::new(s)) {
                Ok(p) => p,
                Err(_) => {
                    tracing::warn!("include {s} does not exist (yet); kept as written");
                    let t = s.trim_end_matches(['\\', '/']);
                    if t.ends_with(':') { format!("{t}\\") } else { t.to_string() }
                }
            })
            .collect();
        let mut exts: Vec<String> = cfg
            .media_extensions
            .iter()
            .map(|e| e.trim().trim_start_matches('.').to_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        exts.sort();
        exts.dedup();
        cfg.media_extensions = exts;
        tracing::info!(
            "roots: {:?}; include: {:?}; media_only: {}",
            cfg.roots,
            cfg.include,
            cfg.media_only
        );
        Ok(cfg)
    }

    /// True when a file named `name` may be indexed (the media filter; folders are not checked).
    pub fn file_allowed(&self, name: &str) -> bool {
        file_allowed(self.media_only, &self.media_extensions, name)
    }

    /// Everything that decides which entries are indexed. Stored in the database so a
    /// changed filter can prune the cached index at startup without a full rescan.
    pub fn filter_signature(&self) -> String {
        let norm = |v: &[String]| {
            let mut v: Vec<String> = v.iter().map(|s| s.to_lowercase()).collect();
            v.sort();
            v.dedup();
            v.join("|")
        };
        let media = if self.media_only { norm(&self.media_extensions) } else { "-".into() };
        format!("v1;inc={};exc={};media={}", norm(&self.include), norm(&self.exclude), media)
    }

    /// Include filter for the root at `root`: `None` = no filter (no includes configured),
    /// `Some(list)` = only these paths are allowed (an empty list allows nothing).
    pub fn includes_for(&self, root: &str) -> Option<Vec<String>> {
        if self.include.is_empty() {
            return None;
        }
        Some(self.include.iter().filter(|i| path_is_within(i, root)).cloned().collect())
    }

    pub fn data_dir(&self) -> PathBuf {
        if let Some(d) = &self.data_dir {
            return d.clone();
        }
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("PrivateExplorer")
    }

    pub fn is_excluded_name(&self, name: &str) -> bool {
        self.exclude.iter().any(|e| e.eq_ignore_ascii_case(name))
    }
}

/// Canonical form used for every path stored in the database:
/// absolute, no `\\?\` prefix, no trailing separator (except drive roots like `D:\`).
pub fn normalize_path(p: &Path) -> Result<String> {
    let c = dunce::canonicalize(p).with_context(|| format!("cannot access {}", p.display()))?;
    let s = c
        .to_str()
        .context("path is not valid unicode")?
        .to_string();
    Ok(s)
}

/// `C:\foo` -> `C:\foo\`, `C:\` -> `C:\`
pub fn dir_prefix(p: &str) -> String {
    if p.ends_with('\\') || p.ends_with('/') {
        p.to_string()
    } else {
        format!("{p}\\")
    }
}

/// True when `child` is `parent` itself or lies below it (case-insensitive, Windows semantics).
pub fn path_is_within(child: &str, parent: &str) -> bool {
    let c = child.to_lowercase();
    let p = parent.to_lowercase();
    c == p || c.starts_with(&dir_prefix(&p))
}

/// True when `p` lies inside one of the include folders, or is a folder on the way to one
/// (an ancestor of an include), so the include stays reachable by navigation.
pub fn path_allowed(includes: &[String], p: &str) -> bool {
    includes.iter().any(|i| path_is_within(p, i) || path_is_within(i, p))
}

/// Media filter: with `media_only` off everything passes; otherwise the extension
/// (lowercase, as `db::ext_of` computes it) must be in `exts`.
pub fn file_allowed(media_only: bool, exts: &[String], name: &str) -> bool {
    if !media_only {
        return true;
    }
    let ext = crate::db::ext_of(name, false);
    !ext.is_empty() && exts.iter().any(|e| *e == ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn incs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn include_filter() {
        let i = incs(&[r"D:\Photos\2024"]);
        assert!(path_allowed(&i, r"D:\"));
        assert!(path_allowed(&i, r"D:\Photos"));
        assert!(path_allowed(&i, r"d:\photos\2024"));
        assert!(path_allowed(&i, r"D:\Photos\2024\a.jpg"));
        assert!(path_allowed(&i, r"D:\Photos\2024\x\y"));
        assert!(!path_allowed(&i, r"D:\Photos\2023"));
        assert!(!path_allowed(&i, r"D:\Photos\top.jpg"));
        assert!(!path_allowed(&i, r"D:\Photos\2024b"));
        assert!(!path_allowed(&i, r"D:\Music"));
        assert!(!path_allowed(&[], r"D:\Photos"));
    }

    #[test]
    fn includes_per_root() {
        let cfg = Config { include: incs(&[r"D:\Photos", r"E:\Work\A"]), ..Config::default() };
        assert_eq!(cfg.includes_for(r"D:\"), Some(incs(&[r"D:\Photos"])));
        assert_eq!(cfg.includes_for(r"E:\Work"), Some(incs(&[r"E:\Work\A"])));
        assert_eq!(cfg.includes_for(r"F:\"), Some(vec![]));
        assert_eq!(Config::default().includes_for(r"F:\"), None);
    }

    #[test]
    fn media_filter() {
        let mut cfg = Config::default();
        assert!(cfg.file_allowed("notes.txt"));
        cfg.media_only = true;
        assert!(cfg.file_allowed("clip.MP4"));
        assert!(cfg.file_allowed("photo.jpeg"));
        assert!(!cfg.file_allowed("notes.txt"));
        assert!(!cfg.file_allowed("README"));
        assert!(!cfg.file_allowed(".mp4"));
    }

    #[test]
    fn signature() {
        let a = Config { include: incs(&[r"D:\A", r"D:\B"]), ..Config::default() };
        let b = Config { include: incs(&[r"d:\b", r"D:\A"]), ..Config::default() };
        assert_eq!(a.filter_signature(), b.filter_signature());
        let c = Config { include: incs(&[r"D:\A"]), ..Config::default() };
        assert_ne!(a.filter_signature(), c.filter_signature());
        let d = Config { media_only: true, ..a.clone() };
        assert_ne!(a.filter_signature(), d.filter_signature());
    }
}
