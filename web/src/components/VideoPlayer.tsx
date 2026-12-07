import { useCallback, useEffect, useRef, useState } from "react";
import { Child, fileUrl, formatDuration, formatSize, thumbUrl } from "../api";
import { Icon } from "./Icons";

// ---------- resume positions (localStorage) ----------

const RESUME_KEY = "videoResume";
const RESUME_MAX = 300; // most recent entries kept
const RESUME_MIN_S = 5; // don't bother below this
const RESUME_TAIL_S = 10; // this close to the end counts as watched (10% for short clips)

type ResumeMap = Record<string, { t: number; at: number }>;

const resumeKey = (c: Child) => `${c.id}:${c.size}`;

function loadResume(): ResumeMap {
  try {
    return (JSON.parse(localStorage.getItem(RESUME_KEY) ?? "{}") as ResumeMap) ?? {};
  } catch {
    return {};
  }
}

/** A position worth coming back to: past the first seconds and not at the very end. */
function worthResuming(t: number, duration: number): boolean {
  if (t < RESUME_MIN_S) return false;
  if (!isFinite(duration)) return true;
  return duration - t >= Math.min(RESUME_TAIL_S, duration * 0.1);
}

/** Store (or, with `t` null / not worth resuming, forget) the position of one file. */
function storeResume(key: string, t: number | null, duration: number) {
  const m = loadResume();
  const keep = t !== null && worthResuming(t, duration);
  if (keep) m[key] = { t, at: Date.now() };
  else if (key in m) delete m[key];
  else return;
  const keys = Object.keys(m);
  if (keys.length > RESUME_MAX) {
    keys.sort((a, b) => m[a].at - m[b].at);
    for (const k of keys.slice(0, keys.length - RESUME_MAX)) delete m[k];
  }
  localStorage.setItem(RESUME_KEY, JSON.stringify(m));
}

const SEEK_S = 5; // Left / Right seek step

function storedVolume(): number {
  const v = Number(localStorage.getItem("volume"));
  return localStorage.getItem("volume") !== null && isFinite(v) ? Math.max(0, Math.min(1, v)) : 1;
}

// ---------- component ----------

interface Props {
  /** Videos of the folder, in grid order, snapshotted when the player opened. */
  playlist: Child[];
  startId: number;
  /** Called with the id of the last video shown, so the grid can select it. */
  onClose: (lastId: number) => void;
}

export function VideoPlayer({ playlist, startId, onClose }: Props) {
  const [index, setIndex] = useState(() => Math.max(0, playlist.findIndex((c) => c.id === startId)));
  const cur = playlist[index];
  const [osd, setOsd] = useState<string | null>(null);
  const [resumed, setResumed] = useState<number | null>(null);
  const [failed, setFailed] = useState(false);

  const video = useRef<HTMLVideoElement>(null);
  const activeRow = useRef<HTMLLIElement>(null);
  // Last known position of the current file. Kept from `timeupdate` because changing
  // `src` resets `currentTime` before any cleanup could read it.
  const pos = useRef({ key: resumeKey(cur), t: 0, dur: NaN, saved: 0 });

  const osdTimer = useRef(0);
  const flashOsd = useCallback((msg: string) => {
    setOsd(msg);
    clearTimeout(osdTimer.current);
    osdTimer.current = window.setTimeout(() => setOsd(null), 1200);
  }, []);

  const savePos = useCallback(() => {
    const p = pos.current;
    // Nothing is known before the metadata loads (a `pause` while switching files
    // must not erase the next file's saved position).
    if (!isFinite(p.dur)) return;
    storeResume(p.key, p.t, p.dur);
    p.saved = Date.now();
  }, []);

  const goTo = useCallback(
    (i: number) => {
      if (i < 0) return flashOsd("First video");
      if (i >= playlist.length) return flashOsd("Last video");
      savePos();
      pos.current = { key: resumeKey(playlist[i]), t: 0, dur: NaN, saved: Date.now() };
      setFailed(false);
      setResumed(null);
      setIndex(i);
    },
    [playlist, savePos, flashOsd],
  );

  const close = useCallback(() => {
    savePos();
    onClose(cur.id);
  }, [savePos, onClose, cur.id]);

  // Save on tab close / reload too.
  useEffect(() => {
    window.addEventListener("pagehide", savePos);
    return () => window.removeEventListener("pagehide", savePos);
  }, [savePos]);

  // ---------- keyboard (capture phase: runs before the native <video> controls) ----------

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT") return;
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const v = video.current;
      let handled = true;
      switch (e.key) {
        case "ArrowUp":
        case "ArrowDown":
          if (v) {
            const step = e.key === "ArrowUp" ? 0.1 : -0.1;
            v.volume = Math.round(Math.max(0, Math.min(1, v.volume + step)) * 100) / 100;
            if (v.volume > 0) v.muted = false;
            flashOsd(`Volume ${Math.round(v.volume * 100)}%`);
          }
          break;
        case "ArrowLeft":
        case "ArrowRight": {
          const back = e.key === "ArrowLeft";
          if (e.shiftKey) goTo(back ? index - 1 : index + 1);
          else if (v && isFinite(v.duration)) {
            const t = Math.max(0, Math.min(v.duration, v.currentTime + (back ? -SEEK_S : SEEK_S)));
            v.currentTime = t;
            flashOsd(`${back ? "−" : "+"}${SEEK_S}s · ${formatDuration(t * 1000)}`);
          }
          break;
        }
        case " ":
          if (v) {
            if (v.paused) void v.play().catch(() => {});
            else v.pause();
          }
          break;
        case "f":
        case "F":
          if (document.fullscreenElement) void document.exitFullscreen();
          else void v?.requestFullscreen().catch(() => {});
          break;
        case "Escape":
          if (!document.fullscreenElement) close();
          break;
        default:
          handled = false;
      }
      if (handled) {
        e.preventDefault();
        e.stopPropagation();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [index, goTo, close, flashOsd]);

  // ---------- media events ----------

  const onLoadedMetadata = () => {
    const v = video.current;
    if (!v) return;
    pos.current.dur = v.duration;
    const saved = loadResume()[resumeKey(cur)];
    if (saved && worthResuming(saved.t, v.duration)) {
      v.currentTime = saved.t;
      pos.current.t = saved.t;
      setResumed(saved.t);
      window.setTimeout(() => setResumed((r) => (r === saved.t ? null : r)), 5000);
    }
  };

  const onTimeUpdate = () => {
    const v = video.current;
    if (!v || v.seeking) return;
    pos.current.t = v.currentTime;
    pos.current.dur = v.duration;
    if (Date.now() - pos.current.saved > 5000) savePos();
  };

  const onEnded = () => {
    pos.current.t = pos.current.dur; // watched: forget the position
    if (index + 1 < playlist.length) goTo(index + 1);
    else savePos();
  };

  const startOver = () => {
    const v = video.current;
    if (v) v.currentTime = 0;
    pos.current.t = 0;
    storeResume(resumeKey(cur), null, NaN);
    setResumed(null);
  };

  // Volume: restore once, then persist every change (keyboard or the native slider).
  useEffect(() => {
    const v = video.current;
    if (v) v.volume = storedVolume();
  }, []);
  const onVolumeChange = () => {
    const v = video.current;
    if (v) localStorage.setItem("volume", String(v.volume));
  };

  // Keep the playing file visible in the playlist.
  useEffect(() => {
    activeRow.current?.scrollIntoView({ block: "nearest" });
  }, [index]);

  if (!cur) return null;

  return (
    <div className="player-backdrop" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="player" role="dialog" aria-modal="true" aria-label={`Video player: ${cur.name}`}>
        <div className="player-bar">
          <span className="player-title" title={cur.name}>
            {cur.name}
          </span>
          <span className="player-count">
            {index + 1} / {playlist.length}
          </span>
          <button
            className="btn icon"
            title="Previous video (Shift+Left)"
            disabled={index === 0}
            onClick={() => goTo(index - 1)}
          >
            <Icon.prev />
          </button>
          <button
            className="btn icon"
            title="Next video (Shift+Right)"
            disabled={index >= playlist.length - 1}
            onClick={() => goTo(index + 1)}
          >
            <Icon.next />
          </button>
          <button className="btn icon" title="Close (Esc)" onClick={close}>
            <Icon.close />
          </button>
        </div>
        <div className="player-body">
          <div className="player-stage">
            <video
              ref={video}
              src={fileUrl(cur)}
              controls
              autoPlay
              preload="metadata"
              onLoadedMetadata={onLoadedMetadata}
              onTimeUpdate={onTimeUpdate}
              onPause={savePos}
              onEnded={onEnded}
              onVolumeChange={onVolumeChange}
              onError={() => setFailed(true)}
            />
            {failed && (
              <div className="player-error">
                This video can't be played in the browser (unsupported format or codec).
              </div>
            )}
            {osd && <div className="player-osd">{osd}</div>}
            {resumed !== null && (
              <div className="player-resume">
                Resumed at {formatDuration(resumed * 1000)}
                <button className="link-button" onClick={startOver}>
                  Start over
                </button>
              </div>
            )}
          </div>
          <ul className="player-list" aria-label="Playlist">
            {playlist.map((c, i) => (
              <li
                key={c.id}
                ref={i === index ? activeRow : undefined}
                className={i === index ? "active" : undefined}
                title={c.name}
                onClick={() => i !== index && goTo(i)}
              >
                <img src={thumbUrl(c, 96)} alt="" loading="lazy" draggable={false} />
                <span className="player-list-text">
                  <span className="player-list-name">{c.name}</span>
                  <span className="player-list-meta">{formatSize(c.size)}</span>
                </span>
              </li>
            ))}
          </ul>
        </div>
      </div>
    </div>
  );
}
