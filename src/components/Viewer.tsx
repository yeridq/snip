import {
  ArrowSquareOutIcon,
  CaretDownIcon,
  CaretLeftIcon,
  CaretRightIcon,
  CheckIcon,
  CopyIcon,
  CornersInIcon,
  CornersOutIcon,
  DownloadSimpleIcon,
  ExportIcon,
  PencilSimpleIcon,
  ScissorsIcon,
  FilmStripIcon,
  FolderOpenIcon,
  FolderSimplePlusIcon,
  MicrophoneIcon,
  MusicNotesIcon,
  PauseIcon,
  PlayIcon,
  SpeakerHighIcon,
  SpeakerSlashIcon,
  TrashIcon,
  WaveformIcon,
  XIcon,
} from "@phosphor-icons/react";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react";

import { QuickEdit, TrimClip } from "./Editors";
import { api, fileSrc } from "@/lib/api";
import {
  cn,
  formatBytes,
  formatDuration,
  formatWhen,
  parentFolder,
  plural,
  shortFolder,
} from "@/lib/format";
import type { Capture } from "@/lib/types";
import { Chip, MenuDivider, MenuItem, MenuLabel, MenuPopup, useDismiss } from "./ui";

export type ViewerAction =
  | "copy"
  | "save"
  | "saveTo"
  | "reveal"
  | "open"
  | "delete"
  | "exportVideo"
  | "exportVideoTo"
  | "exportAudioM4a"
  | "exportAudioWav"
  | "applyTracks";

export interface ViewerTrackSelection {
  /** 0-based indices of enabled tracks in file order. */
  tracks: number[];
  /** true when every track in the recording is enabled. */
  all: boolean;
  /** Called right before an in-place rewrite so the <video> releases the file handle cleanly. */
  beforeReplace?: () => void;
  /** Called after an in-place rewrite succeeds (or fails) to restore playback. */
  afterReplace?: (updated?: Capture) => void;
}

function TrackGlyph({ name, className }: { name: string; className?: string }) {
  const cls = cn("size-3.5 shrink-0", className);
  if (name === "PC + Mic") return <WaveformIcon className={cls} />;
  if (name === "Mic") return <MicrophoneIcon className={cls} />;
  return <SpeakerHighIcon className={cls} />;
}

/** One capture, large: fitted to the window (never past its own pixels), ← and → to move along the current tab,
 * Esc to close. For multi-track videos, tracks can be enabled/disabled for live preview, copying, saving, or export. */
export function Viewer({
  items,
  index,
  step,
  backLabel,
  onIndex,
  onClose,
  onAction,
  onFooterHeight,
  onEdited,
}: {
  items: Capture[];
  index: number;
  /** how it got to this one: 0 opened, -1/1 stepped back/forward */
  step: number;
  backLabel: string;
  onIndex: (i: number, step: number) => void;
  onClose: () => void;
  onAction: (action: ViewerAction, c: Capture, sel?: ViewerTrackSelection) => Promise<boolean | void>;
  /** the footer's height, so toasts can sit above it */
  onFooterHeight: (h: number) => void;
  onEdited: (capture: Capture, message: string) => void;
}) {
  const c = items[index];
  const [editing, setEditing] = useState<string | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const footer = useRef<HTMLDivElement>(null);

  /* the keyboard comes with it (the gallery behind is inert while it is up) */
  useEffect(() => {
    root.current?.focus({ preventScroll: true });
  }, []);

  const [copied, setCopied] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [busyAction, setBusyAction] = useState<ViewerAction | null>(null);
  const [exportOpen, setExportOpen] = useState(false);
  const exportWrapRef = useRef<HTMLDivElement>(null);
  useDismiss(exportOpen, exportWrapRef, () => setExportOpen(false));

  /* ── track selection state (resets per capture or when the file's track list changes) ── */
  const trackKey = c ? `${c.id}|${c.bytes}|${(c.audioTracks ?? []).join(",")}` : "";
  const [enabled, setEnabled] = useState<boolean[]>(() => (c?.audioTracks ?? []).map(() => true));
  const [replacing, setReplacing] = useState(false);
  const [mediaRev, setMediaRev] = useState(0);

  useEffect(() => {
    const tracks = c?.audioTracks ?? [];
    setEnabled((prev) => prev.length === tracks.length && prev.every(Boolean) ? prev : tracks.map(() => true));
    setExportOpen(false);
    setConfirm(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [trackKey]);

  /* extracted .m4a URLs for custom track preview, cached per capture signature */
  const trackCache = useRef<Map<string, string[]>>(new Map());
  const [trackUrls, setTrackUrls] = useState<string[] | null>(null);
  const [preparingTracks, setPreparingTracks] = useState(false);

  useEffect(() => {
    setTrackUrls(trackCache.current.get(trackKey) ?? null);
    setPreparingTracks(false);
  }, [trackKey]);

  useEffect(() => {
    const el = footer.current;
    if (!el) return;
    const ro = new ResizeObserver(([entry]) => onFooterHeight(entry.borderBoxSize[0].blockSize));
    ro.observe(el, { box: "border-box" });
    return () => {
      ro.disconnect();
      onFooterHeight(0);
    };
  }, [onFooterHeight]);

  /* a delete asked for and not confirmed lapses */
  useEffect(() => {
    if (!confirm) return;
    const t = window.setTimeout(() => setConfirm(null), 3000);
    return () => window.clearTimeout(t);
  }, [confirm]);

  useEffect(() => {
    if (!copied) return;
    const t = window.setTimeout(() => setCopied(null), 1600);
    return () => window.clearTimeout(t);
  }, [copied]);

  const tracks = useMemo(() => c?.audioTracks ?? [], [c?.audioTracks]);
  const enabledIndices = useMemo(
    () => enabled.reduce<number[]>((acc, on, i) => (on && i < tracks.length ? [...acc, i] : acc), []),
    [enabled, tracks.length],
  );
  const allEnabled = tracks.length === 0 || enabledIndices.length === tracks.length;

  /** Which audio track indices should actually sound during live playback:
   *  - None enabled → [] (silent)
   *  - Track 0 is "PC + Mic" and enabled → [0] (avoid doubling PC + Mic with PC audio / Mic)
   *  - Otherwise → all enabled tracks mixed in sync */
  const previewIndices = useMemo(() => {
    if (enabledIndices.length === 0) return [];
    if (tracks[0] === "PC + Mic" && enabled[0]) return [0];
    return enabledIndices;
  }, [enabledIndices, tracks, enabled]);

  const needsCustomAudio =
    !!c && c.kind === "video" && previewIndices.length > 0 && !(previewIndices.length === 1 && previewIndices[0] === 0);

  /* Lazily extract audio tracks to .m4a cache only when the user selects a non-default track preview */
  useEffect(() => {
    if (!needsCustomAudio || !c) {
      setPreparingTracks(false);
      return;
    }
    const cached = trackCache.current.get(trackKey);
    if (cached) {
      setTrackUrls(cached);
      return;
    }
    let cancelled = false;
    setPreparingTracks(true);
    api
      .prepareVideoTracks(c.id)
      .then((paths) => {
        if (cancelled) return;
        const urls = paths.map((p) => fileSrc(p));
        trackCache.current.set(trackKey, urls);
        setTrackUrls(urls);
        setPreparingTracks(false);
      })
      .catch(() => {
        if (cancelled) return;
        // Keep the user's export selection intact if the preview fails.
        setPreparingTracks(false);
      });
    return () => {
      cancelled = true;
    };
  }, [needsCustomAudio, c, trackKey]);

  if (!c) return null;
  const video = c.kind === "video";
  const what = c.clip ? "Clip" : video ? "Recording" : "Screenshot";

  // Size against the stage's content box so the media can load on the first render.
  const ratio = c.width > 0 && c.height > 0 ? c.width / c.height : 16 / 9;
  const maxWidth = Math.max(c.width / (window.devicePixelRatio || 1), video ? 460 : 1);
  const poster = c.thumb ? fileSrc(c.thumb) : undefined;
  const lastSave = c.savedTo[c.savedTo.length - 1];

  const trackMeta =
    tracks.length === 0
      ? "No audio"
      : allEnabled
        ? plural(tracks.length, "track")
        : enabledIndices.length === 0
          ? "Audio muted"
          : `${enabledIndices.length} of ${tracks.length} tracks`;

  const info = [
    `${c.width} × ${c.height}`,
    formatBytes(c.bytes),
    formatWhen(c.createdMs),
    ...(video
      ? [
          c.durationMs !== null ? formatDuration(c.durationMs) : null,
          c.fps ? `${c.fps} fps` : null,
          trackMeta,
        ]
      : []),
  ].filter(Boolean);

  /* Helpful cue when Track 1 (PC + Mic) is still on after the user turns off PC audio or Mic */
  const mixedOverlapNames =
    tracks[0] === "PC + Mic" && enabled[0]
      ? tracks.slice(1).filter((_, i) => !enabled[i + 1])
      : [];

  const toggleTrack = (i: number) => {
    setEnabled((prev) => prev.map((v, idx) => (idx === i ? !v : v)));
  };

  const soloTrack = (i: number) => {
    setEnabled((prev) => {
      const alreadySolo = prev.every((v, idx) => v === (idx === i));
      return alreadySolo ? prev.map(() => true) : prev.map((_, idx) => idx === i);
    });
  };

  const selectionPayload = (): ViewerTrackSelection | undefined => {
    if (!video || tracks.length === 0) return undefined;
    return {
      tracks: enabledIndices,
      all: allEnabled,
      beforeReplace: () => setReplacing(true),
      afterReplace: (updated) => {
        if (updated) {
          trackCache.current.delete(trackKey);
          setMediaRev((r) => r + 1);
        }
        setReplacing(false);
      },
    };
  };

  const runAction = (a: ViewerAction) => async () => {
    setExportOpen(false);
    setBusyAction(a);
    try {
      const ok = await onAction(a, c, selectionPayload());
      if (a === "copy" && ok !== false) setCopied(c.id);
    } finally {
      setBusyAction(null);
    }
  };

  const enabledNames = enabledIndices.map((i) => tracks[i]);
  const exportHeader =
    enabledIndices.length === 0
      ? "Video only (no audio)"
      : allEnabled
        ? `All ${plural(tracks.length, "track")}`
        : `${enabledNames.join(", ")}`;

  const rawSrc = fileSrc(c.path);
  const videoSrc = replacing
    ? undefined
    : mediaRev && !/^(blob|data):/i.test(rawSrc)
      ? `${rawSrc}${rawSrc.includes("?") ? "&" : "?"}v=${mediaRev}`
      : rawSrc;

  return (
    <div
      ref={root}
      role="dialog"
      aria-modal="true"
      aria-label={what}
      tabIndex={-1}
      className="absolute inset-x-0 bottom-0 top-[var(--bar-h)] z-30 flex flex-col bg-[#050507] outline-none"
    >
      {/* head */}
      <div className="flex h-12 shrink-0 items-center gap-3 px-3">
        <button
          type="button"
          onClick={onClose}
          title="Back (Esc)"
          className="interactive inline-flex h-8 items-center gap-1 rounded-[10px] bg-white/[0.05] pl-2 pr-3 text-[12px] text-fg-secondary outline-none ring-1 ring-white/[0.08] hover:bg-white/[0.1] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/40"
        >
          <CaretLeftIcon className="size-4" />
          {backLabel}
        </button>
        <div className="min-w-0 flex-1 text-center">
          <p className="truncate text-[13px] font-medium text-fg">{what}</p>
          <p className="truncate text-[11px] text-fg-muted">{formatWhen(c.createdMs)}</p>
        </div>
        <button type="button" disabled={!!busyAction || replacing} onClick={() => {
          stage.current?.querySelector("video")?.pause();
          setEditing(c.id);
        }} className="edit-action edit-accent">
          {video ? <ScissorsIcon size={16} /> : <PencilSimpleIcon size={16} />}
          {video ? "Trim" : "Edit"}
        </button>
        <span className="min-w-[72px] text-right font-mono text-[11px] tabular-nums text-fg-muted">
          {index + 1} / {items.length}
        </span>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close"
          title="Close (Esc)"
          className="interactive grid size-8 place-items-center rounded-[10px] bg-white/[0.05] text-fg-secondary outline-none ring-1 ring-white/[0.08] hover:bg-white/[0.1] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/40"
        >
          <XIcon className="size-4" />
        </button>
      </div>

      {editing === c.id && (video ? (
        <TrimClip key={c.id} capture={c} tracks={allEnabled ? null : enabledIndices}
          onCancel={() => setEditing(null)}
          onSaved={(copy, message) => { setEditing(null); onEdited(copy, message); }}>
          <TrackVideoPlayer src={videoSrc} durationHintMs={c.durationMs}
            previewIndices={previewIndices} trackUrls={trackUrls}
            preparingTracks={preparingTracks} replacing={false} />
        </TrimClip>
      ) : (
        <QuickEdit key={c.id} capture={c} onCancel={() => setEditing(null)}
          onSaved={(copy, message) => { setEditing(null); onEdited(copy, message); }} />
      ))}

      {/* the picture */}
      <div ref={stage} className="relative flex min-h-0 flex-1 items-center justify-center px-16 py-3 [container-type:size]">
        <div
          key={`${c.id}-${mediaRev}`}
          className={cn("relative overflow-hidden rounded-[12px] bg-well", step !== 0 && "viewer-step")}
          style={
            {
              width: `min(100cqw, ${ratio * 100}cqh, ${maxWidth}px)`,
              aspectRatio: ratio,
              "--step": step,
              backgroundImage: (!video || replacing) && poster ? `url("${poster}")` : undefined,
              backgroundSize: "cover",
            } as CSSProperties
          }
        >
          {video ? (
            <TrackVideoPlayer
              src={videoSrc}
              poster={poster}
              durationHintMs={c.durationMs}
              previewIndices={previewIndices}
              trackUrls={trackUrls}
              preparingTracks={preparingTracks}
              replacing={replacing}
            />
          ) : (
            <img
              src={rawSrc}
              alt=""
              decoding="async"
              fetchPriority="high"
              onError={(event) => { event.currentTarget.hidden = true; }}
              draggable={false}
              className="block size-full"
            />
          )}
          <span aria-hidden className="stroke-lit pointer-events-none absolute! inset-0 rounded-[inherit]" />
        </div>

        <Arrow side="left" disabled={index <= 0} onClick={() => onIndex(index - 1, -1)} />
        <Arrow side="right" disabled={index >= items.length - 1} onClick={() => onIndex(index + 1, 1)} />
      </div>

      {/* details, tracks and actions */}
      <div ref={footer} className="flex shrink-0 justify-center px-4 pb-4 pt-1">
        <div className="stroke-lit w-full max-w-[740px] rounded-[20px] bg-[#0b0b0c] p-3">
          <p className="mb-2.5 truncate px-1 font-mono text-[11px] text-fg-muted" title={info.join(" · ")}>
            {info.join(" · ")}
            {lastSave && (
              <span className="text-positive/90"> · Saved to {shortFolder(parentFolder(lastSave))}</span>
            )}
          </p>

          {/* Multi-track selector & export */}
          {video && tracks.length > 0 && (
            <div className="mb-2.5 border-b border-white/[0.06] pb-2.5">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="mr-0.5 px-1 text-[11px] font-medium text-fg-muted">Tracks</span>
                {tracks.map((name, i) => {
                  const on = !!enabled[i];
                  return (
                    <button
                      key={`${name}-${i}`}
                      type="button"
                      aria-pressed={on}
                      title={
                        on
                          ? `${name} is enabled · click to disable, double-click to solo`
                          : `${name} is disabled · click to enable, double-click to solo`
                      }
                      onClick={() => toggleTrack(i)}
                      onDoubleClick={(e) => {
                        e.preventDefault();
                        soloTrack(i);
                      }}
                      className={cn(
                        "interactive inline-flex h-7 shrink-0 items-center gap-1.5 rounded-pill border px-2.5 text-[11.5px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-white/35",
                        on
                          ? "border-white/[0.18] bg-white/[0.09] text-fg shadow-[inset_0_1px_0_rgba(255,255,255,0.06)] hover:border-white/[0.26] hover:bg-white/[0.13]"
                          : "border-white/[0.06] bg-white/[0.02] text-fg-muted hover:border-white/[0.12] hover:bg-white/[0.05] hover:text-fg-secondary",
                      )}
                    >
                      <span
                        aria-hidden
                        className={cn(
                          "size-1.5 shrink-0 rounded-full transition-colors",
                          on
                            ? "bg-[#8aa5fc] shadow-[0_0_7px_rgba(109,124,255,0.85)]"
                            : "bg-white/20",
                        )}
                      />
                      <TrackGlyph name={name} className={on ? "text-fg-secondary" : "text-fg-muted/70"} />
                      <span className={cn(!on && "line-through decoration-white/30")}>{name}</span>
                    </button>
                  );
                })}

                {!allEnabled && (
                  <button
                    type="button"
                    onClick={() => setEnabled(tracks.map(() => true))}
                    className="rounded-pill px-2 py-1 text-[11px] text-fg-muted outline-none transition-colors hover:bg-white/[0.06] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/30"
                  >
                    All on
                  </button>
                )}

                <span className="flex-1" />

                <div ref={exportWrapRef} className="relative">
                  <button
                    type="button"
                    aria-haspopup="menu"
                    aria-expanded={exportOpen}
                    disabled={busyAction !== null || replacing}
                    onClick={() => setExportOpen((v) => !v)}
                    className={cn(
                      "interactive inline-flex h-7 shrink-0 items-center gap-1.5 rounded-pill border px-2.5 text-[11.5px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-white/40 disabled:pointer-events-none disabled:opacity-50",
                      exportOpen || !allEnabled
                        ? "border-[#8aa5fc]/40 bg-[#6d7cff]/15 text-[#dce4ff] hover:bg-[#6d7cff]/22"
                        : "border-white/[0.1] bg-white/[0.05] text-fg-secondary hover:border-white/[0.18] hover:bg-white/[0.09] hover:text-fg",
                    )}
                  >
                    <ExportIcon className="size-3.5 shrink-0" />
                    {busyAction && busyAction.startsWith("export") ? "Exporting…" : "Export"}
                    <CaretDownIcon className="size-3 shrink-0 opacity-75" weight="bold" />
                  </button>

                  {exportOpen && (
                    <MenuPopup
                      className="bottom-[calc(100%+8px)] right-0 w-[268px]"
                      style={{ "--origin": "bottom right" } as CSSProperties}
                    >
                      <MenuLabel>{exportHeader}</MenuLabel>
                      <MenuItem
                        icon={FilmStripIcon}
                        label="Export video (.mp4)"
                        hint={allEnabled ? "Copy" : "Lossless"}
                        onSelect={() => void runAction("exportVideo")()}
                      />
                      <MenuItem
                        icon={FolderSimplePlusIcon}
                        label="Export video to…"
                        onSelect={() => void runAction("exportVideoTo")()}
                      />
                      <MenuDivider />
                      <MenuItem
                        icon={MusicNotesIcon}
                        label="Export audio (.m4a)…"
                        hint="AAC"
                        disabled={enabledIndices.length === 0}
                        onSelect={() => void runAction("exportAudioM4a")()}
                      />
                      <MenuItem
                        icon={WaveformIcon}
                        label="Export audio (.wav)…"
                        hint="PCM"
                        disabled={enabledIndices.length === 0}
                        onSelect={() => void runAction("exportAudioWav")()}
                      />
                      {!allEnabled && (
                        <>
                          <MenuDivider />
                          <MenuItem
                            icon={TrashIcon}
                            label="Apply to this recording"
                            hint="Remove off"
                            danger
                            onSelect={() => void runAction("applyTracks")()}
                          />
                        </>
                      )}
                    </MenuPopup>
                  )}
                </div>
              </div>

              {/* Helpful 1-click cue when PC + Mic is still enabled while PC audio or Mic was disabled */}
              {mixedOverlapNames.length > 0 && (
                <div className="mt-1.5 flex items-center gap-2 px-1 text-[11px] text-fg-muted">
                  <span>
                    <strong className="font-medium text-fg-secondary">PC + Mic</strong> still includes{" "}
                    {mixedOverlapNames.join(" & ")}
                  </span>
                  <button
                    type="button"
                    onClick={() => setEnabled((prev) => prev.map((v, i) => (i === 0 ? false : v)))}
                    className="rounded-[5px] bg-white/[0.06] px-1.5 py-0.5 text-[11px] text-fg-secondary transition-colors hover:bg-white/[0.12] hover:text-fg"
                  >
                    Turn off PC + Mic
                  </button>
                </div>
              )}
            </div>
          )}

          {/* Action chips */}
          <div className="flex flex-wrap items-center gap-2">
            {copied === c.id ? (
              <Chip data-viewer-copy icon={CheckIcon} label="Copied" tone="ok" onClick={() => void runAction("copy")()} />
            ) : (
              <Chip
                data-viewer-copy
                icon={CopyIcon}
                label={busyAction === "copy" ? "Copying…" : "Copy"}
                disabled={busyAction !== null || replacing}
                onClick={() => void runAction("copy")()}
                title={allEnabled ? "Copy (Ctrl C)" : "Copy video with selected tracks (Ctrl C)"}
              />
            )}
            <Chip
              icon={DownloadSimpleIcon}
              label={busyAction === "save" ? "Saving…" : "Save"}
              disabled={busyAction !== null || replacing}
              onClick={() => void runAction("save")()}
              title={allEnabled ? undefined : "Save video with selected tracks"}
            />
            <Chip
              icon={FolderSimplePlusIcon}
              label="Save to…"
              disabled={busyAction !== null || replacing}
              onClick={() => void runAction("saveTo")()}
              title={allEnabled ? undefined : "Save video with selected tracks to a folder"}
            />
            <Chip icon={FolderOpenIcon} label="Show in folder" onClick={() => void runAction("reveal")()} />
            <Chip
              icon={ArrowSquareOutIcon}
              label="Open"
              onClick={() => void runAction("open")()}
              title="Open in the default app"
            />
            <span className="flex-1" />
            <Chip
              icon={TrashIcon}
              label={confirm === c.id ? "Move to Recycle Bin?" : "Delete"}
              tone={confirm === c.id ? "danger" : "risky"}
              title="Delete (Del)"
              disabled={busyAction !== null || replacing}
              onClick={() => {
                if (confirm !== c.id) {
                  setConfirm(c.id);
                  return;
                }
                setConfirm(null);
                void runAction("delete")();
              }}
            />
          </div>
        </div>
      </div>
    </div>
  );
}

/* ── Studio multi-track video player ────────────────────────────────────── */

function TrackVideoPlayer({
  src,
  poster,
  durationHintMs,
  previewIndices,
  trackUrls,
  preparingTracks,
  replacing,
}: {
  src: string | undefined;
  poster?: string;
  durationHintMs: number | null;
  previewIndices: number[];
  trackUrls: string[] | null;
  preparingTracks: boolean;
  replacing: boolean;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const videoRef = useRef<HTMLVideoElement>(null);
  const audioRefs = useRef<(HTMLAudioElement | null)[]>([]);

  const [playing, setPlaying] = useState(false);
  const [time, setTime] = useState(0);
  const [duration, setDuration] = useState(durationHintMs ? durationHintMs / 1000 : 0);
  const [volume, setVolume] = useState(1);
  const [userMuted, setUserMuted] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [hovering, setHovering] = useState(false);
  const [showHud, setShowHud] = useState(true);
  const hideTimer = useRef<number>(0);

  const mode: "native" | "silent" | "custom" =
    previewIndices.length === 0
      ? "silent"
      : previewIndices.length === 1 && previewIndices[0] === 0
        ? "native"
        : "custom";

  const customReady = mode === "custom" && !!trackUrls && trackUrls.length > 0;
  const activeSet = useMemo(() => new Set(previewIndices), [previewIndices]);

  /* sync video native mute + volume AND synced <audio> tracks */
  const syncAudioElements = useCallback(
    (forceSeek = false) => {
      const v = videoRef.current;
      if (!v) return;
      const effectiveVol = userMuted ? 0 : volume;
      // Video plays its own native audio ONLY in "native" mode.
      v.muted = mode !== "native" || userMuted;
      v.volume = volume;

      const list = audioRefs.current;
      for (let i = 0; i < list.length; i++) {
        const a = list[i];
        if (!a) continue;
        const shouldPlay = customReady && activeSet.has(i);
        a.volume = effectiveVol;
        a.muted = !shouldPlay || userMuted;
        a.playbackRate = v.playbackRate || 1;
        if (shouldPlay) {
          if (forceSeek || Math.abs(a.currentTime - v.currentTime) > 0.12) {
            try {
              a.currentTime = v.currentTime;
            } catch {
              /* not loaded yet */
            }
          }
          if (!v.paused && !v.ended && a.paused) {
            void a.play().catch(() => {});
          } else if ((v.paused || v.ended) && !a.paused) {
            a.pause();
          }
        } else if (!a.paused) {
          a.pause();
        }
      }
    },
    [mode, customReady, activeSet, volume, userMuted],
  );

  useEffect(() => {
    syncAudioElements(true);
  }, [syncAudioElements]);

  /* auto-hide HUD while playing */
  const bumpHud = useCallback(() => {
    setShowHud(true);
    window.clearTimeout(hideTimer.current);
    if (playing) {
      hideTimer.current = window.setTimeout(() => setShowHud(false), 2200);
    }
  }, [playing]);

  useEffect(() => {
    if (!playing) {
      window.clearTimeout(hideTimer.current);
      setShowHud(true);
    } else {
      bumpHud();
    }
    return () => window.clearTimeout(hideTimer.current);
  }, [playing, bumpHud]);

  useEffect(() => {
    const onFs = () => setFullscreen(document.fullscreenElement === hostRef.current);
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  }, []);

  const togglePlay = () => {
    const v = videoRef.current;
    if (!v || replacing) return;
    if (v.paused || v.ended) void v.play().catch(() => {});
    else v.pause();
  };

  const seekTo = (secs: number) => {
    const v = videoRef.current;
    if (!v || !Number.isFinite(duration) || duration <= 0) return;
    const clamped = Math.max(0, Math.min(duration, secs));
    v.currentTime = clamped;
    setTime(clamped);
    syncAudioElements(true);
  };

  const toggleFullscreen = () => {
    const el = hostRef.current;
    if (!el) return;
    if (document.fullscreenElement === el) {
      void document.exitFullscreen().catch(() => {});
    } else {
      void el.requestFullscreen?.().catch(() => {});
    }
  };

  const progress = duration > 0 ? Math.min(100, Math.max(0, (time / duration) * 100)) : 0;
  const hudVisible = !playing || hovering || showHud;
  const mutedVisual = userMuted || mode === "silent" || volume === 0;

  return (
    <div
      ref={hostRef}
      onMouseMove={bumpHud}
      onMouseEnter={() => {
        setHovering(true);
        setShowHud(true);
      }}
      onMouseLeave={() => setHovering(false)}
      className="group relative size-full bg-black select-none"
    >
      <video
        ref={videoRef}
        src={src}
        poster={poster}
        preload="metadata"
        playsInline
        disablePictureInPicture
        onClick={togglePlay}
        onDoubleClick={toggleFullscreen}
        onLoadedMetadata={(e) => {
          const d = e.currentTarget.duration;
          if (Number.isFinite(d) && d > 0) setDuration(d);
          syncAudioElements(true);
        }}
        onPlay={() => {
          setPlaying(true);
          syncAudioElements(true);
        }}
        onPause={() => {
          setPlaying(false);
          syncAudioElements(false);
        }}
        onEnded={() => {
          setPlaying(false);
          syncAudioElements(false);
        }}
        onTimeUpdate={(e) => {
          setTime(e.currentTarget.currentTime);
          syncAudioElements(false);
        }}
        onSeeking={() => syncAudioElements(true)}
        onSeeked={() => syncAudioElements(true)}
        onWaiting={() => {
          for (const a of audioRefs.current) a?.pause();
        }}
        onPlaying={() => syncAudioElements(true)}
        onRateChange={() => syncAudioElements(false)}
        className="block size-full bg-black object-contain outline-none"
      />

      {/* Synced per-track audio elements (only mounted after the user switches away from native track 0) */}
      {trackUrls?.map((url, i) => (
        <audio
          key={`${url}-${i}`}
          ref={(el) => {
            audioRefs.current[i] = el;
          }}
          src={url}
          preload="auto"
          onCanPlay={() => syncAudioElements(true)}
        />
      ))}

      {/* Subtle status pill while preparing tracks or updating file */}
      {(preparingTracks || replacing) && (
        <div className="pointer-events-none absolute right-3 top-3 rounded-pill border border-white/[0.12] bg-black/70 px-2.5 py-1 text-[11px] text-fg-secondary backdrop-blur-md">
          {replacing ? "Updating tracks…" : "Loading audio tracks…"}
        </div>
      )}

      {/* Center play pill when paused */}
      {!playing && !replacing && (
        <button
          type="button"
          aria-label="Play"
          onClick={togglePlay}
          className="interactive absolute left-1/2 top-1/2 grid size-14 -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full border border-white/20 bg-black/55 text-white shadow-[0_12px_36px_rgba(0,0,0,0.6)] backdrop-blur-md hover:scale-105 hover:bg-black/75 focus-visible:ring-2 focus-visible:ring-white/60"
        >
          <PlayIcon className="ml-0.5 size-6" weight="fill" />
        </button>
      )}

      {/* Studio control bar */}
      <div
        className={cn(
          "absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/85 via-black/45 to-transparent px-3 pb-2.5 pt-8 transition-opacity duration-200",
          hudVisible ? "opacity-100" : "pointer-events-none opacity-0",
        )}
      >
        {/* Scrubber */}
        <div
          role="slider"
          tabIndex={0}
          aria-label="Seek"
          aria-valuemin={0}
          aria-valuemax={Math.round(duration)}
          aria-valuenow={Math.round(time)}
          className="group/bar relative mb-2 flex h-3.5 cursor-pointer items-center outline-none"
          onPointerDown={(e) => {
            const el = e.currentTarget;
            try {
              el.setPointerCapture(e.pointerId);
            } catch {
              /* noop */
            }
            const pick = (clientX: number) => {
              const r = el.getBoundingClientRect();
              const frac = Math.max(0, Math.min(1, (clientX - r.left) / Math.max(1, r.width)));
              seekTo(frac * duration);
            };
            pick(e.clientX);
            const move = (ev: PointerEvent) => pick(ev.clientX);
            const up = () => {
              window.removeEventListener("pointermove", move);
              window.removeEventListener("pointerup", up);
              window.removeEventListener("pointercancel", up);
            };
            window.addEventListener("pointermove", move);
            window.addEventListener("pointerup", up);
            window.addEventListener("pointercancel", up);
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowLeft") {
              e.preventDefault();
              e.stopPropagation();
              seekTo(time - 5);
            } else if (e.key === "ArrowRight") {
              e.preventDefault();
              e.stopPropagation();
              seekTo(time + 5);
            }
          }}
        >
          <div className="h-[4px] w-full overflow-hidden rounded-full bg-white/20 transition-[height] group-hover/bar:h-[5px]">
            <div className="h-full rounded-full bg-white" style={{ width: `${progress}%` }} />
          </div>
          <span
            aria-hidden
            className="pointer-events-none absolute top-1/2 size-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-white opacity-0 shadow-[0_0_8px_rgba(0,0,0,0.7)] transition-opacity group-hover/bar:opacity-100"
            style={{ left: `${progress}%` }}
          />
        </div>

        {/* Transport buttons */}
        <div className="flex items-center gap-2 text-white">
          <button
            type="button"
            aria-label={playing ? "Pause" : "Play"}
            onClick={togglePlay}
            className="interactive grid size-7 place-items-center rounded-[8px] text-white/90 outline-none hover:bg-white/15 hover:text-white focus-visible:ring-2 focus-visible:ring-white/50"
          >
            {playing ? <PauseIcon className="size-4" weight="fill" /> : <PlayIcon className="size-4" weight="fill" />}
          </button>

          <span className="font-mono text-[11px] tabular-nums text-white/85">
            {formatDuration(time * 1000)}
            <span className="text-white/45"> / {formatDuration(duration * 1000)}</span>
          </span>

          <span className="flex-1" />

          <button
            type="button"
            aria-label={mutedVisual ? "Unmute" : "Mute"}
            disabled={mode === "silent"}
            onClick={() => setUserMuted((m) => !m)}
            title={mode === "silent" ? "All audio tracks are disabled" : mutedVisual ? "Unmute" : "Mute"}
            className="interactive grid size-7 place-items-center rounded-[8px] text-white/85 outline-none hover:bg-white/15 hover:text-white focus-visible:ring-2 focus-visible:ring-white/50 disabled:opacity-40"
          >
            {mutedVisual ? <SpeakerSlashIcon className="size-4" /> : <SpeakerHighIcon className="size-4" />}
          </button>

          <input
            type="range"
            aria-label="Playback volume"
            min={0}
            max={1}
            step={0.02}
            disabled={mode === "silent"}
            value={mutedVisual ? 0 : volume}
            onChange={(e) => {
              const v = Number(e.target.value);
              setVolume(v);
              setUserMuted(v === 0);
            }}
            className="h-1 w-[68px] cursor-pointer accent-white opacity-85 hover:opacity-100 disabled:opacity-35"
          />

          <button
            type="button"
            aria-label={fullscreen ? "Exit fullscreen" : "Fullscreen"}
            onClick={toggleFullscreen}
            className="interactive grid size-7 place-items-center rounded-[8px] text-white/85 outline-none hover:bg-white/15 hover:text-white focus-visible:ring-2 focus-visible:ring-white/50"
          >
            {fullscreen ? <CornersInIcon className="size-4" /> : <CornersOutIcon className="size-4" />}
          </button>
        </div>
      </div>
    </div>
  );
}

function Arrow({ side, disabled, onClick }: { side: "left" | "right"; disabled: boolean; onClick: () => void }) {
  const Glyph = side === "left" ? CaretLeftIcon : CaretRightIcon;
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      aria-label={side === "left" ? "Previous" : "Next"}
      title={side === "left" ? "Previous (←)" : "Next (→)"}
      className={cn(
        "interactive absolute top-1/2 grid size-10 -translate-y-1/2 place-items-center rounded-full bg-black/55 text-white/85 outline-none ring-1 ring-white/15 hover:bg-black/80 hover:text-white focus-visible:ring-2 focus-visible:ring-white/60 disabled:pointer-events-none disabled:opacity-0",
        side === "left" ? "left-3" : "right-3",
      )}
    >
      <Glyph className="size-5" />
    </button>
  );
}
