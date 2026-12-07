# Private Explorer

Local-only web app that indexes Windows folders and drives, keeps the index live, and shows it in an Explorer-like grid with a `/` Spotlight search.
- **Back end:** Rust in `server/` (axum, SQLite, Tantivy).
- **Front end:** React 19 + Vite 8 + TypeScript 7 in `web/`.
- **Packaging:** the UI is embedded into one exe with rust-embed.

`README.md` has the user-facing docs and the keyboard map.

## Commands

```powershell
npm --prefix web run build        # tsc --noEmit + vite build -> web/dist (REQUIRED before a release cargo build)
cargo build --release             # exe embeds web/dist at compile time
cargo test                        # from repo root or server/ (search ranking, db subtree ops, text analysis)
npm --prefix web run typecheck
cargo run -- --config <path> --open
npm --prefix web run dev          # :5173, proxies /api -> $env:PE_API or 127.0.0.1:7878
.\run.ps1 [-Mode debug|release|dev] [-Config p] [-Open] [-SkipWeb]   # build + run; children in a kill-on-close job
.\install-shortcuts.ps1           # Start Menu "Private Explorer" -> launch.ps1, "Stop Private Explorer" -> stop.ps1
```

- **Launcher:** `launch.ps1` starts the existing release exe hidden if `/api/auth/status` doesn't answer, without building. Its logs go to `%LOCALAPPDATA%\PrivateExplorer\logs`. It then opens the UI in Brave by path, because the default browser (Edge) must stay unchanged. The shortcuts run through `conhost --headless` so no console window flashes.

- **Embedding:** debug builds serve `web/dist` from disk at runtime (rust-embed debug behavior), so a UI rebuild needs no cargo rebuild. Release builds embed it: rebuild the UI first. `#[allow_missing = true]` means a missing `dist` compiles fine and shows a placeholder page.
- **Config:** `config.toml` at the repo root is the user's own file (gitignored). Don't overwrite it. `config.example.toml` is the template.
- **Testing without touching real data:** use a separate config with its own `bind` port and `data_dir` (e.g. in a temp folder). Calls need a session: `POST /api/auth/setup` (fresh data dir) or `/api/auth/login` with `curl -c jar`, then `-b jar`. The default data dir is `%LOCALAPPDATA%\PrivateExplorer`.

## Architecture (server/src)

- **`sync.rs`**: the single writer thread. It alone owns the SQLite write connection and the Tantivy `IndexWriter`. Everything that mutates goes through `Cmd` messages on a crossbeam channel: `StartRoot { id, scan }`, `Rescan`, `RemoveRoot`, `Fs`, `RebuildIndex`, `ApplyFilter`, `Shutdown`.
  - **Filter signature:** `Config::filter_signature()` (include, exclude, media settings) is stored in `settings` under `FILTER_KEY`. When it differs at startup, `main` sends `ApplyFilter`, which deletes cached entries the filter no longer allows (no rescan) and, if a filter was stored before, marks roots stale (a widened filter needs a Rescan). Any new filter setting must go into the signature.
  - **Scans are manual.** Startup sends `StartRoot { scan: cfg.scan_on_startup }` (default false): it watches and serves the cache. Only `add_root` passes `scan: true`. Watcher overflow or a failed batch calls `Hub::mark_stale` (shown as "Needs rescan") instead of scanning.
  - Fs changes are debounced (300 ms, max 2 s) and applied in one transaction per root.
  - After each batch it broadcasts `DirChanged` through SSE.
  - Exception: the API inserts root rows directly (busy_timeout covers contention), then sends `StartRoot`.
- **`scanner.rs`**: `scan_tree` reconciles a subtree.
  - I/O worker threads only `read_dir`. On Windows `DirEntry::metadata` is free; don't add per-file stat or open calls.
  - The calling thread diffs each directory's listing against its DB children. It writes only changes and deletes missing children with their subtree, so it is a complete mark-and-sweep with no global "seen" set.
  - It manages its own transactions only if `conn.is_autocommit()`, because it is also called inside a sync batch transaction.
- **`watcher.rs`**: a custom `ReadDirectoryChangesW` watcher, one blocking thread per root, 64 KB buffer. **Don't replace it with `notify` / `notify-debouncer-full`:**
  - on Windows their `FileIdMap` cache walks and opens every file and keeps all paths in RAM;
  - without that cache, renames aren't paired;
  - notify ignores the 0-byte overflow return and loses events silently.

  This watcher pairs OLD_NAME/NEW_NAME into `Renamed`, and turns a 0-byte return into `Overflow`, which triggers a root rescan. Stop = flag + `CancelIoEx` loop in `Drop`.
- **`db.rs`**: the `entries` table.
  - `path` is `COLLATE NOCASE UNIQUE`. Subtrees are selected with a range, `path >= 'X\' AND path < 'X]'` (`\`+1 = `]`), never `LIKE`, because `_` and `%` appear in file names. See `subtree_range`.
  - A folder rename is one UPDATE that rewrites the path prefix (`move_entry`).
  - `ReadPool` is a small reusable connection pool for API handlers, which run DB work through `spawn_blocking`.
- **`search.rs`**: Tantivy indexes **names only**, plus `id`/`root`/`dir`/`ext`. Paths come from SQLite after the search, so a folder rename re-indexes one document.
  - Fields: `exact` (folded full name), `words` (split words), `prefix` (edge n-grams 1..15 of each word and of the compact stem, built in Rust), `tri` (trigrams for infix matches). All analysis is done in Rust (`text.rs`), and the Tantivy tokenizer is a plain whitespace tokenizer named `"ws"`.
  - Ranking per token: word 6 > prefix 3 > fuzzy 1 (distance 1 at 4+ chars, 2 at 8+) > trigram 0.3. Tokens are ANDed, and an exact full-name match gets +20.
  - **Bump `SCHEMA_VERSION` whenever fields or analysis change.** The index is then wiped and rebuilt from SQLite. It is also rebuilt at startup when `num_docs != count(entries)`, which is the crash-consistency strategy.
- **`text.rs`**: `fold` (lowercase, strip diacritics, `đ`→`d`), `words` (camelCase, digits and separators), `prefixes`, `trigrams_of`, `highlight` (code-point ranges, which the UI splits with `Array.from`), `natural_cmp`.
- **`thumbs.rs`**: `IShellItemImageFactory::GetImage` on COM STA threads, the same source as Explorer (preview if a handler exists, else the type icon).
  - Pixel handling: BGRA → RGBA, alpha all zero means opaque, premultiplied alpha gets un-premultiplied. Output is lossless WebP.
  - Disk cache at `data_dir/thumbs/xx/<xxh3>.webp`, keyed by path, mtime, size and px. Sizes are snapped to 96 or 256.
  - Jobs whose request was dropped (`reply.is_closed()`) are skipped. The URL carries `?v=mtime-size`, so responses are `immutable`.
- **`api.rs`**: REST under `/api`, SSE `/api/events` (ends on shutdown through a watch channel), and the SPA fallback.
  - The `local_only` middleware rejects non-loopback `Host` headers. That is why the Vite proxy uses `changeOrigin: true`.
  - `GET /api/file/{id}` streams an indexed file's bytes through `tower_http::services::ServeFile` (Range, conditional requests, mime type), used by the video player. Only ids in the index can be served. `video/` and `audio/` responses are excluded from compression.
- **`auth.rs`**: UI password. argon2 PHC string in the `settings` table (`PASSWORD_KEY`). Sessions are in-memory random tokens in an `HttpOnly; SameSite=Strict` session cookie `pe_session`, so a restart locks the UI.
  - `/api/auth/{status,setup,login,logout,change}` are public. Every other `/api` route sits behind the `require_auth` route_layer (401 `{"error":"locked"}`). The SPA shell stays public.
  - `--reset-password` deletes the stored hash at startup.
- **`props.rs`**: media dimensions and duration via `SHGetPropertyStoreFromParsingName` (MTA, once per blocking thread), used by `GET /api/entries/{id}/info`. Folders get recursive totals from `db::subtree_stats` instead.
- **`monitor.rs`**: samples process and system CPU/RAM every 2 s through Win32 calls (no crate). It broadcasts `ServerEvent::Monitor` and serves the last sample at `/api/monitor`.
- **`events.rs`**: `Hub` = broadcast sender + per-root scan state shown in `/api/roots`.

## Front end (web/src)

- **`components/AuthGate.tsx`** wraps `<App/>` in `main.tsx`: the setup or unlock popup. App mounts only when unlocked. A 401 from `api.ts` dispatches the `pe-locked` window event, which shows the popup again.
- **`App.tsx`** holds the state.
  - Hash routing: `#/` is home (roots), `#/d/{id}?sel={childId}`. Browser history is the back/forward stack.
  - The listing is stored as `{dir, items}` and used only when `dir === route.id`. This fixed a bug where a stale listing cleared the pending selection.
  - `pendingSelect` = `sel` param, or the folder we came from (Explorer-style reselect when going up or back).
  - Selection and focus are tracked by **id**, not index, so they survive sorting and live refreshes.
  - Sorting is client-side: `Intl.Collator` numeric, folders first.
- **`components/FileGrid.tsx`**: a hand-written virtualized grid (absolute-positioned tiles, rows in view + 2 overscan), with an imperative handle for `cols`, `ensureVisible` and `pageRows`. No virtualization library, on purpose.
- **`VideoPlayer.tsx`**: a centered modal `<video>` over a blurred dark backdrop, with a clickable playlist on the right (thumbnails via `thumbUrl`). It is opened by `openIndex` for `isVideo` files (`api.ts` `VIDEO_EXTS`).
  - The playlist is a snapshot of the folder's videos in grid order. While it is open, App's global key handler returns early (so `/` is disabled), and the player's own capture-phase listener handles `↑/↓` volume, `←/→` seek ±5 s, `Shift+←/→` prev/next, Space, F and Esc.
  - Resume positions are kept in localStorage `videoResume` (`"id:size"` → seconds, 300 most recent). A position is saved only if it is ≥ 5 s and not within min(10 s, 10%) of the end.
- **`SpotlightSearch.tsx`**: 80 ms debounce + AbortController. **`RootsSettings.tsx`**: add, rescan and remove roots. **`AddressBar.tsx`**: breadcrumbs, typed-path lookup, sort and view controls.
- Styles are one global `styles.css` with CSS variables and a dark mode that follows the OS (no CSS modules).

## Gotchas and conventions

- **Toolchain:** rustc 1.90. The workspace uses `resolver = "3"` + `rust-version` so cargo picks compatible crates.
  - Majors are pinned on purpose (axum 0.8, tantivy 0.24, rusqlite 0.37, windows 0.61, image 0.25). Newer majors exist with different APIs.
  - Before changing a version, check the signatures in `~/.cargo/registry/src/*/<crate>-<ver>`.
- **windows 0.61 call style:** handle-ish arguments are `Option<…>` (`GetDC(None)`), and `HGDIOBJ(hbmp.0)` converts a bitmap handle for `GetObjectW`/`DeleteObject`. Needed features are listed in `server/Cargo.toml`. Add new ones there.
- Tokio needs the `fs` and `net` features (already enabled).
- **Paths:** stored canonical (`dunce::canonicalize`, no `\\?\` prefix, drive roots keep their trailing `\`). Use `config::dir_prefix` and `path_is_within` (case-insensitive). Roots may not overlap (checked in the API and at config seeding). The data dir is always excluded from indexing.
- **Includes:** `include` (config only) is applied by `config::path_allowed`, which allows paths inside an include and the ancestors of an include. Two places use it: `scan_tree` skips disallowed children, so the sweep prunes them, and `Ctx::is_excluded` covers live events. When `include` is non-empty, a root with no include inside it is empty.
- **Media filter:** `media_only` + `media_extensions` (normalized lowercase, no dot) go through `config::file_allowed`, applied to files only (never folders) in three places: `scanner::list_dir` (workers), `Ctx::reconcile_path` (live events) and `apply_filter` (startup prune).
- **Excludes:** the `exclude` config matches whole names case-insensitively. Symlinks and junctions are skipped (prevents cycles).
- **Timestamps:** `mtime` is in milliseconds since the epoch, on both server and client.
- **Release profile:** `panic = "abort"`, thin LTO, strip. Dependencies are built at opt-level 2 even in dev (fast debug runs).
- **UI checks:**
  - Headless `msedge --screenshot` with `--virtual-time-budget` hangs because the SSE stream never settles, and plain `--timeout` screenshots too early.
  - Use `playwright-core` with `chromium.launch({ channel: "msedge" })`, installed in a temp folder (not a project dependency).

## Not implemented / ideas

- Opening non-video files (double-click shows a status message), and transcoding formats the browser can't play (avi, wmv, flv…).
- Highlighting of fuzzy-only matches.
- Rubber-band (drag) selection and a context menu.
- A tray icon or auto-start.
- Live watching on non-Windows systems (the stub watcher only allows manual rescans).
