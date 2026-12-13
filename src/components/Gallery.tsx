import {
  CheckCircleIcon,
  CheckIcon,
  ClockCounterClockwiseIcon,
  CopyIcon,
  DownloadSimpleIcon,
  FilmStripIcon,
  ImageBrokenIcon,
  PlayIcon,
  SpeakerSimpleSlashIcon,
  TrashIcon,
} from "@phosphor-icons/react";
import {
  memo,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
  type RefObject,
} from "react";

import { fileSrc } from "@/lib/api";
import {
  cn,
  formatBytes,
  formatDuration,
  formatWhen,
  groupByDay,
  parentFolder,
  plural,
  resolutionLabel,
  shortFolder,
  type DayGroup,
} from "@/lib/format";
import {
  HEADER_H,
  ROW_GAP,
  SHELF_GAP,
  groupHeight,
  justify,
  pack,
  rowWidth,
  targetHeight,
  tileAspect,
  type Laid,
} from "@/lib/layout";
import type { Capture } from "@/lib/types";

export type QuickAction = "copy" | "save" | "delete";
export type Mods = { ctrl: boolean; shift: boolean };

/** the first tiles come in one after another as the window opens; a cap keeps a big library quick */
const CASCADE_LEAD = 40;
const CASCADE_STEP = 22;
const CASCADE_CAP = 14;
const GAP = 8;
// Space larger sizes far enough apart to change the number of justified tiles per row.
const ZOOM = [0.48, 0.62, 0.8, 1, 1.46, 2.5];
const ZOOM_KEY = "snip.galleryZoom";

function useGalleryZoom(scrollRef: RefObject<HTMLDivElement | null>) {
  const [level, setLevel] = useState(() => {
    try {
      const saved = ZOOM.indexOf(Number(localStorage.getItem(ZOOM_KEY)));
      if (saved >= 0) return saved;
    } catch { /* Storage can be disabled. */ }
    return ZOOM.indexOf(1);
  });
  const anchor = useRef<{ id: string; y: number; fraction: number } | null>(null);

  // The parent scroll container's ref is attached after the gallery's layout effects.
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    let delta = 0, last = 0;
    const zoom = (event: WheelEvent) => {
      if (!event.ctrlKey || !event.deltaY) return;
      event.preventDefault();
      // Accumulate fine touchpad deltas, but step once per wheel notch.
      if (event.timeStamp - last > 200 || event.deltaY * delta < 0) delta = 0;
      last = event.timeStamp;
      delta += event.deltaY;
      if (event.deltaMode === WheelEvent.DOM_DELTA_PIXEL && Math.abs(delta) < 40) return;
      const step = -Math.sign(delta);
      delta = 0;
      const tile = (event.target as Element).closest<HTMLElement>("[data-tile]");
      const rect = tile?.getBoundingClientRect();
      anchor.current = tile && rect
        ? { id: tile.dataset.tile!, y: event.clientY, fraction: (event.clientY - rect.top) / rect.height }
        : null;
      setLevel(n => Math.max(0, Math.min(ZOOM.length - 1, n + step)));
    };
    el.addEventListener("wheel", zoom, { passive: false });
    return () => el.removeEventListener("wheel", zoom);
  }, [scrollRef]);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    const point = anchor.current;
    anchor.current = null;
    if (el && point) {
      const rect = el.querySelector(`[data-tile="${CSS.escape(point.id)}"]`)?.getBoundingClientRect();
      if (rect) el.scrollTop += rect.top + rect.height * point.fraction - point.y;
    }
    try { localStorage.setItem(ZOOM_KEY, String(ZOOM[level])); } catch { /* Keep session zoom. */ }
  }, [level, scrollRef]);
  return ZOOM[level];
}

/** The captures, newest first, in one block per day. Each day lays its tiles out in justified rows; a day off screen
 * is skipped by the browser (content-visibility) with its exact height reserved, so a long history costs nothing. */
export const Gallery = memo(function Gallery({
  items,
  selected,
  selecting,
  fresh,
  cascade,
  scrollRef,
  onActivate,
  onCheck,
  onQuick,
  onSelectDay,
}: {
  items: Capture[];
  selected: ReadonlySet<string>;
  selecting: boolean;
  /** just arrived: these land with a little drop */
  fresh: ReadonlySet<string>;
  /** the window just opened: the first tiles come in one after another */
  cascade: boolean;
  scrollRef: RefObject<HTMLDivElement | null>;
  onActivate: (id: string, mods: Mods) => void;
  onCheck: (id: string, shift: boolean) => void;
  onQuick: (action: QuickAction, id: string) => void;
  onSelectDay: (ids: string[], select: boolean) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);

  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const measure = () => setWidth(el.clientWidth);
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  /* hover lifts stand down while the list scrolls (the site's data-scrolling) */
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    let t = 0;
    const root = document.documentElement;
    const onScroll = () => {
      if (t === 0) root.dataset.scrolling = "";
      window.clearTimeout(t);
      t = window.setTimeout(() => {
        t = 0;
        delete root.dataset.scrolling;
      }, 140);
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      el.removeEventListener("scroll", onScroll);
      window.clearTimeout(t);
      delete root.dataset.scrolling;
    };
  }, [scrollRef]);

  const groups = useMemo(() => groupByDay(items), [items]);
  const zoom = useGalleryZoom(scrollRef);
  const target = Math.round(targetHeight(width) * zoom);
  const blocks = useMemo(() => {
    let firstIndex = 0;
    return pack(
        groups.map((g) => {
          const rows = justify(
            g.items.map((c) => tileAspect(c.width, c.height)),
            width,
            target,
            GAP,
          );
          const laid = { ...g, rows, firstIndex, width: rows.length ? rowWidth(rows[0], GAP) : 0, height: groupHeight(rows) };
          firstIndex += g.items.length;
          return laid;
        }),
        width,
      );
  }, [groups, width, target]);

  const day = (g: Laid<DayGroup> & { firstIndex: number }, style?: CSSProperties, className?: string) => {
    const all = g.items.every((c) => selected.has(c.id));
    return (
      <section key={g.key} aria-label={g.label} className={cn("group/day min-w-0", className)} style={style}>
        <div
          className="sticky top-0 z-10 flex items-center gap-2 bg-gradient-to-b from-bg from-55% to-bg/0 px-0.5"
          style={{ height: HEADER_H }}
        >
          <h2 className="truncate text-[13px] font-semibold tracking-[0.005em] text-fg">{g.label}</h2>
          <span className="shrink-0 text-[12px] tabular-nums text-fg-muted">{g.items.length}</span>
          <button
            type="button"
            onClick={() =>
              onSelectDay(
                g.items.map((c) => c.id),
                !all,
              )
            }
            className="interactive flex h-6 shrink-0 items-center rounded-pill px-1.5 text-[11.5px] text-fg-muted outline-none hover:bg-white/[0.06] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/30"
          >
            {all ? "Deselect" : "Select"}
          </button>
          <span className="shrink-0 whitespace-nowrap text-[11.5px] tabular-nums text-fg-secondary"
            aria-label={`${formatBytes(g.bytes)} used by ${g.label}'s visible captures`}>
            {formatBytes(g.bytes)}
          </span>
        </div>
        <div className="flex flex-col" style={{ gap: ROW_GAP }}>
          {g.rows.map((row, r) => (
            <GalleryRow key={r} height={row.h}>
              {(showMedia) => row.cells.map(({ i, w }) => {
                const c = g.items[i];
                const n = g.firstIndex + i;
                return (
                  <Tile
                    key={c.id}
                    c={c}
                    w={w}
                    h={row.h}
                    showMedia={showMedia}
                    selected={selected.has(c.id)}
                    selecting={selecting}
                    arrive={fresh.has(c.id)}
                    delay={n < CASCADE_CAP ? CASCADE_LEAD + n * CASCADE_STEP : undefined}
                    onActivate={onActivate}
                    onCheck={onCheck}
                    onQuick={onQuick}
                  />
                );
              })}
            </GalleryRow>
          ))}
        </div>
      </section>
    );
  };

  return (
    <div ref={box} className={cn("w-full pb-28", cascade && "gfx-cascade")}>
      {width > 0 &&
        blocks.map((b) =>
          b.kind === "day" ? (
            day(b.day, { containIntrinsicSize: `auto ${b.day.height}px` }, "day-group")
          ) : (
            <div
              key={b.days[0].key}
              className="day-group flex items-start"
              style={{ gap: SHELF_GAP, containIntrinsicSize: `auto ${b.height}px` }}
            >
              {b.days.map((d) => day(d, { width: d.width, flex: "none" }))}
            </div>
          ),
        )}
    </div>
  );
});

/** Keep tile positions and keyboard targets present while releasing offscreen image and video elements. */
function GalleryRow({ height, children }: { height: number; children: (showMedia: boolean) => ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const [showMedia, setShowMedia] = useState(() => typeof ContentVisibilityAutoStateChangeEvent === "undefined");
  useLayoutEffect(() => {
    const row = ref.current!;
    const update = (event: Event) => {
      if (event.target === row) setShowMedia(!(event as ContentVisibilityAutoStateChangeEvent).skipped);
    };
    row.addEventListener("contentvisibilityautostatechange", update);
    return () => row.removeEventListener("contentvisibilityautostatechange", update);
  }, []);
  return <div ref={ref} className="gallery-row flex" style={{ height, gap: GAP }}>{children(showMedia)}</div>;
}

const Badge = ({ children, className, title }: { children: ReactNode; className?: string; title?: string }) => (
  <span
    title={title}
    className={cn(
      "inline-flex h-5 shrink-0 items-center gap-1 rounded-[6px] bg-black/75 px-1.5 text-[10.5px] font-medium leading-none text-white/90 ring-1 ring-white/10",
      className,
    )}
  >
    {children}
  </span>
);

const QUICK: { action: QuickAction; label: string; icon: typeof CopyIcon }[] = [
  { action: "copy", label: "Copy", icon: CopyIcon },
  { action: "save", label: "Save", icon: DownloadSimpleIcon },
  { action: "delete", label: "Delete", icon: TrashIcon },
];

/* memo: a selection change redraws only the tiles whose state changed */
const Tile = memo(function Tile({
  c,
  w,
  h,
  showMedia,
  selected,
  selecting,
  arrive,
  delay,
  onActivate,
  onCheck,
  onQuick,
}: {
  c: Capture;
  w: number;
  h: number;
  showMedia: boolean;
  selected: boolean;
  selecting: boolean;
  arrive: boolean;
  delay?: number;
  onActivate: (id: string, mods: Mods) => void;
  onCheck: (id: string, shift: boolean) => void;
  onQuick: (action: QuickAction, id: string) => void;
}) {
  const [failed, setFailed] = useState(false);
  const video = c.kind === "video";
  const shape = c.width / Math.max(1, c.height);
  const box = w / h;
  /* clamped to a tile shape it doesn't have: shown whole, on the well */
  const whole = Math.abs(shape - box) / box > 0.06;
  const narrow = w < 150;
  const tracks = c.audioTracks ?? [];
  const what = c.clip ? "Clip" : video ? "Recording" : "Screenshot";
  const saved = c.savedTo.length > 0;
  const label = `${what}, ${formatWhen(c.createdMs)}${video && c.durationMs ? `, ${formatDuration(c.durationMs)}` : ""}${
    saved ? `, saved to ${shortFolder(parentFolder(c.savedTo[c.savedTo.length - 1]))}` : ""
  }`;
  const meta = video
    ? `${resolutionLabel(c.width, c.height)}${c.fps ? ` · ${c.fps} fps` : ""}`
    : `${c.width} × ${c.height}`;

  return (
    <div
      data-tile={c.id}
      data-selected={selected || undefined}
      className={cn("tile group/tile relative shrink-0 overflow-hidden rounded-[12px] bg-well", delay != null && "gfx-tile", arrive && "tile-arrive")}
      style={{ width: w, height: h, "--gfx-d": delay == null ? undefined : `${delay}ms` } as CSSProperties}
    >
      {showMedia && (failed ? (
        <span className="tile-media grid size-full place-items-center text-fg-muted">
          {video ? <FilmStripIcon className="size-6" /> : <ImageBrokenIcon className="size-6" />}
        </span>
      ) : video && !c.thumb ? (
        <video
          src={fileSrc(c.path)}
          preload="metadata"
          muted
          playsInline
          disablePictureInPicture
          onError={() => setFailed(true)}
          className="tile-media block size-full object-cover"
        />
      ) : (
        <img
          src={fileSrc(c.thumb ?? c.path)}
          alt=""
          loading="lazy"
          decoding="async"
          draggable={false}
          onError={() => setFailed(true)}
          className={cn("tile-media block size-full", whole ? "object-contain" : "object-cover")}
        />
      ))}

      {/* the lit hairline, over the picture */}
      <span aria-hidden className="stroke-lit pointer-events-none absolute! inset-0 z-[2] rounded-[inherit]" />

      {/* the whole tile opens it, or selects it while selecting */}
      <button
        type="button"
        aria-label={label}
        aria-pressed={selecting ? selected : undefined}
        title={selecting ? undefined : label}
        onClick={(e) => onActivate(c.id, { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey })}
        onKeyDown={(e) => {
          if (e.key === " ") {
            e.preventDefault();
            onCheck(c.id, e.shiftKey);
          }
        }}
        className="absolute inset-0 z-[1] rounded-[inherit] outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-white/70"
      />

      {video && (
        <span aria-hidden className="pointer-events-none absolute inset-0 z-[2] grid place-items-center">
          <span className="grid size-10 place-items-center rounded-full bg-black/65 ring-1 ring-white/20 transition-transform duration-300 ease-glide group-hover/tile:scale-110">
            <PlayIcon className="ml-0.5 size-4 text-white" weight="fill" />
          </span>
        </span>
      )}

      {/* the bottom: a shade and the details on hover, the badges always */}
      <span
        aria-hidden
        className="pointer-events-none absolute inset-x-0 bottom-0 z-[2] h-14 bg-gradient-to-t from-black/70 to-transparent opacity-0 transition-opacity duration-200 group-hover/tile:opacity-100"
      />
      <span className={cn("pointer-events-none absolute inset-x-2 bottom-2 z-[3] flex items-center gap-1", (w < 105 || h < 86) && "hidden")}>
        {c.clip && (
          <Badge title="Instant-replay clip">
            <ClockCounterClockwiseIcon className="size-3 text-[#8aa5fc]" weight="bold" />
            {!narrow && <span>Clip</span>}
          </Badge>
        )}
        {saved && (
          <Badge className="text-positive">
            <CheckCircleIcon className="size-3" weight="fill" />
            {!narrow && <span className="text-white/90">Saved</span>}
          </Badge>
        )}
        <span className="min-w-0 flex-1 truncate px-0.5 font-mono text-[10.5px] text-white/85 opacity-0 transition-opacity duration-200 group-hover/tile:opacity-100">
          {meta}
        </span>
        {video && tracks.length > 1 && !narrow && <Badge>{plural(tracks.length, "track")}</Badge>}
        {video && tracks.length === 0 && (
          <Badge title="No audio">
            <SpeakerSimpleSlashIcon className="size-3" />
          </Badge>
        )}
        {video && c.durationMs !== null && <Badge className="font-mono tabular-nums">{formatDuration(c.durationMs)}</Badge>}
      </span>

      {/* select */}
      <button
        type="button"
        role="checkbox"
        aria-checked={selected}
        aria-label={selected ? "Deselect" : "Select"}
        onClick={(e) => {
          e.stopPropagation();
          onCheck(c.id, e.shiftKey);
        }}
        className={cn(
          "absolute left-2 top-2 z-[3] grid size-[22px] place-items-center rounded-full outline-none transition-[opacity,background-color,border-color,scale] duration-200 ease-snap focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-white/70 active:scale-90",
          selected
            ? "bg-white text-black shadow-[0_2px_10px_rgba(0,0,0,0.5)]"
            : "border-[1.5px] border-white/85 bg-black/55 text-transparent hover:bg-black/75 hover:text-white/70",
          selected || selecting ? "opacity-100" : "opacity-0 group-hover/tile:opacity-100",
        )}
      >
        <CheckIcon className="size-3" weight="bold" />
      </button>

      {/* quick actions */}
      {!selecting && w >= 168 && (
        <span className="absolute right-2 top-2 z-[3] flex gap-1 opacity-0 transition-opacity duration-200 focus-within:opacity-100 group-hover/tile:opacity-100">
          {QUICK.map(({ action, label: l, icon: Glyph }) => (
            <button
              key={action}
              type="button"
              aria-label={l}
              title={l}
              onClick={(e) => {
                e.stopPropagation();
                onQuick(action, c.id);
              }}
              className={cn(
                "interactive grid size-7 place-items-center rounded-[9px] bg-black/70 text-white/85 outline-none ring-1 ring-white/15 hover:bg-black/90 hover:text-white focus-visible:ring-2 focus-visible:ring-white/70",
                action === "delete" && "hover:text-negative",
              )}
            >
              <Glyph className="size-3.5" />
            </button>
          ))}
        </span>
      )}

      {selected && (
        <span aria-hidden className="pointer-events-none absolute inset-0 z-[2] rounded-[inherit] ring-2 ring-inset ring-white/90" />
      )}
    </div>
  );
});
