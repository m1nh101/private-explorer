import { memo } from "react";

export const FolderIcon = memo(function FolderIcon({ size }: { size: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 48 48" aria-hidden>
      <path d="M4 10a3 3 0 0 1 3-3h11l4 4h19a3 3 0 0 1 3 3v3H4z" fill="#d99a06" />
      <path d="M4 16h40v22a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3z" fill="#ffc83d" />
      <path d="M4 16h40v3H4z" fill="#ffd864" />
    </svg>
  );
});

export const DriveIcon = memo(function DriveIcon({ size, offline }: { size: number; offline?: boolean }) {
  return (
    <svg width={size} height={size} viewBox="0 0 48 48" aria-hidden opacity={offline ? 0.45 : 1}>
      <rect x="4" y="14" width="40" height="22" rx="3" fill="#9aa4b2" />
      <rect x="4" y="27" width="40" height="9" rx="3" fill="#6b7685" />
      <circle cx="37" cy="31.5" r="1.8" fill={offline ? "#c94a4a" : "#4ade80"} />
      <path d="M12 9h12l4 5H8z" fill="#ffc83d" />
    </svg>
  );
});

const extColors: Record<string, string> = {
  pdf: "#e5484d",
  doc: "#2b6cdf", docx: "#2b6cdf",
  xls: "#1f9d55", xlsx: "#1f9d55", csv: "#1f9d55",
  ppt: "#e5672f", pptx: "#e5672f",
  zip: "#8e6bd8", rar: "#8e6bd8", "7z": "#8e6bd8",
  mp4: "#d6409f", mkv: "#d6409f", mov: "#d6409f", avi: "#d6409f",
  mp3: "#f59e0b", wav: "#f59e0b", flac: "#f59e0b",
  exe: "#475569", msi: "#475569",
  js: "#c9a400", ts: "#3178c6", rs: "#b7410e", py: "#3572a5",
};

export const FileIcon = memo(function FileIcon({ size, ext }: { size: number; ext: string }) {
  const color = extColors[ext] ?? "#7c8798";
  const label = ext.slice(0, 4).toUpperCase();
  return (
    <svg width={size} height={size} viewBox="0 0 48 48" aria-hidden>
      <path d="M10 4h19l11 11v27a2 2 0 0 1-2 2H10a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z" fill="var(--file-bg)" stroke="var(--file-stroke)" />
      <path d="M29 4v9a2 2 0 0 0 2 2h9" fill="none" stroke="var(--file-stroke)" />
      {label && (
        <>
          <rect x="4" y="26" width="30" height="12" rx="2" fill={color} />
          <text x="19" y="35" textAnchor="middle" fontSize="8.5" fontWeight="700" fill="#fff" fontFamily="Segoe UI, sans-serif">
            {label}
          </text>
        </>
      )}
    </svg>
  );
});

type P = { d: string; size?: number };
const Glyph = ({ d, size = 16 }: P) => (
  <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
    <path d={d} />
  </svg>
);

export const Icon = {
  back: () => <Glyph d="M19 12H5M12 19l-7-7 7-7" />,
  forward: () => <Glyph d="M5 12h14M12 5l7 7-7 7" />,
  up: () => <Glyph d="M12 19V5M5 12l7-7 7 7" />,
  refresh: () => <Glyph d="M21 12a9 9 0 1 1-3-6.7L21 8M21 3v5h-5" />,
  search: () => <Glyph d="M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM21 21l-4.3-4.3" />,
  gear: () => (
    <Glyph d="M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
  ),
  chevron: () => <Glyph d="M9 18l6-6-6-6" size={12} />,
  home: () => <Glyph d="M3 10l9-7 9 7v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM9 22V12h6v10" />,
  prev: () => <Glyph d="M19 20L9 12l10-8zM5 19V5" />,
  next: () => <Glyph d="M5 4l10 8-10 8zM19 5v14" />,
  close: () => <Glyph d="M18 6L6 18M6 6l12 12" />,
};
