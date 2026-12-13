import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ConfirmDialog, type ConfirmSpec } from "@/components/ConfirmDialog";
import { EmptyState } from "@/components/EmptyState";
import { Gallery, type Mods, type QuickAction } from "@/components/Gallery";
import { PrivacySetup } from "@/components/PrivacySetup";
import { LaunchIntro } from "@/components/LaunchIntro";
import { SelectionBar } from "@/components/SelectionBar";
import type { SectionId } from "@/components/Settings";
import { TitleBar } from "@/components/TitleBar";
import { Toasts, useToasts } from "@/components/Toasts";
import { Viewer, type ViewerAction, type ViewerTrackSelection } from "@/components/Viewer";
import { IS_TAURI, api, fileSrc, on, pickFolder } from "@/lib/api";
import { clipSourceName } from "@/lib/clipSource";
import { captureUsage, formatSeconds, inTab, nounFor, plural, savedText, type Tab } from "@/lib/format";
import { useLatest, usePresence } from "@/lib/hooks";
import { audioLevelsStore, recordingStore, replayStore, stillness } from "@/lib/store";
import type { AudioDevices, AudioExportFormat, Capture, ClipSource, Settings, SystemStatus } from "@/lib/types";

const SettingsPanel = lazy(() => import("@/components/Settings"));
const ClipSourcePicker = lazy(() => import("@/components/ClipSourcePicker"));

const NONE: ReadonlySet<string> = new Set();
type ViewerState = { id: string; step: number };

const TAB_NAME: Record<Tab, string> = { all: "All", image: "Screenshots", video: "Recordings", clip: "Clips" };
const TABS: Tab[] = ["all", "image", "video", "clip"];

/* Mock-only conveniences for screenshots: ?tab=video|clip, ?select=3, ?view=0, ?settings=audio */
const DEV = !IS_TAURI ? new URLSearchParams(location.search) : null;
/* The window may be opened straight onto a capture with ?focus=<id> (an event sent before the page has subscribed
   would be lost); focus-capture does the same for a window that is already open. */
const START_FOCUS = new URLSearchParams(location.search).get("focus");

export function App() {
  const [intro, setIntro] = useState(() =>
    !START_FOCUS && new URLSearchParams(location.search).has("intro") && !stillness()
  );
  const finishIntro = useCallback(() => setIntro(false), []);
  const [captures, setCaptures] = useState<Capture[] | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [status, setStatus] = useState<SystemStatus | null>(null);
  const [devices, setDevices] = useState<AudioDevices | null>(null);
  const [tab, setTabState] = useState<Tab>("all");
  const [selected, setSelected] = useState<ReadonlySet<string>>(NONE);
  const [viewer, setViewer] = useState<ViewerState | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SectionId | undefined>(undefined);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [confirm, setConfirm] = useState<ConfirmSpec | null>(null);
  const [fresh, setFresh] = useState<ReadonlySet<string>>(NONE);
  const [cascade, setCascade] = useState(false);
  const [busy, setBusy] = useState(false);
  const [footerH, setFooterH] = useState(0);
  const { toasts, push: toast, dismiss } = useToasts();
  const [update, setUpdate] = useState<string | null>(null);
  const checking = useRef<Promise<string | null> | null>(null);

  const scrollRef = useRef<HTMLDivElement>(null);
  const anchor = useRef<string | null>(null);
  const known = useRef<Set<string> | null>(null);
  const pendingFocus = useRef<string | null>(null);
  const settingsSeq = useRef(0);

  const all = useMemo(() => captures ?? [], [captures]);
  const visible = useMemo(() => (tab === "all" ? all : all.filter((c) => inTab(c, tab))), [all, tab]);
  const usage = useMemo(() => captures && captureUsage(captures), [captures]);
  const counts = useMemo(
    () => Object.fromEntries(TABS.map((t) => [t, usage?.[t].count ?? 0])) as Record<Tab, number>,
    [usage],
  );
  const byId = useMemo(() => new Map(all.map((c) => [c.id, c])), [all]);
  /* the section settings was last on: the gear opens it there again */
  const lastSection = useRef<SectionId | undefined>(undefined);

  /* the latest of everything, for handlers made once (keys, events, memoised tiles) */
  const live = useLatest({ all, visible, selected, settings, status, tab, viewer, confirm, settingsOpen, pickerOpen, byId });

  /* ── loading ──────────────────────────────────────────────────────────── */

  const refetch = useCallback(async () => {
    try {
      const list = await api.listCaptures();
      const before = known.current;
      known.current = new Set(list.map((c) => c.id));
      if (before) {
        const added = list.filter((c) => !before.has(c.id)).map((c) => c.id);
        if (added.length) setFresh(new Set(added));
        /* a new clip lands in the gallery; when that isn't in view (settings, the viewer, another tab), say so */
        const clip = list.find((c) => c.clip && !before.has(c.id));
        const s = live.current;
        if (clip && (s.settingsOpen || s.viewer || (s.tab !== "all" && s.tab !== "clip")))
          toast("ok", clip.durationMs ? `Saved a ${formatSeconds(clip.durationMs / 1000)} clip` : "Saved a clip");
      } else if (!stillness() && list.length) {
        setCascade(true);
      }
      setCaptures(list);
      setSelected((prev) => {
        if (!prev.size) return prev;
        const ids = known.current!;
        const next = new Set([...prev].filter((id) => ids.has(id)));
        return next.size === prev.size ? prev : next;
      });
      const want = pendingFocus.current;
      if (want && known.current.has(want)) {
        pendingFocus.current = null;
        openCapture(want, list);
      }
    } catch {
      setCaptures((prev) => prev ?? []);
    }
    // openCapture only touches setters and refs
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [toast]);

  const refetchSoon = useRef(0);
  const scheduleRefetch = useCallback(() => {
    window.clearTimeout(refetchSoon.current);
    refetchSoon.current = window.setTimeout(() => void refetch(), 60);
  }, [refetch]);

  /* a capture opened from outside (the toast after a snip): show it in the viewer */
  function openCapture(id: string, list: Capture[] | null) {
    const c = list?.find((x) => x.id === id);
    if (!c) {
      pendingFocus.current = id;
      void refetch();
      return;
    }
    if (!inTab(c, live.current.tab)) setTabState("all");
    setSettingsOpen(false);
    setPickerOpen(false);
    setConfirm(null);
    setSelected(NONE);
    setViewer({ id, step: 0 });
  }

  useEffect(() => {
    if (START_FOCUS) pendingFocus.current = START_FOCUS;
    void refetch();
    api.getSettings().then(setSettings, () => {});
    api.getRecordingState().then(recordingStore.set, () => {});
    api.getReplayState().then(replayStore.set, () => {});
    api.getStatus().then(setStatus, () => {});
    const offs = [
      on("captures-changed", () => scheduleRefetch()),
      on("recording-state", (s) => recordingStore.set(s)),
      on("replay-state", (s) => replayStore.set(s)),
      on("settings-changed", (s) => setSettings(s)),
      on("focus-capture", ({ id }) => {
        finishIntro();
        openCapture(id, live.current.all);
      }),
      on("audio-levels", (l) => audioLevelsStore.set(l)),
    ];
    return () => offs.forEach((off) => off());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const checkUpdate = useCallback(async (manual = false) => {
    try {
      checking.current ??= api.checkUpdate().finally(() => { checking.current = null; });
      const next = await checking.current;
      setUpdate(next);
      if (manual) toast("info", next ? `Snip ${next} is available` : "Snip is up to date");
    } catch {
      // Keep the last known update available for a retry.
    }
  }, [toast]);

  useEffect(() => {
    void checkUpdate();
    const timer = window.setInterval(() => void checkUpdate(), 30 * 60_000);
    return () => window.clearInterval(timer);
  }, [checkUpdate]);

  function askUpdate() {
    if (!update || busy || viewer) return;
    setConfirm({
      update: true,
      title: `Update to Snip ${update}?`,
      body: replayStore.get()?.running
        ? "Snip will download the update and restart. Save any replay you want to keep before updating."
        : "Snip will download the update from GitHub and restart. Your captures and settings will stay in place.",
      confirmLabel: "Update and restart",
      posters: [],
      run: async () => {
        try {
          await api.installUpdate(update);
          setUpdate(null);
        } catch {
          void checkUpdate();
        }
      },
    });
  }

  /* the opening cascade and a new capture's landing are one-offs */
  useEffect(() => {
    if (!cascade) return;
    const t = window.setTimeout(() => setCascade(false), 900);
    return () => window.clearTimeout(t);
  }, [cascade]);
  useEffect(() => {
    if (!fresh.size) return;
    const t = window.setTimeout(() => setFresh(NONE), 900);
    return () => window.clearTimeout(t);
  }, [fresh]);

  /* ── settings: optimistic, saved at once; the stored value wins ───────── */

  const changeSettings = useCallback(
    async (mutate: (draft: Settings) => void): Promise<Settings | null> => {
      const prev = live.current.settings;
      if (!prev) return null;
      const next = structuredClone(prev);
      mutate(next);
      setSettings(next);
      live.current.settings = next;
      const mine = ++settingsSeq.current;
      try {
        const stored = await api.setSettings(next);
        if (mine === settingsSeq.current) setSettings(stored);
        return stored;
      } catch {
        if (mine === settingsSeq.current) setSettings(prev);
        return null;
      }
    },
    [live],
  );

  useEffect(() => {
    if (!settingsOpen) return;
    api.getStatus().then(setStatus, () => {});
    api.listAudioDevices().then(setDevices, () => {});
  }, [settingsOpen]);

  /* ── selection ────────────────────────────────────────────────────────── */

  const toggle = useCallback((id: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const range = useCallback(
    (from: string, to: string) => {
      const ids = live.current.visible.map((c) => c.id);
      const a = ids.indexOf(from);
      const b = ids.indexOf(to);
      if (a < 0 || b < 0) return toggle(to);
      const [lo, hi] = a < b ? [a, b] : [b, a];
      setSelected((prev) => {
        const next = new Set(prev);
        for (let i = lo; i <= hi; i++) next.add(ids[i]);
        return next;
      });
    },
    [live, toggle],
  );

  const selectAll = useCallback(() => {
    const ids = live.current.visible.map((c) => c.id);
    if (ids.length) setSelected(new Set(ids));
  }, [live]);

  const clearSelection = useCallback(() => {
    setSelected(NONE);
    anchor.current = null;
  }, []);

  const setTab = useCallback((t: Tab) => {
    setTabState(t);
    setSelected(NONE);
    anchor.current = null;
    scrollRef.current?.scrollTo({ top: 0 });
  }, []);

  /* ── actions ──────────────────────────────────────────────────────────── */

  const copy = useCallback(
    async (c: Capture) => {
      try {
        await api.copyCapture(c.id);
        toast("copied", c.kind === "video" ? "Copied the video, ready to paste into a chat" : "Copied");
        return true;
      } catch {
        return false;
      }
    },
    [toast],
  );

  const save = useCallback(
    async (ids: string[], ask: boolean) => {
      const { byId: map, settings: s } = live.current;
      let folder: string | null = null;
      if (ask) {
        const first = map.get(ids[0]);
        const def = s ? (first?.kind === "video" ? s.folders.saveVideos : s.folders.saveImages) : undefined;
        try {
          folder = await pickFolder(def);
        } catch {
          return false;
        }
        if (!folder) return false;
      }
      setBusy(true);
      try {
        const paths = await api.saveCaptures(ids, folder);
        if (!paths.length) return false;
        toast("saved", savedText(paths));
        return true;
      } catch {
        return false;
      } finally {
        setBusy(false);
      }
    },
    [live, toast],
  );

  const removeLocally = (ids: string[]) => {
    const gone = new Set(ids);
    setCaptures((prev) => prev?.filter((c) => !gone.has(c.id)) ?? prev);
    setSelected((prev) => (prev.size ? new Set([...prev].filter((id) => !gone.has(id))) : prev));
  };

  const doDelete = async (ids: string[]) => {
    try {
      const n = await api.deleteCaptures(ids);
      if (!n) return false;
      if (n !== ids.length) void refetch();
      else removeLocally(ids);
      toast("deleted", n === 1 ? "Moved to the Recycle Bin" : `Moved ${n} to the Recycle Bin`);
      return true;
    } catch {
      return false;
    }
  };

  const postersOf = (items: Capture[]) =>
    items
      .filter((c) => c.thumb || c.kind === "image")
      .slice(0, 3)
      .map((c) => fileSrc(c.thumb ?? c.path));

  const askDelete = (ids: string[], after?: () => void) => {
    const items = ids.map((id) => live.current.byId.get(id)).filter((c): c is Capture => !!c);
    if (!items.length) return;
    const noun = nounFor(items);
    setConfirm({
      title: items.length === 1 ? `Delete this ${noun}?` : `Delete ${items.length} ${noun}s?`,
      body:
        items.length === 1
          ? "It goes to the Recycle Bin, so you can still get it back."
          : "They go to the Recycle Bin, so you can still get them back.",
      confirmLabel: "Move to Recycle Bin",
      posters: postersOf(items),
      run: async () => {
        if (await doDelete(ids)) after?.();
      },
    });
  };

  const askDeleteAll = () => {
    const t = live.current.tab;
    const items = live.current.all.filter((c) => inTab(c, t));
    if (!items.length) return;
    const noun = t === "image" ? "screenshot" : t === "video" ? "recording" : t === "clip" ? "clip" : "capture";
    setConfirm({
      title: items.length === 1 ? `Delete the one ${noun}?` : `Delete all ${items.length} ${noun}s?`,
      body:
        items.length === 1
          ? "It goes to the Recycle Bin, so you can still get it back."
          : `All ${items.length} go to the Recycle Bin, so you can still get them back.`,
      confirmLabel: items.length === 1 ? "Move to Recycle Bin" : "Move all to Recycle Bin",
      posters: postersOf(items),
      run: async () => {
        try {
          /* delete_all_captures goes by kind alone, and recordings and clips are both videos: those two tabs name the
             ones they hold */
          const n =
            t === "all" || t === "image"
              ? await api.deleteAllCaptures(t === "all" ? null : "image")
              : await api.deleteCaptures(items.map((c) => c.id));
          if (n !== items.length) void refetch();
          else removeLocally(items.map((c) => c.id));
          if (!n) return;
          toast("deleted", `Moved ${plural(n, noun)} to the Recycle Bin`);
        } catch {
          void refetch();
        }
      },
    });
  };

  const run = (p: Promise<unknown>) => p.catch(() => {});

  /* instant replay: the last clips.seconds, now; the clip itself arrives through captures-changed */
  const saveClip = useCallback(() => {
    void api.saveClip().catch(() => {});
  }, []);

  const selectClipSource = useCallback(
    async (next: ClipSource, meta?: { minimized?: boolean; label?: string }) => {
      const wasOff = live.current.settings?.clips.mode === "off";
      const stored = await changeSettings((s) => {
        s.clips.source = next;
      });
      if (!stored) return;
      setPickerOpen(false);
      const label = meta?.label ?? clipSourceName(next);
      if (wasOff) {
        toast("ok", "Selected " + label + " · replay stays off");
      } else if (stored.clips.mode === "games") {
        toast("ok", "Selected " + label + " · fullscreen only");
      } else if (next.kind === "auto") {
        toast("ok", "Clip source · Auto (full screen)");
      } else if (meta?.minimized) {
        toast("ok", `Pinned ${label} · starts when unminimized`);
      } else {
        toast("ok", `Now clipping ${label}`);
      }
    },
    [changeSettings, live, toast],
  );

  /** opens settings on a section, or where it was left */
  const openSettings = (section?: SectionId) => {
    if (section) lastSection.current = section;
    setSettingsSection(lastSection.current);
    setSettingsOpen(true);
  };

  /* ── the viewer ───────────────────────────────────────────────────────── */

  const closeViewer = useCallback(() => {
    const v = live.current.viewer;
    if (!v) return;
    /* Return keyboard focus to the visible tile after the gallery is interactive again. */
    const tile = scrollRef.current?.querySelector<HTMLElement>(`[data-tile="${CSS.escape(v.id)}"]`);
    tile?.scrollIntoView({ block: "nearest" });
    refocus.current = v.id;
    setViewer(null);
  }, [live]);

  const refocus = useRef<string | null>(null);
  useEffect(() => {
    if (viewer || !refocus.current) return;
    const id = refocus.current;
    refocus.current = null;
    scrollRef.current
      ?.querySelector<HTMLElement>(`[data-tile="${CSS.escape(id)}"] > button:not([role])`)
      ?.focus({ preventScroll: true });
  }, [viewer]);

  const viewerIndex = viewer ? visible.findIndex((c) => c.id === viewer.id) : -1;

  /* gone from under the viewer (deleted elsewhere): close it */
  useEffect(() => {
    if (viewer && captures && viewerIndex < 0) setViewer(null);
  }, [viewer, captures, viewerIndex]);

  const stepViewer = useCallback(
    (i: number, step: number) => {
      const items = live.current.visible;
      if (i < 0 || i >= items.length) return;
      setViewer({ id: items[i].id, step });
    },
    [live],
  );

  /** after deleting the one in the viewer: the next one, or the one before, or back to the gallery */
  const neighbourAfterDelete = (id: string) => {
    const items = live.current.visible;
    const i = items.findIndex((c) => c.id === id);
    const next = items[i + 1] ?? items[i - 1];
    return () => {
      if (next) setViewer({ id: next.id, step: items[i + 1] ? 1 : -1 });
      else closeViewer();
    };
  };

  const exportVideo = async (c: Capture, tracks: number[], ask: boolean): Promise<boolean> => {
    const s = live.current.settings;
    let folder: string | null = null;
    if (ask) {
      try {
        folder = await pickFolder(s?.folders.saveVideos);
      } catch {
        return false;
      }
      if (!folder) return false;
    }
    try {
      const path = await api.exportCaptureVideo(c.id, tracks, folder);
      toast("saved", savedText([path]));
      return true;
    } catch {
      return false;
    }
  };

  const exportAudio = async (c: Capture, tracks: number[], format: AudioExportFormat): Promise<boolean> => {
    const s = live.current.settings;
    let folder: string | null = null;
    try {
      folder = await pickFolder(s?.folders.saveVideos);
    } catch {
      return false;
    }
    if (!folder) return false;
    try {
      const paths = await api.exportCaptureAudio(c.id, tracks, format, folder);
      if (!paths.length) return false;
      toast("saved", savedText(paths));
      return true;
    } catch {
      return false;
    }
  };

  const onViewerAction = async (
    a: ViewerAction,
    c: Capture,
    sel?: ViewerTrackSelection,
  ): Promise<boolean | void> => {
    switch (a) {
      case "copy": {
        if (sel && !sel.all) {
          try {
            await api.copyCaptureWithTracks(c.id, sel.tracks);
            const names = sel.tracks.map((i) => c.audioTracks?.[i] ?? `Track ${i + 1}`);
            toast(
              "copied",
              names.length
                ? `Copied with ${names.join(" + ")}, ready to paste`
                : "Copied without audio, ready to paste",
            );
            return true;
          } catch {
            return false;
          }
        }
        return copy(c);
      }
      case "save":
        if (sel && !sel.all) return exportVideo(c, sel.tracks, false);
        return save([c.id], false);
      case "saveTo":
        if (sel && !sel.all) return exportVideo(c, sel.tracks, true);
        return save([c.id], true);
      case "exportVideo":
        return exportVideo(c, sel ? sel.tracks : (c.audioTracks ?? []).map((_, i) => i), false);
      case "exportVideoTo":
        return exportVideo(c, sel ? sel.tracks : (c.audioTracks ?? []).map((_, i) => i), true);
      case "exportAudioM4a":
        return exportAudio(c, sel ? sel.tracks : (c.audioTracks ?? []).map((_, i) => i), "m4a");
      case "exportAudioWav":
        return exportAudio(c, sel ? sel.tracks : (c.audioTracks ?? []).map((_, i) => i), "wav");
      case "applyTracks": {
        if (!sel || sel.all) return;
        const kept = sel.tracks.map((i) => c.audioTracks?.[i] ?? `Track ${i + 1}`);
        setConfirm({
          title: "Remove disabled tracks from this recording?",
          body: kept.length
            ? `This replaces the file so it keeps only ${kept.join(", ")}. Disabled tracks can't be brought back.`
            : "This replaces the file as a silent video with no audio tracks. Removed tracks can't be brought back.",
          confirmLabel: kept.length ? "Keep selected tracks" : "Remove all audio",
          posters: postersOf([c]),
          run: async () => {
            sel.beforeReplace?.();
            try {
              const updated = await api.applyCaptureTracks(c.id, sel.tracks);
              setCaptures((prev) => prev?.map((x) => (x.id === updated.id ? updated : x)) ?? prev);
              sel.afterReplace?.(updated);
              toast(
                "ok",
                kept.length ? `Updated recording to keep ${kept.join(", ")}` : "Removed all audio tracks",
              );
            } catch {
              sel.afterReplace?.();
            }
          },
        });
        return;
      }
      case "reveal":
        return void run(api.revealCapture(c.id));
      case "open":
        return void run(api.openCapture(c.id));
      case "delete": {
        const move = neighbourAfterDelete(c.id);
        if (await doDelete([c.id])) move();
        return;
      }
    }
  };

  /* ── tiles ────────────────────────────────────────────────────────────── */

  const onActivate = useCallback(
    (id: string, { ctrl, shift }: Mods) => {
      if (shift && anchor.current) return range(anchor.current, id);
      if (ctrl || live.current.selected.size > 0) {
        toggle(id);
        anchor.current = id;
        return;
      }
      setViewer({ id, step: 0 });
    },
    [live, range, toggle],
  );

  const onCheck = useCallback(
    (id: string, shift: boolean) => {
      if (shift && anchor.current) return range(anchor.current, id);
      toggle(id);
      anchor.current = id;
    },
    [range, toggle],
  );

  const quickRef = useLatest((action: QuickAction, id: string) => {
    const c = live.current.byId.get(id);
    if (!c) return;
    if (action === "copy") void copy(c);
    else if (action === "save") void save([id], false);
    else askDelete([id]);
  });
  const onQuick = useCallback((action: QuickAction, id: string) => quickRef.current(action, id), [quickRef]);

  const onSelectDay = useCallback((ids: string[], select: boolean) => {
    setSelected((prev) => {
      const next = new Set(prev);
      for (const id of ids) {
        if (select) next.add(id);
        else next.delete(id);
      }
      return next;
    });
  }, []);

  /* ── keys ─────────────────────────────────────────────────────────────── */

  const keysRef = useLatest((e: KeyboardEvent) => {
    const s = live.current;
    if (intro || s.confirm || document.querySelector("dialog[data-snip-modal][open]")) return;
    const target = e.target as HTMLElement | null;
    const typing = !!target?.closest("input, textarea, select, [contenteditable]");
    const ctrl = e.ctrlKey || e.metaKey;

    if (e.key === "Escape") {
      if (s.pickerOpen) {
        e.preventDefault();
        setPickerOpen(false);
      } else if (s.viewer) {
        e.preventDefault();
        closeViewer();
      } else if (s.settingsOpen) {
        e.preventDefault();
        setSettingsOpen(false);
      } else if (s.selected.size) {
        e.preventDefault();
        clearSelection();
      }
      return;
    }
    if (typing) return;
    if (s.pickerOpen) return;

    if (s.viewer) {
      const items = s.visible;
      const i = items.findIndex((c) => c.id === s.viewer!.id);
      const onVideo = target?.tagName === "VIDEO";
      if (e.key === "ArrowLeft" && !onVideo) {
        e.preventDefault();
        stepViewer(i - 1, -1);
      } else if (e.key === "ArrowRight" && !onVideo) {
        e.preventDefault();
        stepViewer(i + 1, 1);
      } else if (e.key === "Delete" && items[i]) {
        e.preventDefault();
        askDelete([items[i].id], neighbourAfterDelete(items[i].id));
      } else if (ctrl && e.key.toLowerCase() === "c" && items[i] && !window.getSelection()?.toString()) {
        e.preventDefault();
        const btn = document.querySelector<HTMLButtonElement>('[role="dialog"] [data-viewer-copy]');
        if (btn) btn.click();
        else void copy(items[i]);
      } else if (e.key === " " && !onVideo && target?.tagName !== "BUTTON") {
        /* Space plays and pauses a recording, as in any player */
        const v = document.querySelector<HTMLVideoElement>('[role="dialog"] video');
        if (v) {
          e.preventDefault();
          if (v.paused) void v.play().catch(() => {});
          else v.pause();
        }
      }
      return;
    }
    if (s.settingsOpen) return;

    if (ctrl && e.key.toLowerCase() === "a") {
      e.preventDefault();
      selectAll();
    } else if (e.key === "Delete" && s.selected.size) {
      e.preventDefault();
      askDelete([...s.selected]);
    } else if (ctrl && e.key.toLowerCase() === "c" && s.selected.size === 1) {
      const c = s.byId.get([...s.selected][0]);
      if (c) {
        e.preventDefault();
        void copy(c);
      }
    }
  });

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => keysRef.current(e);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [keysRef]);

  /* ── mock-only: start in a given state, for screenshots ───────────────── */

  const devDone = useRef(false);
  useEffect(() => {
    if (!DEV || devDone.current || !captures || !settings) return;
    devDone.current = true;
    const t = TABS.find((x) => x === DEV.get("tab")) ?? "all";
    const list = captures.filter((c) => inTab(c, t));
    setTabState(t);
    const sel = Number(DEV.get("select") ?? 0);
    if (sel > 0) setSelected(new Set(list.slice(0, sel).map((c) => c.id)));
    const v = DEV.get("view");
    if (v !== null && list[Number(v)]) setViewer({ id: list[Number(v)].id, step: 0 });
    const sec = DEV.get("settings");
    if (sec !== null) {
      setSettingsSection(sec as SectionId);
      setSettingsOpen(true);
    }
  }, [captures, settings]);

  /* ── layout ───────────────────────────────────────────────────────────── */

  const selecting = selected.size > 0;
  const barMounted = usePresence(selecting && !viewer, 170);
  const lastCount = useRef(0);
  if (selecting) lastCount.current = selected.size;
  const settingsMounted = usePresence(settingsOpen, 340);
  const pickerMounted = usePresence(pickerOpen, 340);

  const toastBottom = viewer ? footerH + 12 : settingsOpen || pickerOpen ? 24 : barMounted && selecting ? 92 : 20;

  return (
    <>
    {intro && <LaunchIntro onDone={finishIntro} />}
    <div
      inert={intro}
      className="app relative flex h-full flex-col overflow-hidden bg-bg text-fg"
      onContextMenu={(e) => {
        if (IS_TAURI && import.meta.env.PROD) e.preventDefault();
      }}
    >
      <TitleBar
        update={busy || viewer ? null : update}
        onUpdate={askUpdate}
        onCheckUpdate={() => void checkUpdate(true)}
        tab={tab}
        counts={counts}
        onTab={setTab}
        onNewSnip={() => void run(api.startSnip(null))}
        onRecord={(region) => void run(api.startRecording(region))}
        onStop={() => void run(api.stopRecording())}
        onMute={(m) => void run(api.setMicMuted(m))}
        onSaveClip={saveClip}
        clipSource={settings?.clips.source ?? { kind: "auto" }}
        onPickClipSource={() => setPickerOpen(true)}
        micEnabled={settings?.record.mic.enabled ?? false}
        recordHotkey={settings?.hotkeys.record.label ?? null}
        recordRegion={settings?.record.target === "region"}
        clipHotkey={settings?.hotkeys.clip.label ?? null}
        settingsOpen={settingsOpen}
        onToggleSettings={() => {
          if (settingsOpen) setSettingsOpen(false);
          else openSettings();
        }}
        onSelectAll={selectAll}
        onStorage={() => openSettings("storage")}
        folderLabel={
          tab === "video" ? "Open recordings folder" : tab === "clip" ? "Open clips folder" : "Open captures folder"
        }
        onOpenFolder={() => {
          const { tab: t, settings: s, status: st } = live.current;
          const dir = t === "video" ? s?.folders.recordings : t === "clip" ? s?.folders.clips : st?.capturesDir;
          if (dir) void run(api.openExternal(dir));
        }}
        onDeleteAll={askDeleteAll}
      />

      {/* behind the viewer, the settings or a question, the gallery is out of reach of the keyboard */}
      <main className="relative min-h-0 flex-1" inert={!!viewer || settingsOpen || pickerOpen || !!confirm}>
        {captures === null ? null : visible.length === 0 ? (
          <EmptyState
            tab={tab}
            settings={settings}
            onSnip={() => void run(api.startSnip(null))}
            onRecord={() => void run(api.startRecording(false))}
            onSaveClip={saveClip}
            onClipSettings={() => openSettings("clips")}
          />
        ) : (
          <div
            ref={scrollRef}
            className="scroll-quiet absolute inset-0 overflow-y-auto pl-5 pr-[9px] [scrollbar-gutter:stable]"
          >
            <Gallery
              items={visible}
              selected={selected}
              selecting={selecting}
              fresh={fresh}
              cascade={cascade}
              scrollRef={scrollRef}
              onActivate={onActivate}
              onCheck={onCheck}
              onQuick={onQuick}
              onSelectDay={onSelectDay}
            />
          </div>
        )}
      </main>

      {barMounted && (
        <SelectionBar
          count={selecting ? selected.size : lastCount.current}
          total={visible.length}
          leaving={!selecting || !!viewer}
          busy={busy}
          onSave={() => void save([...selected], false)}
          onSaveTo={() => void save([...selected], true)}
          onCopy={() => {
            const c = byId.get([...selected][0]);
            if (c) void copy(c);
          }}
          onDelete={() => askDelete([...selected])}
          onSelectAll={selectAll}
          onClear={clearSelection}
        />
      )}

      {viewer && viewerIndex >= 0 && (
        <Viewer
          items={visible}
          index={viewerIndex}
          step={viewer.step}
          backLabel={TAB_NAME[tab]}
          onIndex={stepViewer}
          onClose={closeViewer}
          onAction={onViewerAction}
          onEdited={(capture, message) => {
            known.current?.add(capture.id);
            setCaptures((prev) => [capture, ...(prev ?? []).filter((item) => item.id !== capture.id)]);
            openCapture(capture.id, [capture]);
            toast("ok", message);
          }}
          onFooterHeight={setFooterH}
        />
      )}

      {settingsMounted && settings && (
        <Suspense fallback={null}>
          <SettingsPanel
            state={settingsOpen ? "in" : "out"}
            settings={settings}
            status={status}
            devices={devices}
            captures={captures}
            usage={usage}
            onReviewStorage={(tab) => {
              setTab(tab);
              setSettingsOpen(false);
            }}
            onOpenCapture={(id) => openCapture(id, live.current.all)}
            onChange={changeSettings}
            onClose={() => setSettingsOpen(false)}
            onSaveClip={saveClip}
            onPickClipSource={() => setPickerOpen(true)}
            toast={toast}
            initialSection={settingsSection}
            onSection={(id) => (lastSection.current = id)}
          />
        </Suspense>
      )}

      {pickerMounted && settings && (
        <Suspense fallback={null}>
          <ClipSourcePicker
            state={pickerOpen ? "in" : "out"}
            clips={settings.clips}
            onClipSettings={() => {
              setPickerOpen(false);
              openSettings("clips");
            }}
            onSelect={(next, meta) => void selectClipSource(next, meta)}
            onModeChange={(m) => void changeSettings((s) => void (s.clips.mode = m))}
            onClose={() => setPickerOpen(false)}
          />
        </Suspense>
      )}

      {confirm && <ConfirmDialog spec={confirm} onDone={() => setConfirm(null)} />}

      {!intro && settings && !settings.general.privacySetupDone && (
        <PrivacySetup settings={settings} onDone={setSettings} />
      )}
      {!settings?.general.notificationsMuted && <Toasts toasts={toasts} bottom={toastBottom} onDismiss={dismiss} />}
    </div>
    </>
  );
}
