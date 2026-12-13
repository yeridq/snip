import {
  AppWindowIcon,
  ArrowClockwiseIcon,
  CheckIcon,
  ClockCounterClockwiseIcon,
  CornersOutIcon,
  MagnifyingGlassIcon,
  MonitorIcon,
  SlidersHorizontalIcon,
  SparkleIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";

import { api } from "@/lib/api";
import { clipSourceName } from "@/lib/clipSource";
import { cn, formatSeconds } from "@/lib/format";
import { replayStore, useStore } from "@/lib/store";
import type { CaptureDisplay, CaptureSources, CaptureWindow, ClipSource, ReplayMode, Settings } from "@/lib/types";
import { IconButton, PillButton, Segmented } from "./ui";

type FilterTab = "all" | "displays" | "windows";

const REPLAY_MODES: { value: ReplayMode; label: string; title: string }[] = [
  { value: "off", label: "Off", title: "Instant replay off" },
  { value: "games", label: "Games", title: "While the selected source is fullscreen" },
  { value: "always", label: "Always", title: "Always keep instant replay running" },
];

/** Visual picker for choosing what instant replay captures: Auto (full screen), a specific monitor, or any open window. */
export default function ClipSourcePicker({
  state,
  clips,
  onClipSettings,
  onSelect,
  onModeChange,
  onClose,
}: {
  state: "in" | "out";
  clips: Settings["clips"];
  onClipSettings: () => void;
  onSelect: (next: ClipSource, meta?: { minimized?: boolean; label?: string }) => void;
  onModeChange: (mode: ReplayMode) => void;
  onClose: () => void;
}) {
  const { source, mode, resolution, fps, quality } = clips;
  const replay = useStore(replayStore);
  const [sources, setSources] = useState<CaptureSources | null>(null);
  const [loading, setLoading] = useState(false);
  const [filter, setFilter] = useState<FilterTab>("all");
  const [query, setQuery] = useState("");
  const reqSeq = useRef(0);
  const searchRef = useRef<HTMLInputElement>(null);
  const sheetRef = useRef<HTMLDivElement>(null);

  const refresh = useCallback(async () => {
    const seq = ++reqSeq.current;
    setLoading(true);
    try {
      const next = await api.listCaptureSources();
      if (seq === reqSeq.current) setSources(next);
    } catch {
      // Keep the current sources available until the next refresh.
    } finally {
      if (seq === reqSeq.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (state !== "in") return;
    setQuery("");
    void refresh();
  }, [state, refresh]);

  /* Quick keyboard ergonomics inside the picker: `/` focuses search, `r` refreshes previews. */
  useEffect(() => {
    if (state !== "in") return;
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const typing = !!target?.closest("input, textarea, select");
      if (e.key === "Escape" && typing && query) {
        e.preventDefault();
        e.stopPropagation();
        setQuery("");
        return;
      }
      if (typing || e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key === "/") {
        e.preventDefault();
        searchRef.current?.focus();
      } else if (e.key.toLowerCase() === "r") {
        e.preventDefault();
        void refresh();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [state, query, refresh]);

  const q = query.trim().toLowerCase();

  const displays = useMemo(() => {
    const list = sources?.displays ?? [];
    if (!q) return list;
    return list.filter(
      (d) =>
        d.label.toLowerCase().includes(q) ||
        `${d.width}x${d.height}`.includes(q) ||
        `${d.width}×${d.height}`.includes(q) ||
        (d.primary && "primary".includes(q)),
    );
  }, [sources, q]);

  const showAuto = !q || "auto full screen primary games".includes(q);

  const windows = useMemo(() => {
    const list = sources?.windows ?? [];
    if (!q) return list;
    return list.filter(
      (w) =>
        w.appName.toLowerCase().includes(q) ||
        w.title.toLowerCase().includes(q) ||
        w.process.toLowerCase().includes(q),
    );
  }, [sources, q]);

  const matchedWindowHwnd = useMemo(() => {
    if (source.kind !== "window") return null;
    return sources?.windows.find((w) => w.hwnd === source.hwnd && !w.minimized &&
      (!source.process || source.process.toLowerCase() === w.process.toLowerCase()))?.hwnd ?? null;
  }, [source, sources]);

  const pinnedWindowOffline = source.kind === "window" && sources !== null && matchedWindowHwnd === null && !q;

  const isDisplaySelected = (d: CaptureDisplay) =>
    source.kind === "display" && source.deviceName.toLowerCase() === d.deviceName.toLowerCase();

  const statusLine = (() => {
    if (replay?.frozen) return { tone: "waiting" as const, text: "Replay paused · last clip available" };
    if (replay?.running) {
      return {
        tone: "active" as const,
        text: `Clipping ${replay.monitor ?? clipSourceName(source)} · ${formatSeconds(replay.bufferedMs / 1000)} buffered`,
      };
    }
    if (replay?.waiting) {
      return { tone: "waiting" as const, text: replay.waiting };
    }
    if (mode === "off") {
      return { tone: "muted" as const, text: "Replay is off · choose Games or Always to enable it" };
    }
    return {
      tone: "muted" as const,
      text:
        source.kind === "auto" && mode === "games"
          ? "Armed · starts automatically when a fullscreen game opens"
          : `Ready · ${clipSourceName(source)}`,
    };
  })();

  const showDisplaysSection = filter === "all" || filter === "displays";
  const showWindowsSection = filter === "all" || filter === "windows";
  const totalWindows = sources?.windows.length ?? 0;

  return (
    <>
      <div
        aria-hidden
        data-state={state}
        onClick={onClose}
        className="scrim absolute inset-x-0 bottom-0 top-[var(--bar-h)] z-[52] bg-black/60"
      />
      <div className="pointer-events-none absolute inset-x-3 bottom-3 top-[calc(var(--bar-h)+10px)] z-[55] flex items-center justify-center">
        <div
          ref={sheetRef}
          role="dialog"
          aria-label="Clip source"
          data-state={state}
          inert={state === "out"}
          className="settings-sheet pointer-events-auto relative flex h-full max-h-[670px] w-full max-w-[860px] flex-col overflow-hidden rounded-[22px] bg-sunk-2/95 shadow-[0_28px_90px_rgba(0,0,0,0.88)] backdrop-blur-xl"
        >
          <span aria-hidden className="stroke-lit pointer-events-none absolute! inset-0 z-20 rounded-[inherit]" />

          {/* Header */}
          <div className="flex shrink-0 items-center gap-3 border-b border-white/[0.06] px-5 py-3.5">
            <span
              aria-hidden
              className={cn(
                "grid size-9 shrink-0 place-items-center rounded-[11px]",
                replay?.running
                  ? "bg-orb-tilt shadow-[0_0_22px_-6px_rgba(106,142,254,0.75),inset_0_1px_0_rgba(255,255,255,0.18)]"
                  : "bg-white/[0.06]",
              )}
            >
              <ClockCounterClockwiseIcon
                className={cn("size-[18px]", replay?.running ? "text-white" : "text-fg-secondary")}
                weight="bold"
              />
            </span>
            <div className="min-w-0 flex-1">
              <h2 className="truncate text-[15px] font-semibold leading-tight text-fg">Clip source</h2>
              <p className="mt-0.5 flex items-center gap-1.5 truncate text-[11.5px] text-fg-muted">
                <span
                  aria-hidden
                  className={cn(
                    "size-1.5 shrink-0 rounded-full",
                    statusLine.tone === "active"
                      ? "bg-[#8aa5fc] shadow-[0_0_8px_rgba(109,124,255,0.95)]"
                      : statusLine.tone === "waiting"
                        ? "bg-[#ffb37a] shadow-[0_0_8px_rgba(255,179,122,0.85)]"
                        : "bg-white/25",
                  )}
                />
                <span className="truncate">{statusLine.text}</span>
              </p>
            </div>

            <Segmented<ReplayMode>
              label="Instant replay mode"
              value={mode}
              onChange={onModeChange}
              options={REPLAY_MODES}
              className="w-[216px] shrink-0 max-[680px]:hidden"
            />

            <IconButton
              label="Refresh screens and windows"
              title="Refresh previews (R)"
              onClick={() => void refresh()}
              disabled={loading}
              className="hover-spin"
            >
              <ArrowClockwiseIcon className={cn("size-4", loading && "opacity-60")} />
            </IconButton>
            <IconButton label="Close clip source picker" title="Close (Esc)" onClick={onClose}>
              <XIcon className="size-4" />
            </IconButton>
          </div>

          {/* Filter & Search Bar */}
          <div className="flex shrink-0 flex-wrap items-center gap-2.5 border-b border-white/[0.05] bg-white/[0.015] px-5 py-2.5">
            <div
              role="tablist"
              aria-label="Filter clip sources"
              className="flex h-8 items-center gap-0.5 rounded-[10px] border border-white/[0.06] bg-white/[0.03] p-[3px]"
            >
              {(
                [
                  { id: "all", label: "All" },
                  { id: "displays", label: "Full screen", count: (sources?.displays.length ?? 0) + 1 },
                  { id: "windows", label: "Windows", count: totalWindows },
                ] as { id: FilterTab; label: string; count?: number }[]
              ).map((t) => {
                const on = filter === t.id;
                return (
                  <button
                    key={t.id}
                    type="button"
                    role="tab"
                    aria-selected={on}
                    onClick={() => setFilter(t.id)}
                    className={cn(
                      "interactive flex h-6 items-center gap-1.5 rounded-[7px] px-2.5 text-[12px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-white/30",
                      on
                        ? "bg-white/[0.1] text-fg shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]"
                        : "text-fg-muted hover:text-fg-secondary",
                    )}
                  >
                    <span>{t.label}</span>
                    {t.count !== undefined && sources && (
                      <span className={cn("text-[10.5px] tabular-nums", on ? "text-fg-secondary" : "text-fg-muted/75")}>
                        {t.count}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>

            <div className="relative ml-auto flex min-w-[190px] max-w-[270px] flex-1 items-center">
              <MagnifyingGlassIcon className="pointer-events-none absolute left-2.5 size-3.5 text-fg-muted" />
              <input
                ref={searchRef}
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Filter windows… (/)"
                aria-label="Filter screens and windows"
                className="h-8 w-full rounded-[10px] border border-white/[0.07] bg-white/[0.035] pl-8 pr-7 text-[12px] text-fg placeholder:text-fg-muted/70 outline-none transition-colors hover:border-white/[0.14] focus:border-white/[0.26] focus:bg-white/[0.05]"
              />
              {query && (
                <button
                  type="button"
                  aria-label="Clear filter"
                  onClick={() => setQuery("")}
                  className="interactive absolute right-1.5 grid size-5 place-items-center rounded-[6px] text-fg-muted hover:bg-white/[0.08] hover:text-fg"
                >
                  <XIcon className="size-3" />
                </button>
              )}
            </div>
          </div>

          {/* Source Grid */}
          <div className="scroll-quiet min-h-0 flex-1 overflow-y-auto px-5 py-4 [scrollbar-gutter:stable]">
            {!sources && loading ? (
              <LoadingGrid />
            ) : (
              <div className="flex flex-col gap-6">
                {/* Full screen section */}
                {showDisplaysSection && (showAuto || displays.length > 0) && (
                  <section aria-label="Full screen sources">
                    <div className="mb-2.5 flex items-baseline justify-between gap-3 px-0.5">
                      <h3 className="text-[10.5px] font-medium uppercase tracking-[0.12em] text-fg-muted">
                        Full screen
                      </h3>
                      <span className="text-[11px] text-fg-muted/80">Captures the whole monitor</span>
                    </div>
                    <div className="gfx-cascade grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                      {showAuto && (
                        <AutoCard
                          selected={source.kind === "auto"}
                          clipping={source.kind === "auto" && !!replay?.running}
                          delay={0}
                          onSelect={() => onSelect({ kind: "auto" }, { label: "Auto (full screen)" })}
                        />
                      )}
                      {displays.map((d, i) => {
                        const sel = isDisplaySelected(d);
                        return (
                          <DisplayCard
                            key={d.deviceName}
                            display={d}
                            selected={sel}
                            clipping={sel && !!replay?.running}
                            delay={(i + 1) * 35}
                            onSelect={() =>
                              onSelect(
                                { kind: "display", deviceName: d.deviceName, label: d.label },
                                { label: d.label },
                              )
                            }
                          />
                        );
                      })}
                    </div>
                  </section>
                )}

                {/* Open windows section */}
                {showWindowsSection && (
                  <section aria-label="Open application windows">
                    <div className="mb-2.5 flex items-baseline justify-between gap-3 px-0.5">
                      <h3 className="text-[10.5px] font-medium uppercase tracking-[0.12em] text-fg-muted">
                        Open windows
                      </h3>
                      <span className="text-[11px] text-fg-muted/80">
                        Captures only that app, even behind other windows
                      </span>
                    </div>

                    {pinnedWindowOffline && source.kind === "window" && (
                      <div className="mb-3 flex items-center gap-3 rounded-[14px] border border-[#ffb37a]/25 bg-[#ffb37a]/[0.06] px-3.5 py-2.5">
                        <span className="grid size-8 shrink-0 place-items-center rounded-[9px] bg-[#ffb37a]/15 text-[#ffb37a]">
                          <AppWindowIcon className="size-4" weight="bold" />
                        </span>
                        <div className="min-w-0 flex-1">
                          <p className="truncate text-[12.5px] font-medium text-fg">
                            Pinned to {clipSourceName(source)} <span className="font-normal text-[#ffb37a]">· Not open</span>
                          </p>
                          <p className="truncate text-[11px] text-fg-muted">
                            Restore this window or select a new one below.
                          </p>
                        </div>
                        <PillButton
                          size="xs"
                          variant="ghost"
                          onClick={() => onSelect({ kind: "auto" }, { label: "Auto (full screen)" })}
                        >
                          Switch to Auto
                        </PillButton>
                      </div>
                    )}

                    {windows.length === 0 ? (
                      <div className="flex flex-col items-center justify-center rounded-[16px] border border-white/[0.06] bg-white/[0.02] px-6 py-10 text-center">
                        <AppWindowIcon className="size-7 text-fg-muted/60" />
                        <p className="mt-2 text-[13px] font-medium text-fg-secondary">
                          {q ? `No open windows match “${query}”` : "No other open windows found"}
                        </p>
                        <p className="mt-0.5 text-[11.5px] text-fg-muted">
                          {q
                            ? "Try another app name or clear the search filter."
                            : "Open a game or app and press Refresh to pin it for clipping."}
                        </p>
                      </div>
                    ) : (
                      <div className="gfx-cascade grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                        {windows.map((w, i) => {
                          const sel = matchedWindowHwnd === w.hwnd;
                          return (
                            <WindowCard
                              key={w.hwnd}
                              win={w}
                              selected={sel}
                              clipping={sel && !!replay?.running}
                              delay={Math.min(i, 8) * 30}
                              onSelect={() =>
                                onSelect(
                                  { kind: "window", hwnd: w.hwnd, title: w.title, process: w.process },
                                  { minimized: w.minimized, label: w.appName },
                                )
                              }
                            />
                          );
                        })}
                      </div>
                    )}
                  </section>
                )}
              </div>
            )}
          </div>

          {/* Footer */}
          <div className="flex shrink-0 items-center justify-between gap-3 border-t border-white/[0.06] bg-white/[0.015] px-5 py-3">
            <div className="flex min-w-0 items-center gap-3">
              <PillButton size="xs" variant="ghost" onClick={onClipSettings}>
                <SlidersHorizontalIcon className="size-3.5" weight="bold" />
                Clip quality
              </PillButton>
              <span className="truncate text-[11.5px] text-fg-muted">
                {resolution === "native" ? "Native" : resolution} · {fps} fps · <span className="capitalize">{quality}</span>
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              {source.kind !== "auto" && (
                <PillButton
                  size="xs"
                  variant="quiet"
                  onClick={() => onSelect({ kind: "auto" }, { label: "Auto (full screen)" })}
                >
                  Reset to Auto
                </PillButton>
              )}
              <PillButton size="xs" variant="ghost" onClick={onClose}>
                Done
              </PillButton>
            </div>
          </div>
        </div>
      </div>
    </>
  );
}

/* ── source cards ────────────────────────────────────────────────────────── */

function SelectedBadge({ clipping }: { clipping: boolean }) {
  return (
    <span className="inline-flex items-center gap-1 rounded-pill bg-orb-tilt px-2 py-[3px] text-[10.5px] font-semibold leading-none text-white shadow-[0_2px_14px_rgba(100,123,176,0.65)]">
      <CheckIcon className="size-2.5" weight="bold" />
      {clipping ? "Clipping" : "Selected"}
    </span>
  );
}

function AutoCard({
  selected,
  clipping,
  delay,
  onSelect,
}: {
  selected: boolean;
  clipping: boolean;
  delay: number;
  onSelect: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onSelect}
      style={{ "--gfx-d": `${delay}ms` } as CSSProperties}
      aria-pressed={selected}
      className={cn(
        "tile gfx-tile group relative flex flex-col overflow-hidden rounded-[15px] text-left outline-none focus-visible:ring-2 focus-visible:ring-white/40",
        selected
          ? "bg-white/[0.055] shadow-[0_14px_34px_-14px_rgba(109,124,255,0.45)]"
          : "border border-white/[0.07] bg-white/[0.025] hover:border-white/[0.16] hover:bg-white/[0.045]",
      )}
    >
      {selected && <span aria-hidden className="stroke-aurora pointer-events-none absolute! inset-0 z-10 rounded-[inherit]" />}

      <div className="relative aspect-[16/10] w-full overflow-hidden bg-[#090a10]">
        {/* Ambient aurora wash */}
        <div
          aria-hidden
          className="tile-media absolute inset-0"
          style={{
            background:
              "radial-gradient(ellipse 85% 75% at 22% 18%, rgba(109,124,255,0.28), transparent 65%), radial-gradient(ellipse 75% 70% at 84% 82%, rgba(154,123,255,0.22), transparent 65%), linear-gradient(160deg, #0d0f18 0%, #09090e 100%)",
          }}
        />
        {/* Clean optical monitor schematic */}
        <div className="relative flex h-full w-full flex-col items-center justify-center gap-2 p-4">
          <div className="relative flex h-[54px] w-[92px] items-center justify-center rounded-[10px] border border-white/[0.14] bg-white/[0.04] shadow-[inset_0_1px_0_rgba(255,255,255,0.12),0_10px_24px_rgba(0,0,0,0.45)]">
            <SparkleIcon className="size-5 text-[#a7bcff]" weight="fill" />
            <span className="absolute -bottom-2 h-[3px] w-7 rounded-full bg-white/[0.18]" />
          </div>
        </div>

        <span className="absolute left-2 top-2 inline-flex items-center gap-1 rounded-pill border border-white/[0.12] bg-black/55 px-2 py-[3px] text-[10px] font-medium tracking-[0.02em] text-fg-secondary backdrop-blur-md">
          Smart
        </span>
        {selected && (
          <span className="absolute right-2 top-2">
            <SelectedBadge clipping={clipping} />
          </span>
        )}
      </div>

      <div className="flex items-center gap-2.5 px-3 py-2.5">
        <span className="grid size-7 shrink-0 place-items-center rounded-[8px] bg-white/[0.06] text-[#9eb4ff]">
          <SparkleIcon className="size-3.5" weight="fill" />
        </span>
        <div className="min-w-0 flex-1">
          <p className="truncate text-[12.5px] font-semibold leading-tight text-fg">Auto · Full screen</p>
          <p className="mt-0.5 truncate text-[11px] leading-tight text-fg-muted">
            Follows fullscreen games or primary display
          </p>
        </div>
      </div>
    </button>
  );
}

function DisplayCard({
  display: d,
  selected,
  clipping,
  delay,
  onSelect,
}: {
  display: CaptureDisplay;
  selected: boolean;
  clipping: boolean;
  delay: number;
  onSelect: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onSelect}
      style={{ "--gfx-d": `${delay}ms` } as CSSProperties}
      aria-pressed={selected}
      className={cn(
        "tile gfx-tile group relative flex flex-col overflow-hidden rounded-[15px] text-left outline-none focus-visible:ring-2 focus-visible:ring-white/40",
        selected
          ? "bg-white/[0.055] shadow-[0_14px_34px_-14px_rgba(109,124,255,0.45)]"
          : "border border-white/[0.07] bg-white/[0.025] hover:border-white/[0.16] hover:bg-white/[0.045]",
      )}
    >
      {selected && <span aria-hidden className="stroke-aurora pointer-events-none absolute! inset-0 z-10 rounded-[inherit]" />}

      <div className="relative aspect-[16/10] w-full overflow-hidden bg-[#0a0b0f]">
        {d.thumb ? (
          <img
            src={d.thumb}
            alt=""
            draggable={false}
            className="tile-media h-full w-full object-cover"
          />
        ) : (
          <div className="flex h-full w-full items-center justify-center bg-gradient-to-br from-[#131520] to-[#090a0e]">
            <MonitorIcon className="size-8 text-fg-muted/50" />
          </div>
        )}
        <div aria-hidden className="pointer-events-none absolute inset-0 bg-gradient-to-t from-black/55 via-transparent to-black/20" />

        {d.primary && (
          <span className="absolute left-2 top-2 rounded-pill border border-white/[0.14] bg-black/55 px-2 py-[3px] text-[10px] font-medium text-fg-secondary backdrop-blur-md">
            Primary
          </span>
        )}
        {selected && (
          <span className="absolute right-2 top-2">
            <SelectedBadge clipping={clipping} />
          </span>
        )}
        <span className="absolute bottom-2 right-2 rounded-[6px] border border-white/[0.1] bg-black/65 px-1.5 py-[2px] font-mono text-[10px] tabular-nums text-fg-secondary backdrop-blur-md">
          {d.width}×{d.height}
        </span>
      </div>

      <div className="flex items-center gap-2.5 px-3 py-2.5">
        <span className="grid size-7 shrink-0 place-items-center rounded-[8px] bg-white/[0.06] text-fg-secondary">
          <MonitorIcon className="size-3.5" weight={selected ? "fill" : "regular"} />
        </span>
        <div className="min-w-0 flex-1">
          <p className="truncate text-[12.5px] font-semibold leading-tight text-fg">{d.label}</p>
          <p className="mt-0.5 truncate text-[11px] leading-tight text-fg-muted">
            {d.primary ? "Primary full screen" : "Secondary full screen"}
          </p>
        </div>
      </div>
    </button>
  );
}

function WindowCard({
  win: w,
  selected,
  clipping,
  delay,
  onSelect,
}: {
  win: CaptureWindow;
  selected: boolean;
  clipping: boolean;
  delay: number;
  onSelect: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onSelect}
      style={{ "--gfx-d": `${delay}ms` } as CSSProperties}
      aria-pressed={selected}
      className={cn(
        "tile gfx-tile group relative flex flex-col overflow-hidden rounded-[15px] text-left outline-none focus-visible:ring-2 focus-visible:ring-white/40",
        selected
          ? "bg-white/[0.055] shadow-[0_14px_34px_-14px_rgba(109,124,255,0.45)]"
          : "border border-white/[0.07] bg-white/[0.025] hover:border-white/[0.16] hover:bg-white/[0.045]",
        w.minimized && !selected && "opacity-80 hover:opacity-100",
      )}
    >
      {selected && <span aria-hidden className="stroke-aurora pointer-events-none absolute! inset-0 z-10 rounded-[inherit]" />}

      <div className="relative aspect-[16/10] w-full overflow-hidden bg-[#0a0b0f]">
        {w.thumb ? (
          <img
            src={w.thumb}
            alt=""
            draggable={false}
            className="tile-media h-full w-full object-cover object-top"
          />
        ) : (
          <div className="flex h-full w-full flex-col items-center justify-center gap-1.5 bg-gradient-to-br from-[#13141c] to-[#090a0e]">
            <span className="grid size-11 place-items-center rounded-[13px] border border-white/[0.08] bg-white/[0.05] shadow-lg">
              {w.icon ? (
                <img src={w.icon} alt="" draggable={false} className="size-7 object-contain" />
              ) : (
                <AppWindowIcon className="size-5 text-fg-muted" />
              )}
            </span>
            {w.minimized && <span className="text-[10.5px] text-fg-muted">Minimized</span>}
          </div>
        )}
        <div aria-hidden className="pointer-events-none absolute inset-0 bg-gradient-to-t from-black/55 via-transparent to-black/15" />

        {w.fullscreen && (
          <span className="absolute left-2 top-2 inline-flex items-center gap-1 rounded-pill border border-[#8aa5fc]/35 bg-[#12172b]/80 px-2 py-[3px] text-[10px] font-medium text-[#c5d4ff] backdrop-blur-md">
            <CornersOutIcon className="size-2.5" weight="bold" />
            Fullscreen
          </span>
        )}
        {w.minimized && !w.fullscreen && (
          <span className="absolute left-2 top-2 rounded-pill border border-[#ffb37a]/25 bg-black/65 px-2 py-[3px] text-[10px] font-medium text-[#ffb37a] backdrop-blur-md">
            Minimized
          </span>
        )}
        {selected && (
          <span className="absolute right-2 top-2">
            <SelectedBadge clipping={clipping} />
          </span>
        )}
        <span className="absolute bottom-2 right-2 rounded-[6px] border border-white/[0.1] bg-black/65 px-1.5 py-[2px] font-mono text-[10px] tabular-nums text-fg-secondary backdrop-blur-md">
          {w.width}×{w.height}
        </span>
      </div>

      <div className="flex items-center gap-2.5 px-3 py-2.5">
        <span className="grid size-7 shrink-0 place-items-center overflow-hidden rounded-[8px] bg-white/[0.06] text-fg-secondary">
          {w.icon ? (
            <img src={w.icon} alt="" draggable={false} className="size-[18px] object-contain" />
          ) : (
            <AppWindowIcon className="size-3.5" />
          )}
        </span>
        <div className="min-w-0 flex-1">
          <p className="truncate text-[12.5px] font-semibold leading-tight text-fg">{w.appName}</p>
          <p className="mt-0.5 truncate text-[11px] leading-tight text-fg-muted">
            {w.title !== w.appName ? w.title : w.process || "Application window"}
          </p>
        </div>
      </div>
    </button>
  );
}

function LoadingGrid() {
  return (
    <div className="flex flex-col gap-5">
      <div>
        <div className="mb-2.5 h-3 w-20 rounded bg-white/[0.06]" />
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {[0, 1, 2].map((i) => (
            <div key={i} className="overflow-hidden rounded-[15px] border border-white/[0.06] bg-white/[0.02]">
              <div className="aspect-[16/10] bg-white/[0.03]" />
              <div className="flex items-center gap-2.5 px-3 py-2.5">
                <div className="size-7 rounded-[8px] bg-white/[0.05]" />
                <div className="flex-1 space-y-1.5">
                  <div className="h-3 w-24 rounded bg-white/[0.06]" />
                  <div className="h-2.5 w-36 rounded bg-white/[0.04]" />
                </div>
              </div>
            </div>
          ))}
        </div>
      </div>
      <p className="text-center text-[11.5px] text-fg-muted">Capturing live previews…</p>
    </div>
  );
}
