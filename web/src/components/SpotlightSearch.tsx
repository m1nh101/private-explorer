import { useEffect, useRef, useState } from "react";
import { api, formatDate, formatSize, SearchHit, thumbUrl } from "../api";
import { FileIcon, FolderIcon, Icon } from "./Icons";

interface Props {
  onClose(): void;
  onPick(hit: SearchHit): void;
}

/** Spotlight-style search popup, opened with "/" (or Ctrl+K / Ctrl+F). */
export function SpotlightSearch({ onClose, onPick }: Props) {
  const [q, setQ] = useState(() => sessionStorage.getItem("spotlight-q") ?? "");
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [total, setTotal] = useState(0);
  const [took, setTook] = useState<number | null>(null);
  const [active, setActive] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);

  useEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, []);

  // Debounced, cancellable search-as-you-type.
  useEffect(() => {
    sessionStorage.setItem("spotlight-q", q);
    if (!q.trim()) {
      setHits([]);
      setTotal(0);
      setTook(null);
      return;
    }
    const ctl = new AbortController();
    const t = setTimeout(() => {
      api
        .search(q, ctl.signal)
        .then((r) => {
          setHits(r.hits);
          setTotal(r.total);
          setTook(r.took_ms);
          setActive(0);
          setError(null);
        })
        .catch((e) => {
          if (e.name !== "AbortError") setError(String(e.message ?? e));
        });
    }, 80);
    return () => {
      clearTimeout(t);
      ctl.abort();
    };
  }, [q]);

  useEffect(() => {
    list.current?.querySelector<HTMLElement>(`[data-i="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((a) => Math.min(hits.length - 1, a + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((a) => Math.max(0, a - 1));
    } else if (e.key === "PageDown") {
      e.preventDefault();
      setActive((a) => Math.min(hits.length - 1, a + 8));
    } else if (e.key === "PageUp") {
      e.preventDefault();
      setActive((a) => Math.max(0, a - 8));
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (hits[active]) onPick(hits[active]);
    }
  };

  return (
    <div className="spotlight-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="spotlight" role="dialog" aria-label="Search" onKeyDown={onKey}>
        <div className="spotlight-input">
          <Icon.search />
          <input
            ref={input}
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder="Search files and folders…"
            spellCheck={false}
            autoComplete="off"
          />
          {took !== null && (
            <span className="spotlight-meta">
              {total.toLocaleString()} match{total === 1 ? "" : "es"} · {took.toFixed(1)} ms
            </span>
          )}
        </div>
        {error && <div className="spotlight-empty">Search failed: {error}</div>}
        {!error && q.trim() && hits.length === 0 && took !== null && (
          <div className="spotlight-empty">No results for “{q}”.</div>
        )}
        {!q.trim() && (
          <div className="spotlight-help">
            Type part of a name. Typos and accents are tolerated. Filters: <code>ext:pdf,docx</code>{" "}
            <code>type:folder</code> <code>type:file</code>
            <br />
            <kbd>↑</kbd> <kbd>↓</kbd> to move · <kbd>Enter</kbd> to open · <kbd>Esc</kbd> to close
          </div>
        )}
        {hits.length > 0 && (
          <div className="spotlight-results" ref={list}>
            {hits.map((h, i) => (
              <div
                key={h.id}
                data-i={i}
                className={`spotlight-row${i === active ? " active" : ""}`}
                onMouseMove={() => i !== active && setActive(i)}
                onClick={() => onPick(h)}
              >
                <div className="spotlight-icon">
                  {h.is_dir ? <FolderIcon size={32} /> : <SmallThumb hit={h} />}
                </div>
                <div className="spotlight-text">
                  <div className="spotlight-name">
                    <Highlighted name={h.name} ranges={h.hl} />
                  </div>
                  <div className="spotlight-path">{h.parent_path}</div>
                </div>
                <div className="spotlight-side">
                  {!h.is_dir && <div>{formatSize(h.size)}</div>}
                  <div>{formatDate(h.mtime)}</div>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

function SmallThumb({ hit }: { hit: SearchHit }) {
  const [failed, setFailed] = useState(false);
  if (failed) return <FileIcon size={32} ext={hit.ext} />;
  return <img src={thumbUrl(hit, 96)} alt="" width={32} height={32} style={{ objectFit: "contain" }} onError={() => setFailed(true)} />;
}

function Highlighted({ name, ranges }: { name: string; ranges: [number, number][] }) {
  if (!ranges.length) return <>{name}</>;
  const chars = Array.from(name); // ranges are in code points
  const out: React.ReactNode[] = [];
  let pos = 0;
  ranges.forEach(([s, e], i) => {
    if (s > pos) out.push(chars.slice(pos, s).join(""));
    out.push(<mark key={i}>{chars.slice(s, e).join("")}</mark>);
    pos = e;
  });
  if (pos < chars.length) out.push(chars.slice(pos).join(""));
  return <>{out}</>;
}
