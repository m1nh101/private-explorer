import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, Child, Entry, EntryInfo, formatDate, formatDuration, formatSize, HttpError, isVideo, MonitorSnapshot, Root, SearchHit, ServerEvent, signalLocked } from "./api";
import { AddressBar, ICON_SIZES } from "./components/AddressBar";
import { FileGrid, GridHandle, GridItem } from "./components/FileGrid";
import { RootsSettings } from "./components/RootsSettings";
import { SpotlightSearch } from "./components/SpotlightSearch";
import { VideoPlayer } from "./components/VideoPlayer";

// ---------- routing (hash based, so browser back/forward = Explorer back/forward) ----------

interface Route {
  id: number | null; // null = home (all indexed folders)
  sel: number | null; // entry to select after loading
}

function parseHash(): Route {
  const m = location.hash.match(/^#\/d\/(\d+)(?:\?sel=(\d+))?/);
  return m ? { id: Number(m[1]), sel: m[2] ? Number(m[2]) : null } : { id: null, sel: null };
}

function go(id: number | null, sel?: number, replace = false) {
  const hash = id === null ? "#/" : `#/d/${id}${sel ? `?sel=${sel}` : ""}`;
  if (replace) location.replace(hash);
  else location.hash = hash;
}

function useStored<T>(key: string, initial: T): [T, (v: T) => void] {
  const [v, setV] = useState<T>(() => {
    const s = localStorage.getItem(key);
    return s === null ? initial : (JSON.parse(s) as T);
  });
  const set = useCallback(
    (nv: T) => {
      localStorage.setItem(key, JSON.stringify(nv));
      setV(nv);
    },
    [key],
  );
  return [v, set];
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

export default function App() {
  const [route, setRoute] = useState<Route>(parseHash);
  const [roots, setRoots] = useState<Root[]>([]);
  const [crumbs, setCrumbs] = useState<Entry[]>([]);
  // The listing is tagged with its folder so a stale one is never shown for a new route.
  const [listing, setListing] = useState<{ dir: number; items: Child[] } | null>(null);
  const children = listing && listing.dir === route.id ? listing.items : null;
  const [error, setError] = useState<string | null>(null);

  const [sort, setSort] = useStored("sort", "name");
  const [desc, setDesc] = useStored("desc", false);
  const [iconSize, setIconSize] = useStored("iconSize", 96);

  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [focusId, setFocusId] = useState<number | null>(null);
  const anchorId = useRef<number | null>(null);

  const [spotlight, setSpotlight] = useState(false);
  const [settings, setSettings] = useState(false);
  // Floating video player: a snapshot of the folder's videos + the one to start with.
  const [player, setPlayer] = useState<{ list: Child[]; id: number } | null>(null);
  const [flash, setFlash] = useState<string | null>(null);
  const [monitor, setMonitor] = useState<MonitorSnapshot | null>(null);

  const grid = useRef<GridHandle>(null);
  const pendingSelect = useRef<number | null>(null);
  const lastRouteId = useRef<number | null>(route.id);
  const loadCtl = useRef<AbortController | null>(null);
  const crumbsRef = useRef<Entry[]>([]);
  crumbsRef.current = crumbs;

  // ---------- data loading ----------

  const loadRoots = useCallback(() => {
    api.roots().then(setRoots).catch(() => {});
  }, []);

  const loadDir = useCallback((id: number | null) => {
    loadCtl.current?.abort();
    if (id === null) {
      setCrumbs([]);
      setListing(null);
      loadRoots();
      return;
    }
    const ctl = new AbortController();
    loadCtl.current = ctl;
    Promise.all([api.entry(id, ctl.signal), api.children(id, ctl.signal)])
      .then(([e, ch]) => {
        setCrumbs([...e.ancestors, e.entry]);
        setListing({ dir: id, items: ch });
        setError(null);
      })
      .catch((err) => {
        if (err.name === "AbortError") return;
        if (err instanceof HttpError && err.status === 404) {
          // The folder disappeared (deleted/renamed elsewhere): fall back to its parent.
          const cs = crumbsRef.current;
          const parent = cs.length > 1 && cs[cs.length - 1].id === id ? cs[cs.length - 2].id : null;
          go(parent, undefined, true);
        } else {
          setError(String(err.message ?? err));
        }
      });
  }, [loadRoots]);

  useEffect(() => {
    const onHash = () => setRoute(parseHash());
    window.addEventListener("hashchange", onHash);
    loadRoots();
    api.monitor().then(setMonitor).catch(() => {});
    return () => window.removeEventListener("hashchange", onHash);
  }, [loadRoots]);

  // Route change: load the folder and remember what to select (the requested entry, or
  // the folder we just came from, like Explorer does when going up/back).
  useEffect(() => {
    pendingSelect.current = route.sel ?? lastRouteId.current;
    lastRouteId.current = route.id;
    setSelected(new Set());
    setFocusId(null);
    anchorId.current = null;
    loadDir(route.id);
  }, [route, loadDir]);

  // ---------- items ----------

  const items: GridItem[] = useMemo(() => {
    if (route.id === null) {
      return roots
        .filter((r) => r.entry_id !== null)
        .map((r) => ({
          id: r.entry_id!,
          name: r.path,
          is_dir: true,
          ext: "",
          size: 0,
          mtime: r.last_scan ?? 0,
          root: true,
          offline: !r.online,
          subtitle: !r.online
            ? "Offline"
            : r.scanning
              ? "Indexing…"
              : r.last_scan === null
                ? "Not scanned yet"
                : r.stale
                  ? "Needs rescan"
                  : r.count
                    ? `${r.count.toLocaleString()} items`
                    : undefined,
        }));
    }
    if (!children) return [];
    const dir = desc ? -1 : 1;
    const cmp = (a: Child, b: Child) => {
      switch (sort) {
        case "mtime":
          return a.mtime - b.mtime;
        case "size":
          return a.size - b.size;
        case "type":
          return collator.compare(a.ext, b.ext);
        default:
          return collator.compare(a.name, b.name);
      }
    };
    return [...children].sort(
      (a, b) => Number(b.is_dir) - Number(a.is_dir) || cmp(a, b) * dir || collator.compare(a.name, b.name),
    );
  }, [route.id, roots, children, sort, desc]);

  const indexById = useMemo(() => {
    const m = new Map<number, number>();
    items.forEach((it, i) => m.set(it.id, i));
    return m;
  }, [items]);

  const focusIndex = focusId === null ? -1 : (indexById.get(focusId) ?? -1);

  // Apply a pending selection once the items arrive.
  useEffect(() => {
    const want = pendingSelect.current;
    const ready = route.id === null ? roots.length > 0 : children !== null;
    if (want === null || !ready) return;
    const i = indexById.get(want);
    if (i !== undefined) {
      pendingSelect.current = null;
      setSelected(new Set([want]));
      setFocusId(want);
      anchorId.current = want;
      requestAnimationFrame(() => grid.current?.ensureVisible(i));
    } else {
      pendingSelect.current = null;
    }
  }, [items, indexById, children, roots, route.id]);

  // Drop selected ids that vanished after a live refresh.
  useEffect(() => {
    setSelected((s) => {
      let changed = false;
      const n = new Set<number>();
      s.forEach((id) => (indexById.has(id) ? n.add(id) : (changed = true)));
      return changed ? n : s;
    });
  }, [indexById]);

  // ---------- actions ----------

  const current = crumbs[crumbs.length - 1];

  const goUp = useCallback(() => {
    if (route.id === null) return;
    go(crumbs.length > 1 ? crumbs[crumbs.length - 2].id : null);
  }, [route.id, crumbs]);

  const refresh = useCallback(() => {
    loadDir(route.id);
    loadRoots();
  }, [loadDir, loadRoots, route.id]);

  const showFlash = useCallback((msg: string) => {
    setFlash(msg);
    window.setTimeout(() => setFlash((f) => (f === msg ? null : f)), 2500);
  }, []);

  const openIndex = useCallback(
    (i: number) => {
      const it = items[i];
      if (!it) return;
      if (it.is_dir) go(it.id);
      else if (isVideo(it)) setPlayer({ list: items.filter(isVideo), id: it.id });
      else showFlash("Only videos can be opened for now.");
    },
    [items, showFlash],
  );

  const selectRange = useCallback(
    (toIndex: number, additive: boolean, base?: Set<number>) => {
      const a = anchorId.current !== null ? (indexById.get(anchorId.current) ?? toIndex) : toIndex;
      const [lo, hi] = a < toIndex ? [a, toIndex] : [toIndex, a];
      const s = new Set(additive && base ? base : []);
      for (let k = lo; k <= hi; k++) s.add(items[k].id);
      setSelected(s);
    },
    [indexById, items],
  );

  const moveTo = useCallback(
    (i: number, shift: boolean, ctrl: boolean) => {
      if (i < 0 || i >= items.length) return;
      const id = items[i].id;
      setFocusId(id);
      if (shift) selectRange(i, false);
      else if (!ctrl) {
        setSelected(new Set([id]));
        anchorId.current = id;
      }
      grid.current?.ensureVisible(i);
    },
    [items, selectRange],
  );

  const onItemMouseDown = useCallback(
    (i: number, e: React.MouseEvent) => {
      const id = items[i].id;
      grid.current?.focus();
      if (e.button === 2) {
        if (!selected.has(id)) {
          setSelected(new Set([id]));
          anchorId.current = id;
        }
        setFocusId(id);
        return;
      }
      if (e.button !== 0) return;
      e.preventDefault(); // no text selection while shift-clicking
      setFocusId(id);
      if (e.shiftKey) {
        selectRange(i, e.ctrlKey, selected);
      } else if (e.ctrlKey || e.metaKey) {
        const s = new Set(selected);
        if (s.has(id)) s.delete(id);
        else s.add(id);
        setSelected(s);
        anchorId.current = id;
      } else {
        if (!selected.has(id) || selected.size > 1) setSelected(new Set([id]));
        anchorId.current = id;
      }
    },
    [items, selected, selectRange],
  );

  const closePlayer = useCallback(
    (lastId: number) => {
      setPlayer(null);
      // Select the last played video, if it is in the folder on screen.
      const i = indexById.get(lastId);
      if (i === undefined) return;
      setSelected(new Set([lastId]));
      setFocusId(lastId);
      anchorId.current = lastId;
      requestAnimationFrame(() => {
        grid.current?.ensureVisible(i);
        grid.current?.focus();
      });
    },
    [indexById],
  );

  const onPick = useCallback((hit: SearchHit) => {
    setSpotlight(false);
    if (hit.is_dir) go(hit.id);
    else if (hit.parent_id !== null) go(hit.parent_id, hit.id);
  }, []);

  const onPathSubmit = useCallback(async (path: string) => {
    try {
      const e = await api.lookup(path);
      if (e.is_dir) go(e.id);
      else if (e.parent_id !== null) go(e.parent_id, e.id);
      return true;
    } catch {
      return false;
    }
  }, []);

  // ---------- keyboard ----------

  const typeahead = useRef({ text: "", at: 0 });

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // The player owns the keyboard while open (this also disables `/` search).
      if (spotlight || settings || player) return;
      const t = e.target as HTMLElement;
      const typing = t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT";
      const ctrl = e.ctrlKey || e.metaKey;

      if (!typing && (e.key === "/" || (ctrl && ["k", "f", "e"].includes(e.key.toLowerCase())))) {
        e.preventDefault();
        setSpotlight(true);
        return;
      }
      if (typing) return;

      if (e.key === "F5") {
        e.preventDefault();
        refresh();
        return;
      }
      if (e.altKey) {
        if (e.key === "ArrowLeft") (e.preventDefault(), history.back());
        else if (e.key === "ArrowRight") (e.preventDefault(), history.forward());
        else if (e.key === "ArrowUp") (e.preventDefault(), goUp());
        return;
      }
      if (e.key === "Backspace") {
        e.preventDefault();
        goUp();
        return;
      }
      const n = items.length;
      if (!n) return;
      const i = focusIndex;
      const cols = grid.current?.cols() ?? 1;
      const page = cols * (grid.current?.pageRows() ?? 1);
      let next: number | null = null;
      switch (e.key) {
        case "ArrowRight":
          next = i < 0 ? 0 : Math.min(n - 1, i + 1);
          break;
        case "ArrowLeft":
          next = i < 0 ? 0 : Math.max(0, i - 1);
          break;
        case "ArrowDown":
          next = i < 0 ? 0 : i + cols < n ? i + cols : i;
          break;
        case "ArrowUp":
          next = i < 0 ? 0 : i - cols >= 0 ? i - cols : i;
          break;
        case "Home":
          next = 0;
          break;
        case "End":
          next = n - 1;
          break;
        case "PageDown":
          next = i < 0 ? 0 : Math.min(n - 1, i + page);
          break;
        case "PageUp":
          next = i < 0 ? 0 : Math.max(0, i - page);
          break;
        case "Enter":
          e.preventDefault();
          if (i >= 0) openIndex(i);
          return;
        case "Escape":
          setSelected(new Set());
          return;
        case " ":
          if (ctrl && i >= 0) {
            e.preventDefault();
            const s = new Set(selected);
            const id = items[i].id;
            if (s.has(id)) s.delete(id);
            else s.add(id);
            setSelected(s);
          }
          return;
      }
      if (next !== null) {
        e.preventDefault();
        moveTo(next, e.shiftKey, ctrl);
        return;
      }
      if (ctrl && e.key.toLowerCase() === "a") {
        e.preventDefault();
        setSelected(new Set(items.map((x) => x.id)));
        return;
      }
      // Type-ahead: jump to the next item whose name starts with the typed text.
      if (e.key.length === 1 && !ctrl) {
        const now = Date.now();
        const ta = typeahead.current;
        ta.text = now - ta.at > 1000 ? e.key.toLowerCase() : ta.text + e.key.toLowerCase();
        ta.at = now;
        const start = ta.text.length === 1 ? i + 1 : Math.max(0, i);
        for (let k = 0; k < n; k++) {
          const idx = (start + k) % n;
          if (items[idx].name.toLowerCase().startsWith(ta.text)) {
            moveTo(idx, false, false);
            break;
          }
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [spotlight, settings, player, items, focusIndex, selected, refresh, goUp, openIndex, moveTo]);

  // Ctrl + mouse wheel changes the icon size, like Explorer.
  useEffect(() => {
    const onWheel = (e: WheelEvent) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      const sizes = ICON_SIZES.map(([s]) => s);
      const cur = sizes.indexOf(iconSize);
      const next = sizes[Math.max(0, Math.min(sizes.length - 1, (cur < 0 ? 1 : cur) + (e.deltaY < 0 ? 1 : -1)))];
      if (next !== iconSize) setIconSize(next);
    };
    window.addEventListener("wheel", onWheel, { passive: false });
    return () => window.removeEventListener("wheel", onWheel);
  }, [iconSize, setIconSize]);

  // ---------- live updates (SSE) ----------

  const refreshTimer = useRef<number>(0);
  const onEvent = useRef<(ev: ServerEvent) => void>(() => {});
  onEvent.current = (ev: ServerEvent) => {
    const scheduleRefresh = () => {
      clearTimeout(refreshTimer.current);
      refreshTimer.current = window.setTimeout(() => {
        if (route.id === null) return;
        const id = route.id;
        Promise.all([api.entry(id), api.children(id)])
          .then(([e, ch]) => {
            if (parseHash().id !== id) return;
            setCrumbs([...e.ancestors, e.entry]);
            setListing({ dir: id, items: ch });
          })
          .catch((err) => {
            if (err instanceof HttpError && err.status === 404) loadDir(id);
          });
      }, 150);
    };
    switch (ev.type) {
      case "dir_changed":
        if (route.id !== null && (ev.ids.includes(route.id) || crumbs.some((c) => ev.ids.includes(c.id)))) {
          scheduleRefresh();
        }
        break;
      case "scan":
        setRoots((rs) =>
          rs.map((r) =>
            r.id === ev.root_id ? { ...r, scanning: ev.scanning, count: ev.scanned, stale: ev.stale } : r,
          ),
        );
        if (!ev.scanning) {
          loadRoots();
          scheduleRefresh();
        }
        break;
      case "roots_changed":
        loadRoots();
        break;
      case "monitor":
        setMonitor(ev);
        break;
      case "resync":
        loadRoots();
        scheduleRefresh();
        break;
    }
  };

  useEffect(() => {
    const es = new EventSource("/api/events");
    let hadError = false;
    es.onmessage = (m) => {
      try {
        onEvent.current(JSON.parse(m.data));
      } catch {
        /* ignore malformed */
      }
    };
    es.onerror = () => {
      hadError = true;
      // A server restart drops every session: show the unlock popup instead of a dead UI.
      api.auth
        .status()
        .then((s) => !s.authenticated && signalLocked())
        .catch(() => {});
    };
    es.onopen = () => {
      if (hadError) onEvent.current({ type: "resync" });
      hadError = false;
    };
    return () => es.close();
  }, []);

  // ---------- render ----------

  const selectedSize = useMemo(() => {
    let total = 0;
    let files = 0;
    for (const id of selected) {
      const i = indexById.get(id);
      if (i !== undefined && !items[i].is_dir) {
        total += items[i].size;
        files++;
      }
    }
    return files ? formatSize(total) : null;
  }, [selected, indexById, items]);

  // Details of a single selected item (folder totals, media size and duration).
  const single = useMemo(() => {
    if (selected.size !== 1) return null;
    const [id] = selected;
    const i = indexById.get(id);
    return i === undefined ? null : items[i];
  }, [selected, indexById, items]);
  const [info, setInfo] = useState<EntryInfo | null>(null);
  const infoKey = single ? `${single.id}:${single.size}:${single.mtime}` : null;
  useEffect(() => {
    if (!single) {
      setInfo(null);
      return;
    }
    const id = single.id;
    const ctl = new AbortController();
    const t = setTimeout(() => {
      api
        .info(id, ctl.signal)
        .then((r) => !ctl.signal.aborted && setInfo(r))
        .catch(() => {});
    }, 150);
    return () => {
      clearTimeout(t);
      ctl.abort();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [infoKey]);

  const infoText = useMemo(() => {
    if (!single || !info || info.id !== single.id) return null;
    const parts: string[] = [single.name];
    if (info.is_dir) {
      parts.push(`${(info.files ?? 0).toLocaleString()} file${info.files === 1 ? "" : "s"}`);
      parts.push(`${(info.dirs ?? 0).toLocaleString()} folder${info.dirs === 1 ? "" : "s"}`);
      parts.push(formatSize(info.size));
    } else {
      parts.push(formatSize(info.size));
      if (info.width && info.height) parts.push(`${info.width}×${info.height}`);
      if (info.duration_ms) parts.push(formatDuration(info.duration_ms));
      if (info.mtime) parts.push(`Modified ${formatDate(info.mtime)}`);
    }
    return parts.join(" · ");
  }, [single, info]);

  const scanning = roots.filter((r) => r.scanning);
  const needsScan = roots.filter((r) => !r.scanning && r.online && (r.stale || r.last_scan === null));

  useEffect(() => {
    document.title = current ? `${current.parent_id === null ? current.path : current.name} · Private Explorer` : "Private Explorer";
  }, [current]);

  return (
    <div className="app">
      <AddressBar
        crumbs={crumbs}
        canUp={route.id !== null}
        onBack={() => history.back()}
        onForward={() => history.forward()}
        onUp={goUp}
        onRefresh={refresh}
        onNavigate={(id) => go(id)}
        onPathSubmit={onPathSubmit}
        onSearch={() => setSpotlight(true)}
        onSettings={() => setSettings(true)}
        iconSize={iconSize}
        onIconSize={setIconSize}
        sort={sort}
        onSort={setSort}
        desc={desc}
        onDesc={setDesc}
      />

      <main className="content">
        {error ? (
          <div className="placeholder error">{error}</div>
        ) : route.id !== null && children === null ? (
          <div className="placeholder">Loading…</div>
        ) : (
          <FileGrid
            key={route.id ?? "home"}
            ref={grid}
            items={items}
            selected={selected}
            focusIndex={focusIndex}
            iconSize={iconSize}
            onItemMouseDown={onItemMouseDown}
            onItemOpen={openIndex}
            onBackgroundClick={() => setSelected(new Set())}
            empty={
              route.id === null ? (
                <div className="placeholder">
                  <p>No folders are indexed yet.</p>
                  <button className="btn primary" onClick={() => setSettings(true)}>Add a folder or drive</button>
                </div>
              ) : (
                <div className="placeholder">This folder is empty.</div>
              )
            }
          />
        )}
      </main>

      <footer className="statusbar">
        <span>{items.length.toLocaleString()} item{items.length === 1 ? "" : "s"}</span>
        {selected.size > 0 && (
          <span>
            {selected.size.toLocaleString()} selected{selectedSize ? ` · ${selectedSize}` : ""}
          </span>
        )}
        {infoText && (
          <span className="info" title={infoText}>
            {infoText}
          </span>
        )}
        {flash && <span className="flash">{flash}</span>}
        <span className="spacer" />
        {scanning.map((r) => (
          <span key={r.id} className="scanning">
            <span className="dot" /> Indexing {r.path} · {r.count.toLocaleString()} folders
          </span>
        ))}
        {scanning.length === 0 && needsScan.length > 0 && (
          <button className="link-button" onClick={() => setSettings(true)} title="Open indexed folders to rescan">
            {needsScan.length} folder{needsScan.length === 1 ? "" : "s"} need{needsScan.length === 1 ? "s" : ""} a rescan
          </button>
        )}
        {scanning.length === 0 && needsScan.length === 0 && roots.length > 0 && (
          <span className="muted">Cached index · watching for changes</span>
        )}
        {monitor && (
          <span
            className="monitor"
            title={`Private Explorer: ${monitor.app_cpu.toFixed(1)}% CPU, ${formatSize(monitor.app_mem)} RAM (working set)
System: ${monitor.sys_cpu.toFixed(1)}% CPU, ${formatSize(monitor.sys_mem_used)} of ${formatSize(monitor.sys_mem_total)} RAM in use`}
          >
            App {monitor.app_cpu.toFixed(1)}% · {formatSize(monitor.app_mem)}
            <span className="sep">│</span>
            System {Math.round(monitor.sys_cpu)}% · {formatSize(monitor.sys_mem_used)} / {formatSize(monitor.sys_mem_total)}
          </span>
        )}
      </footer>

      {spotlight && <SpotlightSearch onClose={() => setSpotlight(false)} onPick={onPick} />}
      {player && <VideoPlayer playlist={player.list} startId={player.id} onClose={closePlayer} />}
      {settings && <RootsSettings roots={roots} onClose={() => setSettings(false)} />}
    </div>
  );
}
