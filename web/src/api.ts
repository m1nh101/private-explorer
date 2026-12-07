export interface Child {
  id: number;
  name: string;
  is_dir: boolean;
  ext: string;
  size: number;
  mtime: number;
}

export interface Entry extends Child {
  root_id: number;
  parent_id: number | null;
  path: string;
}

export interface Root {
  id: number;
  path: string;
  entry_id: number | null;
  last_scan: number | null;
  scanning: boolean;
  count: number;
  online: boolean;
  stale: boolean; // live changes were lost: needs a manual rescan
}

export interface SearchHit extends Entry {
  parent_path: string;
  hl: [number, number][];
  score: number;
}

export interface SearchResponse {
  took_ms: number;
  total: number;
  hits: SearchHit[];
}

/** Status-bar details of one entry (`/api/entries/{id}/info`). */
export interface EntryInfo {
  id: number;
  is_dir: boolean;
  size: number; // folders: recursive total of the files below
  mtime: number;
  files?: number; // folders: files below (recursive)
  dirs?: number; // folders: folders below (recursive)
  width?: number;
  height?: number;
  duration_ms?: number;
}

export interface MonitorSnapshot {
  app_cpu: number; // percent of the whole machine
  app_mem: number; // bytes (working set)
  sys_cpu: number; // percent
  sys_mem_used: number; // bytes
  sys_mem_total: number; // bytes
}

export type ServerEvent =
  | { type: "dir_changed"; ids: number[] }
  | { type: "scan"; root_id: number; scanning: boolean; scanned: number; stale: boolean }
  | { type: "roots_changed" }
  | ({ type: "monitor" } & MonitorSnapshot)
  | { type: "resync" };

export class HttpError extends Error {
  constructor(public status: number, message: string) {
    super(message);
  }
}

/** Fired on `window` when the server says the session is locked (or it was locked here). */
export const LOCKED_EVENT = "pe-locked";

export function signalLocked() {
  window.dispatchEvent(new Event(LOCKED_EVENT));
}

async function json<T>(url: string, init?: RequestInit): Promise<T> {
  const r = await fetch(url, init);
  if (r.status === 401 && !url.startsWith("/api/auth/")) signalLocked();
  if (!r.ok) {
    let msg = r.statusText;
    try {
      msg = (await r.json()).error ?? msg;
    } catch {
      /* not json */
    }
    throw new HttpError(r.status, msg);
  }
  if (r.status === 204) return undefined as T;
  return r.json() as Promise<T>;
}

function post<T>(url: string, body?: unknown): Promise<T> {
  return json<T>(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body ?? {}),
  });
}

export interface AuthStatus {
  configured: boolean; // a password has been set
  authenticated: boolean; // this browser session is unlocked
}

export const api = {
  roots: (signal?: AbortSignal) => json<Root[]>("/api/roots", { signal }),
  addRoot: (path: string) =>
    json<Root>("/api/roots", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path }),
    }),
  removeRoot: (id: number) => fetch(`/api/roots/${id}`, { method: "DELETE" }),
  rescanRoot: (id: number) => fetch(`/api/roots/${id}/rescan`, { method: "POST" }),
  rescanAll: () => fetch("/api/roots/rescan-all", { method: "POST" }),
  entry: (id: number, signal?: AbortSignal) =>
    json<{ entry: Entry; ancestors: Entry[] }>(`/api/entries/${id}`, { signal }),
  children: (id: number, signal?: AbortSignal) =>
    json<Child[]>(`/api/entries/${id}/children`, { signal }),
  info: (id: number, signal?: AbortSignal) => json<EntryInfo>(`/api/entries/${id}/info`, { signal }),
  monitor: () => json<MonitorSnapshot>("/api/monitor"),
  lookup: (path: string) => json<Entry>(`/api/lookup?path=${encodeURIComponent(path)}`),
  search: (q: string, signal?: AbortSignal, limit = 50) =>
    json<SearchResponse>(`/api/search?q=${encodeURIComponent(q)}&limit=${limit}`, { signal }),
  auth: {
    status: () => json<AuthStatus>("/api/auth/status"),
    setup: (password: string) => post<void>("/api/auth/setup", { password }),
    login: (password: string) => post<void>("/api/auth/login", { password }),
    logout: () => post<void>("/api/auth/logout"),
    change: (current: string, next: string) => post<void>("/api/auth/change", { current, new: next }),
  },
};

export function thumbUrl(c: Child, px: number): string {
  return `/api/thumb/${c.id}?s=${px}&v=${c.mtime}-${c.size}`;
}

/** Streamed file bytes (Range-capable), for the video player. */
export function fileUrl(c: Child): string {
  return `/api/file/${c.id}?v=${c.mtime}-${c.size}`;
}

/** Containers the browser (Edge/Chromium) can usually play natively. */
export const VIDEO_EXTS = new Set(["mp4", "m4v", "webm", "mkv", "mov", "ogv"]);

export function isVideo(c: { is_dir: boolean; ext: string }): boolean {
  return !c.is_dir && VIDEO_EXTS.has(c.ext);
}

const sizeUnits =["B", "KB", "MB", "GB", "TB"];
export function formatSize(n: number): string {
  if (n < 1024) return `${n} B`;
  let i = 0;
  let v = n;
  while (v >= 1024 && i < sizeUnits.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${sizeUnits[i]}`;
}

/** `m:ss` or `h:mm:ss`. */
export function formatDuration(ms: number): string {
  const t = Math.round(ms / 1000);
  const h = Math.floor(t / 3600);
  const m = Math.floor((t % 3600) / 60);
  const sec = String(t % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}

const dateFmt = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
export function formatDate(ms: number): string {
  return ms ? dateFmt.format(new Date(ms)) : "";
}
