# Private Explorer

Local-only native Windows app that indexes folders and drives, keeps the index live, and shows it in an Explorer-like grid with a `/` Spotlight search.
- **One Rust crate** in `desktop/` (package and exe `private-explorer`): an egui 0.33 window on the **glow** (OpenGL) renderer, Media Foundation for video, and the indexing engine (SQLite, Tantivy) in `desktop/src/engine/`, called in-process. No HTTP server, no web UI.
- The root `Cargo.toml` is a workspace with the single member `desktop` (it holds the profiles).

`README.md` has the user-facing docs and the keyboard map.

## Commands

```powershell
cargo build --release             # target\release\private-explorer.exe
cargo test                        # search ranking, db subtree ops, text analysis, config
cargo run -- --config <path>
```

- **Startup (`desktop/src/main.rs`):** `platform::single_instance` (named mutex `Local\PrivateExplorerDesktop`; a second launch restores and foregrounds the first window, found by exe path, and exits) → `Config::load` → 2-worker tokio runtime → `Core::start` → `eframe::run_native` (`Renderer::Glow`).
  - After the window closes: `core.shutdown()` (10 s cap), then the runtime is shut down.
  - Release builds use `windows_subsystem = "windows"` and log to `%LOCALAPPDATA%\PrivateExplorer\logs\desktop.log`. A fatal error shows a `MessageBoxW`. `build.rs` embeds `icons/icon.ico` via `app.rc` (embed-resource).
  - **Glow, not wgpu:** video frames are blitted into a GL texture registered with `frame.register_native_glow_texture`, and egui draws the controls on top of the video.
  - **Window geometry** is stored by `store::WindowGeom` in `window.json` (eframe storage dir `%APPDATA%\PrivateExplorer\data`), not by eframe: `persist_window` is off, because eframe saves a minimized window as 0×0 at -32000 and then reopens at 64×64. eframe still *reads* its `"window"` key, so `App::save` blanks it.
- **Config:** `config.toml` at the repo root is the user's own file (gitignored). Don't overwrite it. `config.example.toml` is the template. Flags: `--config <path>`, `--reset-password`. Old configs may still contain `bind` / `open_browser`; unknown keys are ignored.
- **Testing without touching real data:** use a separate config with its own `data_dir` (e.g. in a temp folder). The default data dir is `%LOCALAPPDATA%\PrivateExplorer`.

## Engine (desktop/src/engine)

- **`mod.rs`**: declares the modules (only `config` is `pub`) and re-exports what the UI uses (`Core`, `Entry`, `Child`, `RootInfo`, `EntryInfo`, `EntryWithAncestors`, `SearchHit`, `SearchOut`, `EngineEvent`, `Snapshot`, `AuthError`, `MIN_PASSWORD_LEN`, `natural_cmp`).
- **`service.rs`**: `Core` (Clone), the engine's API. `Core::start` does the whole startup (storage, roots seeding, sync thread, thumbs, monitor); it must run inside a tokio runtime. Methods: roots / add / remove / rescan / rescan_all, `get`, `entry` (with ancestors), `children`, `info`, `lookup`, `search`, `thumb` (async; snaps px to 96/256), `subscribe`, `monitor`, and the password calls (`AuthError`). Most block on SQLite/Tantivy, so the UI calls them through `bridge.rs`.

- **`sync.rs`**: the single writer thread. It alone owns the SQLite write connection and the Tantivy `IndexWriter`. Everything that mutates goes through `Cmd` messages on a crossbeam channel: `StartRoot { id, scan }`, `Rescan`, `RemoveRoot`, `Fs`, `RebuildIndex`, `ApplyFilter`, `SetWatch`, `Shutdown`.
  - **Live watching is a switch, off by default.** Stored in `settings` under `WATCH_KEY` (`"1"` = on), loaded into `Hub::watching` (AtomicBool) by `Core::start`. `start_root` starts a watcher only when it is on. `Core::set_watch` flips the atomic and sends `SetWatch`, which persists it and starts (`ensure_watcher`) or drops all watchers. UI: "Live updates" button in Settings; status texts read `Core::watching()`.
  - **Filter signature:** `Config::filter_signature()` (include, exclude, media settings) is stored in `settings` under `FILTER_KEY`. When it differs at startup, `ApplyFilter` is sent, which deletes cached entries the filter no longer allows (no rescan) and, if a filter was stored before, marks roots stale (a widened filter needs a Rescan). Any new filter setting must go into the signature.
  - **Scans are manual.** Startup sends `StartRoot { scan: cfg.scan_on_startup }` (default false): it watches and serves the cache. Only `add_root` passes `scan: true`. Watcher overflow or a failed batch calls `Hub::mark_stale` (shown as "Needs rescan") instead of scanning.
  - Fs changes are debounced (300 ms, max 2 s) and applied in one transaction per root.
  - After each batch it broadcasts `EngineEvent::DirChanged`.
  - Exception: `Core::add_root` inserts root rows directly (busy_timeout covers contention), then sends `StartRoot`.
- **`scanner.rs`**: `scan_tree` reconciles a subtree.
  - I/O worker threads only `read_dir`. On Windows `DirEntry::metadata` is free; don't add per-file stat or open calls.
  - The calling thread diffs each directory's listing against its DB children. It writes only changes and deletes missing children with their subtree, so it is a complete mark-and-sweep with no global "seen" set.
  - It manages its own transactions only if `conn.is_autocommit()`, because it is also called inside a sync batch transaction.
- **`watcher.rs`**: a custom `ReadDirectoryChangesW` watcher, one blocking thread per root, 64 KB buffer. **Don't replace it with `notify` / `notify-debouncer-full`:**
  - on Windows their `FileIdMap` cache walks and opens every file and keeps all paths in RAM;
  - without that cache, renames aren't paired;
  - notify ignores the 0-byte overflow return and loses events silently.

  This watcher pairs OLD_NAME/NEW_NAME into `Renamed`, and turns a 0-byte return into `Overflow`, which marks the root stale. Stop = flag + `CancelIoEx` loop in `Drop`.
- **`db.rs`**: the `entries` table.
  - `path` is `COLLATE NOCASE UNIQUE`. Subtrees are selected with a range, `path >= 'X\' AND path < 'X]'` (`\`+1 = `]`), never `LIKE`, because `_` and `%` appear in file names. See `subtree_range`.
  - A folder rename is one UPDATE that rewrites the path prefix (`move_entry`).
  - `ReadPool` is a small reusable pool of read connections for `Core`'s queries.
- **`search.rs`**: Tantivy indexes **names only**, plus `id`/`root`/`dir`/`ext`. Paths come from SQLite after the search, so a folder rename re-indexes one document.
  - Fields: `exact` (folded full name), `words` (split words), `prefix` (edge n-grams 1..15 of each word and of the compact stem, built in Rust), `tri` (trigrams for infix matches). All analysis is done in Rust (`text.rs`), and the Tantivy tokenizer is a plain whitespace tokenizer named `"ws"`.
  - Ranking per token: word 6 > prefix 3 > fuzzy 1 (distance 1 at 4+ chars, 2 at 8+) > trigram 0.3. Tokens are ANDed, and an exact full-name match gets +20.
  - **Bump `SCHEMA_VERSION` whenever fields or analysis change.** The index is then wiped and rebuilt from SQLite. It is also rebuilt at startup when `num_docs != count(entries)`, which is the crash-consistency strategy.
- **`text.rs`**: `fold` (lowercase, strip diacritics, `đ`→`d`), `words` (camelCase, digits and separators), `prefixes`, `trigrams_of`, `highlight` (code-point ranges), `natural_cmp`.
- **`thumbs.rs`**: `IShellItemImageFactory::GetImage` on COM STA threads, the same source as Explorer (preview if a handler exists, else the type icon).
  - Pixel handling: BGRA → RGBA, alpha all zero means opaque, premultiplied alpha gets un-premultiplied. Output is lossless WebP.
  - Disk cache at `data_dir/thumbs/xx/<xxh3>.webp`, keyed by path, mtime, size and px. Sizes are snapped to 96 or 256.
  - Jobs whose request was dropped (`reply.is_closed()`) are skipped.
- **Password**: argon2 PHC string in the `settings` table (`PASSWORD_KEY`), checked by `Core::{setup,verify,change}_password`. The UI asks for it at every start (`views/auth.rs`). `--reset-password` deletes the stored hash at startup.
- **`props.rs`**: media dimensions and duration via `SHGetPropertyStoreFromParsingName` (MTA, once per blocking thread), used by `Core::info`. Folders get recursive totals from `db::subtree_stats` instead.
- **`monitor.rs`**: samples process and system CPU/RAM every 2 s through Win32 calls (no crate) and broadcasts `EngineEvent::Monitor`.
- **`events.rs`**: `Hub` = broadcast sender + per-root scan state shown in the roots list.

## UI (desktop/src)

Each `views/*.rs` is one screen or overlay (grid, toolbar, statusbar, spotlight, settings, auth, player).
- **`bridge.rs`**: every `Core` call runs off the UI thread (`spawn_blocking` on the runtime) and returns a `Msg` through a channel plus `request_repaint`. Results carry a generation number, so stale ones are dropped. `core.subscribe()` is forwarded as `Msg::Event`; `Lagged` becomes `Resync`.
- **`app.rs`**: route + back/forward stacks, `{dir, items}` listing (used only when `dir` matches the route, so a stale listing can't clear the pending selection), selection/focus/anchor **by id** (survives sorting and live refreshes), `pending_select` (Explorer-style reselect of the folder we came from), 150 ms debounces, the full keymap, mouse side buttons (Extra1/Extra2 → back/forward, ignored while an overlay is open), Ctrl+wheel icon size, title. Sorting is client-side: natural order, folders first. **`store.rs`**: prefs, `videoResume` (300 most recent; saved only if ≥ 5 s and not within min(10 s, 10%) of the end) and `WindowGeom`.
- **`theme.rs`**: `Palette::{LIGHT, DARK}` (follows `visuals.dark_mode`), Segoe UI / Consolas fonts from `C:\Windows\Fonts`, with a CJK fallback (Microsoft YaHei UI = `msyh.ttc` face 1, else JhengHei / SimSun) in every family; line metrics come from the first font, so the fallback doesn't shift layout. Font files are **memory-mapped** (`memmap2`, leaked → `FontData::from_static`): epaint clones `from_owned` bytes (and again on each atlas rebuild), which kept msyh.ttc (~20 MB) twice in private memory. **Idle trim** (`App::idle_trim`): after a burst of work (unlock, listing load, thumbnail results, player), once the app has been quiet for `IDLE_TRIM` (5 s), it empties the working set (`platform::trim_working_set_after`, the same trim the player does on close) if it grew by `TRIM_GROWTH` (32 MB) since the last trim (`platform::last_trim_ws`). This only lowers the working set the status bar and Task Manager show; private bytes (commit) don't change. Each trim logs `trim: working set X → Y MB`. **`icons.rs`**: SVG icons rasterized with resvg (`egui_extras` svg) at physical size and cached. **`widgets.rs`**: buttons, `text_input`, `select`, `backdrop`, `card`.
- **`thumbs.rs`**: texture cache (1500), at most 96 requests in flight; a request not used in a frame is aborted (the oneshot closes, so the engine skips the job). "busy" is retried after 400 ms.
- **`views/grid.rs`**: hand-virtualized geometry (PAD 12, 2 overscan rows, `tile_at` hit testing).
- **`video/`**: Media Foundation playback, no external DLL.
  - `mf.rs`: `IMFMediaEngine` in **frame-server mode** on a D3D11 device (`d3d.rs`, `VIDEO_SUPPORT` + multithread-protected, given to MF through an `IMFDXGIDeviceManager` → DXVA decode). MF also does audio (WASAPI) and A/V sync. Files open through `MFCreateFile` + `SetSourceFromByteStream` (no URL escaping). Events come through an `#[implement(IMFMediaEngineNotify)]` callback on MF threads (`windows-core` is a direct dependency for the macro): it only queues them (never call into the engine from it) and wakes egui.
  - **Frames:** `OnVideoStreamTick` is called through the vtable directly, because the generated wrapper maps S_FALSE ("no new frame") to `Ok` too. On a new frame (or after load, seek or resize), `TransferVideoFrame` scales and converts it into a BGRA D3D11 texture at the **fitted** size (`player::fit_px`, so the bars are never copied). From there it reaches the `Surface` texture in one of two ways:
    - by `WGL_NV_DX_interop2` (`interop.rs`: lock, `glBlitFramebuffer`, unlock);
    - or, when the interop is missing or fails (GL on another GPU), by staging copy, `Map` and `glTexSubImage2D`. `PE_VIDEO_CPU_COPY=1` forces this fallback.

    egui leaves `GL_SCISSOR_TEST` on, so it's disabled before the blit or clear.
  - **In frame-server mode a seek only completes (`SEEKED`) once the app pulls the new frame.** So `Engine::next_repaint` keeps the UI ticking while seeking or while a frame is pending. While playing, it wakes when the next frame is due by the media clock (one repaint per video frame); while paused, it doesn't wake at all.
  - At rates above 2× MF delivers only key frames (thinning).
  - **Lifetime:** `Engine` lives only while the player is open. `App::release_video` (player close, lock) drops it, shrinks the `Surface` texture to 1×1, and trims the working set 1 s later (`platform::trim_working_set_soon`).
    - Drop order: MF `Shutdown`, then the GL interop registrations, then the D3D device. This must happen while GL is current (inside `update` or `App::on_exit`).
    - The `Surface` (GL texture + FBO) is created once and reused, because eframe can't unregister a native texture.
    - `MFStartup` runs once and MF is never shut down. The first session leaves some private memory behind (driver and MF DLLs); later sessions don't add to it.
  - Volume is cubed (0..1 → `SetVolume(v³)`), as mpv did. Arrow-key seeks are key-frame seeks (`seek_fast`); the seek bar, resume and "Start over" are exact.
  - `bench.rs`: the `#[ignore]`d `video_bench` test (headless, same `mf`/`d3d` code; see README). It uses `engine::monitor::process_sample`.
- **`views/player.rs`**: centered modal with a playlist (the folder's videos in grid order) and custom auto-hiding controls. While it is open, the global keymap is off; the player handles `↑/↓` volume, `←/→` seek ±5 s, `Shift+←/→` prev/next, Space, F and Esc. A single click on the video does nothing (only the Play/Pause button and Space toggle it); double-click toggles full screen. Auto-advance at EOF follows `Prefs::autoplay_next` (default on; toggle button next to full screen in the controls).
- **egui gotchas (0.33):**
  - The context lock is not re-entrant. Never call `ctx.*` inside `ctx.data_mut` / `ctx.input` closures; it deadlocks with "Failed to acquire RwLock".
  - Clamp every computed width with `.max(..)`; a tiny window gives negative widths, which panic.
  - Inside an `allocate_exact_size` rect, use `ui.new_child`, not `ui.put`: `put` moves the cursor back and the next widget overlaps.
  - `request_repaint_after(d)` fires `predicted_dt` (one display frame) early, and any `d` under a frame becomes an immediate repaint. For precise wakes, add `predicted_dt` back (see `player::stage_ui`). Repainting at the display rate also makes the GL driver busy-wait in `SwapBuffers` (vsync): that took video playback from ~15% to ~90% of a core.
- **Testing the window** (debug builds, never steal focus; the user may be in a full-screen game, and the OpenKey Vietnamese IME garbles synthetic typing):
  - `PE_SCREENSHOT=<dir>` saves `<screen>-<theme>.png` once each screen is stable. Writing a name into `<dir>/request.txt` saves `<name>.png` on demand. Frames are read back from GL, so the window needs no focus.
  - `<dir>/input.txt` injects egui input: `click x y`, `dblclick`, `rclick`, `move`, `wheel x y dy`, `ctrlwheel`, `theme light|dark|system` (points).
  - Keys: `PostMessage` WM_KEYDOWN/WM_CHAR/WM_KEYUP to the window's HWND. Avoid Telex letters (a e o w d s f r x j) in typed text; OpenKey doubles them.
  - `PE_TEST_PASSWORD` auto-unlocks (the password is still verified) and also completes first-run *Setup* with that password, so a fresh test `data_dir` works. It also skips the single-instance mutex, so a debug test instance can run next to the user's own window.
  - Use a test config with its own `data_dir`. Stop test instances by PID (`CloseMainWindow`), never by image name.

## Gotchas and conventions

- **Toolchain:** rustc 1.90. The workspace uses `resolver = "3"` + `rust-version` so cargo picks compatible crates.
  - Majors are pinned on purpose (eframe 0.33, tantivy 0.24, rusqlite 0.37, windows 0.61, image 0.25). Newer majors exist with different APIs.
  - Before changing a version, check the signatures in `~/.cargo/registry/src/*/<crate>-<ver>`.
- **windows 0.61 call style:** handle-ish arguments are `Option<…>` (`GetDC(None)`), and `HGDIOBJ(hbmp.0)` converts a bitmap handle for `GetObjectW`/`DeleteObject`. Needed features are listed in `desktop/Cargo.toml`. Add new ones there.
- Tokio features: `rt-multi-thread`, `time`, `sync`, `fs` (thumbnail disk cache).
- **Module name is `engine`, not `core`**: a local `core` module would clash with Rust's `core` crate in paths.
- **Paths:** stored canonical (`dunce::canonicalize`, no `\\?\` prefix, drive roots keep their trailing `\`). Use `config::dir_prefix` and `path_is_within` (case-insensitive). Roots may not overlap (checked in `add_root` and at config seeding). The data dir is always excluded from indexing.
- **Includes:** `include` (config only) is applied by `config::path_allowed`, which allows paths inside an include and the ancestors of an include. Two places use it: `scan_tree` skips disallowed children, so the sweep prunes them, and `Ctx::is_excluded` covers live events. When `include` is non-empty, a root with no include inside it is empty.
- **Media filter:** `media_only` + `media_extensions` (normalized lowercase, no dot) go through `config::file_allowed`, applied to files only (never folders) in three places: `scanner::list_dir` (workers), `Ctx::reconcile_path` (live events) and `apply_filter` (startup prune).
- **Excludes:** the `exclude` config matches whole names case-insensitively. Symlinks and junctions are skipped (prevents cycles).
- **Timestamps:** `mtime` is in milliseconds since the epoch.
- **Release profile:** `panic = "abort"`, thin LTO, strip. Dependencies are built at opt-level 2 even in dev (fast debug runs).

## Not implemented / ideas

- Opening non-video files (double-click shows a status message).
- Highlighting of fuzzy-only matches.
- Rubber-band (drag) selection and a context menu.
- A tray icon / close-to-tray, auto-start, and an installer. Window blur behind the player (egui can't blur).
- Live watching on non-Windows systems (the stub watcher only allows manual rescans).
