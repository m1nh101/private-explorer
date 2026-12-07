import { forwardRef, memo, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState } from "react";
import { Child, formatDate, formatSize, thumbUrl } from "../api";
import { DriveIcon, FileIcon, FolderIcon } from "./Icons";

export interface GridItem extends Child {
  /** Root drive/folder shown on the home view. */
  root?: boolean;
  offline?: boolean;
  subtitle?: string;
}

export interface GridHandle {
  cols(): number;
  pageRows(): number;
  ensureVisible(index: number): void;
  focus(): void;
}

interface Props {
  items: GridItem[];
  selected: Set<number>;
  focusIndex: number;
  iconSize: number;
  onItemMouseDown(index: number, e: React.MouseEvent): void;
  onItemOpen(index: number): void;
  onBackgroundClick(): void;
  empty?: React.ReactNode;
}

const PAD = 12;
const OVERSCAN_ROWS = 2;

export function tileSize(iconSize: number) {
  const w = Math.max(96, iconSize + 28);
  const h = iconSize + 54;
  return { w, h };
}

/**
 * Virtualized grid: only the rows in view (plus a small overscan) are in the DOM,
 * so folders with 100k entries scroll smoothly and only visible thumbnails load.
 */
export const FileGrid = forwardRef<GridHandle, Props>(function FileGrid(props, ref) {
  const { items, selected, focusIndex, iconSize } = props;
  const scroller = useRef<HTMLDivElement>(null);
  const [viewport, setViewport] = useState({ w: 800, h: 600 });
  const [scrollTop, setScrollTop] = useState(0);
  const frame = useRef(0);

  const { w: tw, h: th } = tileSize(iconSize);
  const cols = Math.max(1, Math.floor((viewport.w - PAD * 2) / tw));
  const rows = Math.ceil(items.length / cols);

  useLayoutEffect(() => {
    const el = scroller.current!;
    const ro = new ResizeObserver(() => setViewport({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    setViewport({ w: el.clientWidth, h: el.clientHeight });
    return () => ro.disconnect();
  }, []);

  const onScroll = useCallback(() => {
    cancelAnimationFrame(frame.current);
    frame.current = requestAnimationFrame(() => setScrollTop(scroller.current?.scrollTop ?? 0));
  }, []);

  useImperativeHandle(
    ref,
    () => ({
      cols: () => cols,
      pageRows: () => Math.max(1, Math.floor(viewport.h / th) - 1),
      focus: () => scroller.current?.focus({ preventScroll: true }),
      ensureVisible(index: number) {
        const el = scroller.current;
        if (!el || index < 0) return;
        const top = PAD + Math.floor(index / cols) * th;
        if (top < el.scrollTop) el.scrollTop = top - PAD;
        else if (top + th > el.scrollTop + el.clientHeight) el.scrollTop = top + th - el.clientHeight + PAD;
      },
    }),
    [cols, th, viewport.h],
  );

  // Keep the tile under the pointer roughly stable when the icon size changes.
  const prevTh = useRef(th);
  useEffect(() => {
    const el = scroller.current;
    if (el && prevTh.current !== th) {
      el.scrollTop = (el.scrollTop * th) / prevTh.current;
      prevTh.current = th;
    }
  }, [th]);

  const firstRow = Math.max(0, Math.floor((scrollTop - PAD) / th) - OVERSCAN_ROWS);
  const lastRow = Math.min(rows - 1, Math.ceil((scrollTop + viewport.h) / th) + OVERSCAN_ROWS);
  const tiles: React.ReactNode[] = [];
  for (let r = firstRow; r <= lastRow; r++) {
    for (let c = 0; c < cols; c++) {
      const i = r * cols + c;
      if (i >= items.length) break;
      const it = items[i];
      tiles.push(
        <Tile
          key={it.id}
          item={it}
          index={i}
          x={PAD + c * tw}
          y={PAD + r * th}
          w={tw}
          h={th}
          iconSize={iconSize}
          selected={selected.has(it.id)}
          focused={i === focusIndex}
          onMouseDown={props.onItemMouseDown}
          onOpen={props.onItemOpen}
        />,
      );
    }
  }

  return (
    <div
      className="grid-scroller"
      ref={scroller}
      tabIndex={0}
      onScroll={onScroll}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget || (e.target as HTMLElement).classList.contains("grid-canvas")) {
          props.onBackgroundClick();
        }
      }}
    >
      {items.length === 0 && props.empty}
      <div className="grid-canvas" style={{ height: rows * th + PAD * 2 }}>
        {tiles}
      </div>
    </div>
  );
});

interface TileProps {
  item: GridItem;
  index: number;
  x: number;
  y: number;
  w: number;
  h: number;
  iconSize: number;
  selected: boolean;
  focused: boolean;
  onMouseDown(index: number, e: React.MouseEvent): void;
  onOpen(index: number): void;
}

const Tile = memo(function Tile({ item, index, x, y, w, h, iconSize, selected, focused, onMouseDown, onOpen }: TileProps) {
  const tooltip = item.root
    ? `${item.name}${item.subtitle ? `\n${item.subtitle}` : ""}`
    : item.is_dir
      ? `${item.name}\nModified: ${formatDate(item.mtime)}`
      : `${item.name}\nSize: ${formatSize(item.size)}\nModified: ${formatDate(item.mtime)}`;
  return (
    <div
      className={`tile${selected ? " selected" : ""}${focused ? " focused" : ""}`}
      style={{ transform: `translate(${x}px, ${y}px)`, width: w - 6, height: h - 6 }}
      title={tooltip}
      onMouseDown={(e) => onMouseDown(index, e)}
      onDoubleClick={() => onOpen(index)}
    >
      <div className="tile-icon" style={{ width: iconSize, height: iconSize }}>
        {item.root ? (
          <DriveIcon size={iconSize} offline={item.offline} />
        ) : item.is_dir ? (
          <FolderIcon size={iconSize} />
        ) : (
          <Thumb item={item} size={iconSize} />
        )}
      </div>
      <div className="tile-name">{item.name}</div>
      {item.subtitle && <div className="tile-sub">{item.subtitle}</div>}
    </div>
  );
});

function Thumb({ item, size }: { item: GridItem; size: number }) {
  const [state, setState] = useState<"loading" | "ok" | "error">("loading");
  const px = size * (window.devicePixelRatio || 1) <= 96 ? 96 : 256;
  return (
    <>
      {state !== "ok" && (
        <div className={`thumb-fallback${state === "loading" ? " pending" : ""}`}>
          <FileIcon size={size} ext={item.ext} />
        </div>
      )}
      {state !== "error" && (
        <img
          className="thumb"
          src={thumbUrl(item, px)}
          loading="lazy"
          decoding="async"
          draggable={false}
          alt=""
          style={{ maxWidth: size, maxHeight: size, visibility: state === "ok" ? "visible" : "hidden" }}
          onLoad={() => setState("ok")}
          onError={() => setState("error")}
        />
      )}
    </>
  );
}
