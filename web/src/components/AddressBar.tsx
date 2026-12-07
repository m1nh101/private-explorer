import { useEffect, useRef, useState } from "react";
import { Entry } from "../api";
import { Icon } from "./Icons";

interface Props {
  crumbs: Entry[]; // root .. current
  canUp: boolean;
  onBack(): void;
  onForward(): void;
  onUp(): void;
  onRefresh(): void;
  onNavigate(id: number | null): void;
  onPathSubmit(path: string): Promise<boolean>;
  onSearch(): void;
  onSettings(): void;
  iconSize: number;
  onIconSize(s: number): void;
  sort: string;
  onSort(s: string): void;
  desc: boolean;
  onDesc(d: boolean): void;
}

export const ICON_SIZES: [number, string][] = [
  [48, "Small icons"],
  [96, "Medium icons"],
  [160, "Large icons"],
  [256, "Extra large icons"],
];

export function AddressBar(p: Props) {
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState("");
  const [bad, setBad] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const current = p.crumbs[p.crumbs.length - 1];

  useEffect(() => {
    if (editing) {
      input.current?.focus();
      input.current?.select();
    }
  }, [editing]);

  return (
    <header className="toolbar">
      <div className="nav-buttons">
        <button className="btn icon" title="Back (Alt+Left)" onClick={p.onBack}><Icon.back /></button>
        <button className="btn icon" title="Forward (Alt+Right)" onClick={p.onForward}><Icon.forward /></button>
        <button className="btn icon" title="Up (Alt+Up / Backspace)" disabled={!p.canUp} onClick={p.onUp}><Icon.up /></button>
        <button className="btn icon" title="Refresh (F5)" onClick={p.onRefresh}><Icon.refresh /></button>
      </div>

      <div className={`address${bad ? " bad" : ""}`} onClick={(e) => e.target === e.currentTarget && current && (setText(current.path), setEditing(true))}>
        {editing ? (
          <input
            ref={input}
            value={text}
            spellCheck={false}
            onChange={(e) => {
              setText(e.target.value);
              setBad(false);
            }}
            onBlur={() => setEditing(false)}
            onKeyDown={async (e) => {
              if (e.key === "Escape") setEditing(false);
              if (e.key === "Enter") {
                const ok = await p.onPathSubmit(text);
                if (ok) setEditing(false);
                else setBad(true);
              }
            }}
          />
        ) : (
          <>
            <button className="crumb" onClick={() => p.onNavigate(null)} title="All indexed folders">
              <Icon.home />
            </button>
            {p.crumbs.map((c) => (
              <span key={c.id} className="crumb-wrap">
                <span className="crumb-sep"><Icon.chevron /></span>
                <button className="crumb" onClick={() => p.onNavigate(c.id)}>
                  {c.parent_id === null ? c.path : c.name}
                </button>
              </span>
            ))}
          </>
        )}
      </div>

      <button className="search-button" onClick={p.onSearch} title="Search (/)">
        <Icon.search />
        <span>Search</span>
        <kbd>/</kbd>
      </button>

      <select value={p.sort} onChange={(e) => p.onSort(e.target.value)} title="Sort by">
        <option value="name">Name</option>
        <option value="mtime">Date modified</option>
        <option value="size">Size</option>
        <option value="type">Type</option>
      </select>
      <button className="btn icon" title={p.desc ? "Descending" : "Ascending"} onClick={() => p.onDesc(!p.desc)}>
        {p.desc ? "↓" : "↑"}
      </button>
      <select value={p.iconSize} onChange={(e) => p.onIconSize(Number(e.target.value))} title="View (Ctrl+mouse wheel)">
        {ICON_SIZES.map(([s, label]) => (
          <option key={s} value={s}>{label}</option>
        ))}
      </select>
      <button className="btn icon" title="Indexed folders" onClick={p.onSettings}><Icon.gear /></button>
    </header>
  );
}
