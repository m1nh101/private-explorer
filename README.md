# Private Explorer

A native Windows app that indexes folders/drives into SQLite + Tantivy, can keep the index in
sync live through the Windows directory-change API (`ReadDirectoryChangesW`), and shows it in an
Explorer-like grid with Shell thumbnails and a Spotlight-style search (`/`).

It is one exe with a GPU-drawn window (egui over OpenGL). The indexing engine runs in the same
process: no HTTP server, no port, no browser. Videos play through Windows Media Foundation
(hardware decoding, nothing extra to install).

## Build and run

```powershell
cargo build --release                          # target\release\private-explorer.exe
cargo run --release -- --config config.toml    # build and run
```

Add folders with the gear icon, or list them in `config.toml` (see `config.example.toml`).

- **Video uses Media Foundation**, built into Windows: H.264, HEVC, VP9 and AV1 (the last three
  with their free Microsoft Store extensions), MPEG-2, WMV, in MP4 / MOV / MKV / AVI / WMV / TS
  containers. For a file it can't decode (e.g. FLV, Theora), the player offers
  **Open in default player**.
- **Closing the window stops everything.** The index is committed and the database closed.- **Only one instance runs.** Starting it again brings the open window to the front.
- **What it remembers:**
  - the window's size, position and maximized state;
  - sort order, icon size, volume and the player's autoplay-next switch;
  - where you stopped in each video.

  This is stored in `%APPDATA%\PrivateExplorer\data`. The title follows the current folder.
- **Logs:** in the console for debug builds. Release builds write
  `%LOCALAPPDATA%\PrivateExplorer\logs\desktop.log` (the previous run's log is kept as `.old`).
- **Flags:** `--config <path>` and `--reset-password`.

## Password

The first start asks you to set a password (4+ characters); every later start asks for it. The
gear dialog has **Lock now** and a change-password form. Forgot it? Start once with
`--reset-password` and you are asked for a new one. The index itself is not touched.

## Scanning is manual

Startup does **not** scan. The app shows the cached index (SQLite + Tantivy in the data dir)
right away. To pick up changes made on disk, click **Rescan** (per folder) or **Rescan all** in
the gear dialog.

**Live updates** (gear dialog, **off** by default) watches every root for changes while the app
runs and applies them as they happen. The switch is stored in the database and takes effect
immediately. Changes made while it was off (or while the app was closed) still need a Rescan.

A folder added from
the UI is scanned once when it is added. Folders listed in `config.toml` are registered but stay
"Not scanned yet" until you rescan them. If the watcher loses events (buffer overflow), the folder
is marked "Needs rescan" instead of being rescanned on its own. Set `scan_on_startup = true` to
scan every root at startup.

## Include folders

`include = ['D:\Photos\2024', 'E:\Work']` in `config.toml` limits indexing to those folders.
Each must lie inside a root. Only the included folders, their contents, and the folder chain
leading to them are scanned, shown and searchable. A root with no include inside it shows
nothing. Leave `include` empty (the default) to index whole roots.

## Videos and images only

`media_only = true` indexes only video and image files (mp4, mkv, avi, mov, jpg, png, heic, …);
folders are always kept. `media_extensions = ["mp4", "jpg", …]` replaces the built-in list.

When `include`, `exclude` or the media settings change, the next start prunes the cached index
to match (no rescan needed), so excluded folders and files disappear immediately. Folders or
files that became newly allowed are picked up by **Rescan** (the root shows "Needs rescan").

## Status bar

Selecting a single item shows its details: for a file, size, dimensions, duration (videos,
read through the Windows property system like Explorer's Details pane) and modified date; for
a folder, the number of files and folders below it and their total size.

The status bar shows this app's CPU and RAM (working set) and the system's, every 2 seconds.

## Using it

| Action | Keys / mouse |
|---|---|
| Search popup | `/`, `Ctrl+K`, `Ctrl+F` — `↑/↓`, `Enter`, `Esc` |
| Open folder | double-click, `Enter` |
| Play a video | double-click, `Enter` (mp4, mkv, webm, mov, avi, wmv, ts, m2ts, mpg, 3gp, …: whatever Media Foundation decodes) |
| In the player | `↑/↓` volume, `←/→` seek −/+ 5 s, `Shift+←/→` previous / next video, `Space` play/pause, `F` fullscreen, `Esc` close |
| Type a path | click the empty part of the address bar |
| Up / back / forward | `Backspace` or `Alt+↑` / `Alt+←` / `Alt+→` (mouse back / forward buttons work too, while browsing, not in the player) |
| Select | click, `Ctrl+click`, `Shift+click`, arrows, `Shift+arrows`, `Ctrl+A`, type-ahead |
| Icon size | `Ctrl+wheel` or the view menu |

Search is typo-tolerant (`reprot` → `report.pdf`), accent-insensitive (`bao cao` → `Báo cáo`),
matches word prefixes and infixes, splits camelCase / snake_case, and supports `ext:pdf,docx`
and `type:folder|file` filters. Picking a file opens its folder with the file selected.

Videos open in a centered player over a dimmed background (click outside it to close). The
playlist on the right lists the folder's videos in the current sort order; click one to play it.
Playback moves on to the next video when one ends; the autoplay button next to full screen in the
controls turns that off (on by default, remembered). The player remembers where you stopped in
each video and resumes there, with a "Start over" link. While it is open, the `/` search shortcut
and grid keys are off. Clicking the video doesn't pause it: use the Play/Pause button or `Space`
(double-click toggles full screen).

## Video benchmark

`desktop/src/video/bench.rs` measures the playback pipeline headless: open and seek latency,
frames delivered vs dropped, per-frame copy cost on the zero-copy and CPU paths, CPU %, peak and
retained memory, and repeated sessions (to catch leaks).

```powershell
$env:PE_BENCH_VIDEO="D:\clips\sample.mp4"
cargo test --release video_bench -- --ignored --nocapture
```

Options: `PE_BENCH_SECS` (default 15), `PE_BENCH_FAST=1` (adds a 2x phase), `PE_BENCH_CYCLES`
(default 3), `PE_BENCH_AUDIO=1` (with sound), `PE_BENCH_OUT=<file.json>`.

## How it works

```
desktop/src
  main.rs        startup: single instance, config, tokio runtime, engine, window
  app.rs         UI state: routing, history, listing, selection, keyboard map
  bridge.rs      runs engine calls off the UI thread, delivers results + live events
  views/         grid, toolbar, status bar, spotlight, settings, password, video player
  video/         Media Foundation player: IMFMediaEngine (DXVA) -> D3D11 texture -> OpenGL
                 (zero-copy WGL_NV_DX_interop2, CPU copy fallback); bench.rs = benchmark
  engine/
    service.rs   Core: the engine's API used by the UI
    config.rs    config.toml, path normalisation, include/exclude/media filters
    db.rs        SQLite (WAL): entries(path UNIQUE NOCASE, parent_id), subtree ops by path range
    scanner.rs   reconcile scan: I/O threads list dirs, one writer diffs per directory
    watcher.rs   ReadDirectoryChangesW per root: rename pairing, overflow -> "needs rescan"
    sync.rs      single writer thread: debounced change batches, DB + index together
    search.rs    Tantivy schema (exact / words / prefixes / trigrams) and ranking
    text.rs      shared name analysis (folding, word split, highlight)
    thumbs.rs    IShellItemImageFactory on STA workers -> WebP disk cache
    props.rs     media dimensions / duration via the Windows property system
    monitor.rs   process and system CPU / RAM samples
```

- **Sync**: a rescan reconciles a root (only changed rows are written; ~0.3 s for 85k entries
  when nothing changed). With Live updates on, changes arrive from the watcher, are debounced (300 ms)
  and applied in one transaction; folder renames rewrite descendant paths in a single SQL
  statement instead of rescanning. Lost events (buffer overflow) mark that root "needs rescan".
  The UI is notified of each changed folder and refreshes it.
- **Search**: only names are indexed; paths are joined from SQLite, so a folder rename touches one
  document. If the index and the DB disagree at startup the index is rebuilt from the DB.
- **Hardware**: no polling; scanner and thumbnail threads run at background CPU/IO priority;
  thumbnails are rendered only for tiles in view and cached on disk (LRU-ish, capped); the grid
  draws only visible rows. Measured: 85k entries indexed in 7 s (debug build), ~40–70 MB RAM
  for the engine, 1–4 ms searches, idle CPU 0.

## Tests

```powershell
cargo test            # search ranking, typo/infix/diacritics, subtree rename, text analysis
```

Limitations: opening non-video files is not implemented yet; live watching is Windows-only
(other OSes only get scans); symlinks/junctions are skipped.
