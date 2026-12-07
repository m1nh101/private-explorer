# Private Explorer

Local web app that indexes folders/drives into SQLite + Tantivy, keeps the index in sync live
through the Windows directory-change API (`ReadDirectoryChangesW`), and shows it in an
Explorer-like grid with Shell thumbnails and a Spotlight-style search (`/`).

## Run

```powershell
npm --prefix web install
npm --prefix web run build          # UI -> web/dist (embedded into the exe at release build)
cargo build --release
.\target\release\private-explorer.exe --open
```

Then add folders with the gear icon, or list them in `config.toml` (see `config.example.toml`).
The release exe is self-contained: copy `target\release\private-explorer.exe` anywhere.

## Start Menu / Command Palette shortcut

```powershell
.\run.ps1 -Mode release        # build once (and again after changes), then Ctrl+C
.\install-shortcuts.ps1        # creates "Private Explorer" and "Stop Private Explorer"
```

**Private Explorer** (`launch.ps1`):
- If the server is not running, it starts `target\release\private-explorer.exe` hidden, with `config.toml`. It never builds.
- It then opens the UI in Brave. The system default browser is not changed.
- The server keeps running after you close the browser.
- Logs are written to `%LOCALAPPDATA%\PrivateExplorer\logs`.

**Stop Private Explorer** (`stop.ps1`) stops the server. `run.ps1` also stops it before building.

Run `install-shortcuts.ps1` again if you move the repo. If Command Palette doesn't list the new shortcuts yet, run its "Reload" command.

## Password

The first visit opens a popup to set a password (4+ characters). After that, every new browser
session, and every server restart, asks for it again. The gear dialog has **Lock now** and a
change-password form (changing it signs out other sessions). Forgot it? Start once with
`--reset-password` and the next visit asks for a new one. The index itself is not touched.

## Scanning is manual

Startup does **not** scan. The app serves the cached index (SQLite + Tantivy in the data dir)
right away and keeps watching roots for live changes. To pick up changes made while the app was
closed, click **Rescan** (per folder) or **Rescan all** in the gear dialog. A folder added from
the UI is scanned once when it is added. Folders listed in `config.toml` are registered but stay
"Not scanned yet" until you rescan them. If the watcher loses events (buffer overflow), the folder
is marked "Needs rescan" instead of being rescanned on its own. Set `scan_on_startup = true` to
get the old behavior back.

Development: run the server (`cargo run`) and `npm --prefix web run dev`, then open
http://localhost:5173 (Vite proxies `/api` to :7878). In debug builds the server also serves
`web/dist` straight from disk.

Quick build + run script (stopping it, by Ctrl+C or closing the window, also stops the server
and Vite; the children run in a kill-on-close job object):

```powershell
.\run.ps1                          # build UI + debug exe, run with config.toml
.\run.ps1 -Mode release -Open      # release exe, open the browser
.\run.ps1 -Mode dev                # Vite on :5173 + server (proxy follows the config's bind)
.\run.ps1 -SkipWeb -Config C:\tmp\test.toml
```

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
| Play a video | double-click, `Enter` (mp4, m4v, webm, mkv, mov, ogv) |
| In the player | `↑/↓` volume, `←/→` seek −/+ 5 s, `Shift+←/→` previous / next video, `Space` play/pause, `F` fullscreen, `Esc` close |
| Type a path | click the empty part of the address bar |
| Up / back / forward | `Backspace` or `Alt+↑` / `Alt+←` / `Alt+→` (mouse back button works too) |
| Select | click, `Ctrl+click`, `Shift+click`, arrows, `Shift+arrows`, `Ctrl+A`, type-ahead |
| Icon size | `Ctrl+wheel` or the view menu |

Search is typo-tolerant (`reprot` → `report.pdf`), accent-insensitive (`bao cao` → `Báo cáo`),
matches word prefixes and infixes, splits camelCase / snake_case, and supports `ext:pdf,docx`
and `type:folder|file` filters. Picking a file opens its folder with the file selected.

Videos open in a centered player over a dimmed, blurred background (click outside it to close).
The playlist on the right lists the folder's videos in the current sort order. Click one to play it.
Playback moves on to the next video when one ends. The player remembers where you stopped in each video and resumes
there, with a "Start over" link. While it is open, the `/` search shortcut and grid keys are
off. Playback uses the browser's own decoders, so formats such as avi, wmv or flv aren't played.

## How it works

```
server/src
  main.rs     startup, wiring, graceful shutdown
  config.rs   config.toml, path normalisation
  db.rs       SQLite (WAL): entries(path UNIQUE NOCASE, parent_id), subtree ops by path range
  scanner.rs  reconcile scan: I/O threads list dirs, one writer diffs per directory
  watcher.rs  ReadDirectoryChangesW per root: rename pairing, overflow -> "needs rescan"
  sync.rs     single writer thread: debounced change batches, DB + index together
  search.rs   Tantivy schema (exact / words / prefixes / trigrams) and ranking
  text.rs     shared name analysis (folding, word split, highlight)
  thumbs.rs   IShellItemImageFactory on STA workers -> WebP disk cache
  api.rs      REST + SSE + embedded UI
web/src       React: virtualized grid, Spotlight, address bar, settings
```

- **Sync**: at startup each root is reconciled (only changed rows are written; ~0.3 s for 85k
  entries when nothing changed), so edits made while the app was off are picked up. While running,
  changes arrive from the watcher, are debounced (300 ms) and applied in one transaction; folder
  renames rewrite descendant paths in a single SQL statement instead of rescanning. Lost events
  (buffer overflow) mark that root "needs rescan" (scans only run on request). The UI is pushed `dir_changed` over SSE.
- **Search**: only names are indexed; paths are joined from SQLite, so a folder rename touches one
  document. If the index and the DB disagree at startup the index is rebuilt from the DB.
- **Hardware**: no polling; scanner and thumbnail threads run at background CPU/IO priority;
  thumbnails are rendered only for tiles in view, cached on disk (LRU-ish, capped) and served
  `immutable`; the grid renders only visible rows. Measured: 85k entries indexed in 7 s (debug
  build), ~40–70 MB RAM, 1–4 ms searches, idle CPU 0.
- **Security**: binds to 127.0.0.1 and rejects non-loopback `Host` headers (DNS rebinding).

## Tests

```powershell
cargo test            # search ranking, typo/infix/diacritics, subtree rename, text analysis
npm --prefix web run typecheck
```

Limitations: opening files is not implemented yet; live watching is Windows-only (other OSes
only get scans); symlinks/junctions are skipped.
