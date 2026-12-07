import { useState } from "react";
import { api, formatDate, Root, signalLocked } from "../api";

interface Props {
  roots: Root[];
  onClose(): void;
}

/** Manage indexed folders (add, rescan, remove) and the UI password. */
export function RootsSettings({ roots, onClose }: Props) {
  const [path, setPath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const add = async () => {
    if (!path.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await api.addRoot(path.trim());
      setPath("");
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal" role="dialog" aria-label="Indexed folders" onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <div className="modal-head">
          <h2>Indexed folders</h2>
          <div className="modal-actions">
            <button
              className="btn"
              disabled={roots.length === 0 || roots.every((r) => r.scanning)}
              onClick={() => api.rescanAll()}
              title="Scans run only when you ask for them"
            >
              Rescan all
            </button>
            <button className="btn ghost" onClick={onClose} aria-label="Close">✕</button>
          </div>
        </div>
        <div className="roots-list">
          {roots.length === 0 && <div className="muted">No folders yet. Add a drive or folder below.</div>}
          {roots.map((r) => (
            <div className="root-row" key={r.id}>
              <div className="root-info">
                <div className="root-path">{r.path}</div>
                <div className="muted small">
                  {!r.online
                    ? "Offline: showing the last known contents"
                    : r.scanning
                      ? `Scanning… ${r.count.toLocaleString()} folders processed`
                      : r.last_scan === null
                        ? "Never scanned: click Rescan to index it"
                        : r.stale
                          ? "Some live changes were missed: click Rescan to catch up"
                          : `${r.count ? `${r.count.toLocaleString()} items · ` : ""}last scan ${r.last_scan ? formatDate(r.last_scan) : "never"} · watching for changes`}
                </div>
              </div>
              <button className="btn" disabled={r.scanning} onClick={() => api.rescanRoot(r.id)}>Rescan</button>
              <button
                className="btn danger"
                onClick={() => {
                  if (confirm(`Stop indexing ${r.path}? Its entries are removed from the index (files on disk are not touched).`)) {
                    api.removeRoot(r.id);
                  }
                }}
              >
                Remove
              </button>
            </div>
          ))}
        </div>
        <form
          className="root-add"
          onSubmit={(e) => {
            e.preventDefault();
            add();
          }}
        >
          <input
            value={path}
            onChange={(e) => setPath(e.target.value)}
            placeholder="e.g. D:\  or  D:\Photos"
            autoFocus
            spellCheck={false}
          />
          <button className="btn primary" disabled={busy || !path.trim()}>Add folder</button>
        </form>
        {error && <div className="error">{error}</div>}
        <Security />
      </div>
    </div>
  );
}

/** Change the password, or lock this session. */
function Security() {
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);

  const change = async () => {
    if (next.length < 4) return setMsg({ ok: false, text: "Use at least 4 characters." });
    if (next !== confirm) return setMsg({ ok: false, text: "The new passwords do not match." });
    setBusy(true);
    setMsg(null);
    try {
      await api.auth.change(current, next);
      setCurrent("");
      setNext("");
      setConfirm("");
      setMsg({ ok: true, text: "Password changed. Other sessions were signed out." });
    } catch (e) {
      setMsg({ ok: false, text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };

  const lock = async () => {
    await api.auth.logout().catch(() => {});
    signalLocked();
  };

  return (
    <div className="security">
      <div className="modal-head">
        <h2>Security</h2>
        <button className="btn" onClick={lock}>Lock now</button>
      </div>
      <form
        className="root-add"
        onSubmit={(e) => {
          e.preventDefault();
          change();
        }}
      >
        <input type="password" value={current} onChange={(e) => setCurrent(e.target.value)} placeholder="Current password" autoComplete="current-password" />
        <input type="password" value={next} onChange={(e) => setNext(e.target.value)} placeholder="New password" autoComplete="new-password" />
        <input type="password" value={confirm} onChange={(e) => setConfirm(e.target.value)} placeholder="Confirm" autoComplete="new-password" />
        <button className="btn" disabled={busy || !current || !next}>Change</button>
      </form>
      {msg && <div className={msg.ok ? "muted small ok" : "error"}>{msg.text}</div>}
    </div>
  );
}
