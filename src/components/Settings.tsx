import type { Icon } from "@phosphor-icons/react";
import {
  AppWindowIcon,
  ArrowCounterClockwiseIcon,
  ArrowSquareOutIcon,
  ClockCounterClockwiseIcon,
  DownloadSimpleIcon,
  FolderSimpleIcon,
  GaugeIcon,
  GearSixIcon,
  HardDrivesIcon,
  ImageSquareIcon,
  KeyboardIcon,
  MicrophoneIcon,
  MonitorIcon,
  ScribbleLoopIcon,
  SelectionIcon,
  SlidersHorizontalIcon,
  SparkleIcon,
  SpeakerHighIcon,
  VideoCameraIcon,
  WaveformIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";

import { IS_TAURI, api, on, pickFolder } from "@/lib/api";
import { clipSourceName, clipSourceSubtitle } from "@/lib/clipSource";
import { cn, formatBytes, formatSeconds, formatWhen, nounOf, plural, shortFolder, type CaptureTab, type StorageUsage } from "@/lib/format";
import { audioLevelsStore, recordingStore, replayStore, useStore, useStoreValue } from "@/lib/store";
import { trackPlan } from "@/lib/tracks";
import type {
  AudioDevice,
  AudioDevices,
  AudioPick,
  Capture,
  Codec,
  DefaultSnipStatus,
  Hotkey,
  HotkeyWhich,
  Quality,
  RecordTarget,
  ReplayMode,
  Resolution,
  Settings,
  SnipMode,
  SystemStatus,
} from "@/lib/types";
import type { ToastKind } from "./Toasts";
import { IconButton, KeyCaps, OrbButton, PillButton, Segmented, Select, Toggle } from "./ui";
import { WakeSlider } from "./WakeSlider";

export type SectionId =
  | "general"
  | "shortcuts"
  | "screenshots"
  | "recording"
  | "clips"
  | "audio"
  | "performance"
  | "storage";

const SECTIONS: { id: SectionId; label: string; icon: Icon; blurb: string }[] = [
  { id: "general", label: "General", icon: SlidersHorizontalIcon, blurb: "Startup and notifications" },
  { id: "shortcuts", label: "Shortcuts", icon: KeyboardIcon, blurb: "Press Change, then the new keys" },
  { id: "screenshots", label: "Screenshots", icon: ImageSquareIcon, blurb: "What happens after a snip" },
  { id: "recording", label: "Recording", icon: VideoCameraIcon, blurb: "Picture and controls for manual recordings" },
  { id: "clips", label: "Clips", icon: ClockCounterClockwiseIcon, blurb: "Instant replay, clip quality and length" },
  { id: "audio", label: "Audio", icon: SpeakerHighIcon, blurb: "Applies to recordings and clips" },
  { id: "performance", label: "Performance", icon: GaugeIcon, blurb: "For fullscreen games" },
  { id: "storage", label: "Storage", icon: HardDrivesIcon, blurb: "Where files go" },
];

const isSectionId = (v: string | null | undefined): v is SectionId => SECTIONS.some((s) => s.id === v);

const FPS = [24, 30, 60, 120, 144, 240];
const RESOLUTIONS: Resolution[] = ["480p", "720p", "1080p", "1440p", "2160p", "native"];
const QUALITIES: Quality[] = ["low", "medium", "high", "ultra"];
const QUALITY_NAME: Record<Quality, string> = { low: "Low", medium: "Medium", high: "High", ultra: "Ultra" };
/** approximate bitrate at 1080p60, Mbps */
const MBPS: Record<Quality, number> = { low: 7, medium: 11, high: 16, ultra: 24 };

const CLIP_SECONDS = [15, 30, 60, 120, 300];
const REPLAY_MODES: { value: ReplayMode; label: string; note: string }[] = [
  { value: "off", label: "Off", note: "Nothing is kept, so there is nothing to save." },
  {
    value: "games",
    label: "While gaming",
    note: "Only runs while a fullscreen game or app is in front, so it costs nothing otherwise.",
  },
  { value: "always", label: "Always", note: "Always runs, so any moment can be saved. Uses a little GPU all the time." },
];

const STORE_SNIPPING_TOOL = "ms-windows-store://pdp/?productid=9MZ95KL8MR0L";

const HOTKEY_NAME: Record<HotkeyWhich, string> = { snip: "Screenshot", record: "Record", clip: "Save clip" };
const HOTKEY_ORDER = Object.keys(HOTKEY_NAME) as HotkeyWhich[];

const MODIFIER_KEYS = new Set(["Control", "Shift", "Alt", "AltGraph", "Meta", "OS", "Super", "Hyper"]);
/** keys that make a shortcut on their own, as hook::works_alone: F1–F24, Pause, Print Screen, Scroll Lock, media */
const worksAlone = (vk: number) =>
  (vk >= 0x70 && vk <= 0x87) || vk === 0x13 || vk === 0x2c || vk === 0x91 || (vk >= 0xa6 && vk <= 0xb7);
/** a shortcut without Ctrl, Alt or Win on a key people type with would take that key from every app */
const takesTyping = (h: Hotkey) => !h.ctrl && !h.alt && !h.win && !worksAlone(h.vk);

type Change = (mutate: (draft: Settings) => void) => Promise<Settings | null>;

/** Settings: a sheet over the dimmed gallery, its sections down the side and one section's page at a time. Every
 * change is saved the moment it is made. ↑ ↓ move between sections, Esc closes. */
export default function SettingsPanel({
  state,
  settings,
  status,
  devices,
  captures,
  usage,
  onReviewStorage,
  onOpenCapture,
  onChange,
  onClose,
  onSaveClip,
  onPickClipSource,
  toast,
  initialSection: section,
  onSection,
}: {
  state: "in" | "out";
  settings: Settings;
  status: SystemStatus | null;
  devices: AudioDevices | null;
  captures: Capture[] | null;
  usage: StorageUsage | null;
  onReviewStorage: (tab: CaptureTab) => void;
  onOpenCapture: (id: string) => void;
  onChange: Change;
  onClose: () => void;
  onSaveClip: () => void;
  onPickClipSource: () => void;
  toast: (kind: ToastKind, text: string) => void;
  initialSection?: SectionId;
  /** the open section changed (so the next opening can come back to it) */
  onSection?: (id: SectionId) => void;
}) {
  const sheet = useRef<HTMLDivElement>(null);
  const tabs = useRef<HTMLDivElement>(null);
  const initialSection = isSectionId(section) ? section : undefined;
  const [active, setActive] = useState<SectionId>(initialSection ?? SECTIONS[0].id);
  const activeRef = useRef(active);
  activeRef.current = active;
  const [listening, setListening] = useState<HotkeyWhich | null>(null);
  const listeningRef = useRef<HotkeyWhich | null>(null);
  listeningRef.current = listening;
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const [defaultSnip, setDefaultSnip] = useState<DefaultSnipStatus | null>(null);
  const [defaultBusy, setDefaultBusy] = useState(false);

  const focusTab = (id: SectionId) =>
    tabs.current?.querySelector<HTMLElement>(`[data-section="${id}"]`)?.focus({ preventScroll: true });

  /* opening (also again while still on its way out, maybe on another section): the keyboard comes in on the open
     section's tab */
  useEffect(() => {
    if (state !== "in") return;
    const id = initialSection ?? activeRef.current;
    setActive(id);
    focusTab(id);
  }, [state, initialSection]);

  /* closed: the keyboard goes back to the gear it came from (unless it is busy somewhere else) */
  useEffect(() => {
    if (state !== "out") return;
    const a = document.activeElement;
    if (!a || a === document.body || sheet.current?.contains(a))
      document.querySelector<HTMLElement>("[data-settings-toggle]")?.focus({ preventScroll: true });
  }, [state]);

  /* live audio level meters run ONLY while the Audio settings page is open */
  useEffect(() => {
    if (state !== "in" || active !== "audio") return;
    void api.startAudioMonitor().catch(() => {});
    return () => {
      void api.stopAudioMonitor().catch(() => {});
      audioLevelsStore.set({ system: null, mic: null });
    };
  }, [state, active]);

  /* inspect Windows Snipping Tool replacement status while General is open (and after returning from Default Apps) */
  const refreshDefaultSnip = useCallback(() => {
    api.getDefaultSnipStatus().then(setDefaultSnip, () => {});
  }, []);
  useEffect(() => {
    if (state !== "in" || active !== "general") return;
    refreshDefaultSnip();
    const onFocus = () => refreshDefaultSnip();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [state, active, refreshDefaultSnip]);

  const setReplaceWindowsSnip = useCallback(
    async (enable: boolean) => {
      setDefaultBusy(true);
      try {
        const st = enable ? await api.applyDefaultSnip() : await api.restoreDefaultSnip();
        setDefaultSnip(st);
        toast(
          "ok",
          enable
            ? st.screenclipDefault && st.screensketchDefault
              ? "Snip now replaces Windows Snipping Tool"
              : "Shortcuts enabled. Choose Snip for snipping links in Windows Default Apps."
            : "Restored Windows Snipping Tool defaults",
        );
      } catch {
        refreshDefaultSnip();
      } finally {
        setDefaultBusy(false);
      }
    },
    [toast, refreshDefaultSnip],
  );

  const removeWindowsSnippingTool = useCallback(async () => {
    setDefaultBusy(true);
    try {
      const st = await api.removeWindowsSnippingTool();
      setDefaultSnip(st);
      toast("ok", "Removed Windows Snipping Tool");
    } catch {
      refreshDefaultSnip();
    } finally {
      setDefaultBusy(false);
    }
  }, [toast, refreshDefaultSnip]);

  /** saves a new shortcut; when it was another action's, the backend swaps them and the toast says so */
  const applyHotkey = useCallback(
    async (which: HotkeyWhich, hk: Hotkey) => {
      const before = settingsRef.current.hotkeys;
      const stored = await onChange((s) => {
        s.hotkeys[which] = hk;
      });
      if (!stored) return;
      const moved = HOTKEY_ORDER.find((w) => w !== which && stored.hotkeys[w].label !== before[w].label);
      toast(
        "ok",
        `${HOTKEY_NAME[which]} shortcut is now ${stored.hotkeys[which].label}` +
          (moved ? ` · ${HOTKEY_NAME[moved]} moved to ${stored.hotkeys[moved].label}` : ""),
      );
    },
    [onChange, toast],
  );

  /* a new shortcut: Snip's keyboard hook takes the next keys pressed in this window, the answer comes back as an
     event */
  useEffect(() => {
    if (!listening) return;
    const which = listening;
    const off = on("hotkey-captured", (p) => {
      if (p.which !== listeningRef.current) return;
      if (p.rejected) return; // Keep listening for a valid shortcut.
      setListening(null);
      if (p.hotkey) void applyHotkey(p.which, p.hotkey);
    });
    /* The hook takes the keys before this page sees them, so a key that still reaches the page means the hook missed
       it (Windows drops a hook that once answered too slowly; Snip puts it back within a minute): take the shortcut
       from the page then. In a plain browser the page only sees Esc here (the mock "presses" its own keys). */
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (MODIFIER_KEYS.has(e.key)) return;
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey) {
        void api.cancelHotkeyCapture().catch(() => {});
        setListening(null);
        return;
      }
      if (!IS_TAURI || !e.keyCode || e.repeat) return;
      const hk: Hotkey = { ctrl: e.ctrlKey, alt: e.altKey, shift: e.shiftKey, win: e.metaKey, vk: e.keyCode, label: "" };
      if (takesTyping(hk)) return;
      void api.cancelHotkeyCapture().catch(() => {});
      setListening(null);
      void applyHotkey(which, hk);
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      off();
      window.removeEventListener("keydown", onKey, true);
    };
  }, [listening, applyHotkey]);

  /* closing the panel mid-listen gives the keyboard back */
  useEffect(
    () => () => {
      if (listeningRef.current) void api.cancelHotkeyCapture().catch(() => {});
    },
    [],
  );
  useEffect(() => {
    if (state === "out" && listeningRef.current) {
      void api.cancelHotkeyCapture().catch(() => {});
      setListening(null);
    }
  }, [state]);

  const listen = async (which: HotkeyWhich) => {
    if (listening) await api.cancelHotkeyCapture().catch(() => {});
    setListening(which);
    try {
      await api.captureHotkey(which);
    } catch {
      setListening(null);
    }
  };
  const stopListening = () => {
    setListening(null);
    void api.cancelHotkeyCapture().catch(() => {});
  };

  /** opens a section; the keyboard goes to its tab (a link inside the old page is about to disappear) */
  const go = (id: SectionId) => {
    if (id === active) return;
    if (listeningRef.current) stopListening();
    setActive(id);
    onSection?.(id);
    focusTab(id);
  };

  /* the sections are a vertical tab list: ↑ ↓ Home End move along it and open what they land on */
  const onTabKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const i = SECTIONS.findIndex((s) => s.id === active);
    const n = SECTIONS.length;
    const j =
      e.key === "ArrowDown" || e.key === "ArrowRight"
        ? (i + 1) % n
        : e.key === "ArrowUp" || e.key === "ArrowLeft"
          ? (i - 1 + n) % n
          : e.key === "Home"
            ? 0
            : e.key === "End"
              ? n - 1
              : -1;
    if (j < 0) return;
    e.preventDefault();
    go(SECTIONS[j].id);
  };

  const folder = useCallback(
    async (current: string, set: (s: Settings, path: string) => void) => {
      try {
        const path = await pickFolder(current);
        if (path) await onChange((s) => set(s, path));
      } catch {
        return;
      }
    },
    [onChange],
  );

  const sec = SECTIONS.find((s) => s.id === active) ?? SECTIONS[0];
  const r = settings.record;
  const plan = trackPlan(settings);
  const clipLen = formatSeconds(settings.clips.seconds);
  const mode = REPLAY_MODES.find((m) => m.value === settings.clips.mode) ?? REPLAY_MODES[1];

  const hotkeyRow = (which: HotkeyWhich, label: string, hint: ReactNode, dimmed = false) => (
    <HotkeyRow
      label={label}
      hint={hint}
      keys={settings.hotkeys[which].label}
      listening={listening === which}
      dimmed={dimmed}
      onChange={() => void listen(which)}
      onCancel={stopListening}
    />
  );

  const clipKeyHint =
    settings.clips.mode === "off" ? (
      <>
        Disabled while instant replay is off · <LinkButton onClick={() => go("clips")}>Turn it on</LinkButton>
      </>
    ) : (
      `Saves the last ${clipLen} of instant replay`
    );

  let page: ReactNode;
  switch (active) {
    case "general": {
      const replaceOn = settings.general.replaceWindowsSnip;
      const snipAppInstalled = defaultSnip?.snippingToolInstalled ?? null;
      page = (
        <>
          <Group>
            <Row label="Start with Windows" hint="Snip waits in the tray, ready for the shortcuts">
              <Toggle
                label="Start with Windows"
                checked={settings.general.startWithWindows}
                onChange={(v) => void onChange((s) => void (s.general.startWithWindows = v))}
              />
            </Row>
          </Group>
          <Group>
            <Row label="Show notifications" hint="Capture previews and save confirmations">
              <Toggle
                label="Show notifications"
                checked={!settings.general.notificationsMuted}
                onChange={(v) => void onChange((s) => void (s.general.notificationsMuted = !v))}
              />
            </Row>
          </Group>
          <Group title="Windows Snipping Tool">
            <Row
              label="Replace Windows Snipping Tool"
              hint="Use Snip for Win + Shift + S, Win + Shift + R and Print Screen. Turn this off to restore Windows defaults."
            >
              <Toggle
                label="Replace Windows Snipping Tool"
                checked={replaceOn}
                disabled={defaultBusy}
                onChange={(v) => void setReplaceWindowsSnip(v)}
              />
            </Row>
            {replaceOn && defaultSnip && !defaultSnip.applied && (
              <Row
                label="Windows shortcuts"
                hint="Reconnect Snip to your screenshot and recording shortcuts."
              >
                <PillButton
                  size="xs"
                  variant="ghost"
                  disabled={defaultBusy}
                  onClick={() => void setReplaceWindowsSnip(true)}
                >
                  Reconnect
                </PillButton>
              </Row>
            )}
            <div className="px-3.5 py-2">
              <StatusLine
                label="Windows Snipping Tool app"
                value={snipAppInstalled === null ? "…" : snipAppInstalled ? "Installed" : "Removed"}
                tone={snipAppInstalled === null ? "muted" : snipAppInstalled ? "muted" : "ok"}
                action={
                  snipAppInstalled === true ? (
                    <PillButton
                      size="xs"
                      variant="ghost"
                      disabled={defaultBusy}
                      onClick={() => void removeWindowsSnippingTool()}
                    >
                      Remove
                    </PillButton>
                  ) : snipAppInstalled === false ? (
                    <LinkButton
                      onClick={() =>
                        void api.openExternal(STORE_SNIPPING_TOOL).catch(() => {})
                      }
                    >
                      Store
                    </LinkButton>
                  ) : undefined
                }
              />
            </div>
            {replaceOn && defaultSnip && (!defaultSnip.screenclipDefault || !defaultSnip.screensketchDefault) && (
              <Row label="Windows snipping links" hint="Choose Snip in Windows Default Apps to open snipping links.">
                <PillButton size="xs" variant="ghost" disabled={defaultBusy}
                  onClick={() => void api.openDefaultApps().catch(() => {})}>
                  Default Apps
                </PillButton>
              </Row>
            )}
          </Group>
          <Group title="About">
            <div className="px-3.5 py-2">
              <StatusLine label="Version" value={status ? `v${status.version}` : "…"} tone="muted" plain />
            </div>
            <UninstallSnip disabled={defaultBusy} />
          </Group>
        </>
      );
      break;
    }

    case "shortcuts":
      page = (
        <Group>
          {hotkeyRow("snip", "Screenshot", settings.general.replaceWindowsSnip ? "Opens the snip overlay" : "Windows keeps Win + Shift + S and R. Choose a different shortcut here.")}
          {hotkeyRow("record", "Record", "Starts a recording, or stops the one running")}
          {hotkeyRow("clip", "Save clip", clipKeyHint, settings.clips.mode === "off")}
          <Row label="Print Screen key opens Snip" hint={settings.general.replaceWindowsSnip ? "PrtScn starts a snip too" : "Enable Windows replacement in General first"}>
            <Toggle
              label="Print Screen key opens Snip"
              disabled={!settings.general.replaceWindowsSnip}
              checked={settings.general.replaceWindowsSnip && settings.hotkeys.printScreen}
              onChange={(v) => void onChange((s) => void (s.hotkeys.printScreen = v))}
            />
          </Row>
        </Group>
      );
      break;

    case "screenshots":
      page = (
        <Group>
          <Row label="Copy to clipboard" hint="Every snip is ready to paste">
            <Toggle
              label="Copy to clipboard"
              checked={settings.capture.copyToClipboard}
              onChange={(v) => void onChange((s) => void (s.capture.copyToClipboard = v))}
            />
          </Row>
          <Row label="Show a card after a snip" hint="The little preview in the corner, to copy, save or open it">
            <Toggle
              label="Show a card after a snip"
              checked={settings.capture.showToast}
              onChange={(v) => void onChange((s) => void (s.capture.showToast = v))}
            />
          </Row>
          <Stack label="Start a snip in">
            <Segmented<SnipMode>
              label="Start a snip in"
              value={settings.capture.defaultMode}
              onChange={(v) => void onChange((s) => void (s.capture.defaultMode = v))}
              options={[
                { value: "rect", label: "Rectangle", icon: SelectionIcon },
                { value: "window", label: "Window", icon: AppWindowIcon },
                { value: "full", label: "Full screen", icon: MonitorIcon },
                { value: "free", label: "Freeform", icon: ScribbleLoopIcon },
              ]}
            />
          </Stack>
        </Group>
      );
      break;

    case "recording":
      page = (
        <>
          <PictureControls section="record" settings={settings} onChange={onChange} />
          <Group title="Recordings">
            <Stack label="The record shortcut records" aside={<KeyCaps label={settings.hotkeys.record.label} size="sm" />}>
              <Segmented<RecordTarget>
                label="The record shortcut records"
                value={r.target}
                onChange={(v) => void onChange((s) => void (s.record.target = v))}
                options={[
                  { value: "monitor", label: "Whole screen", icon: MonitorIcon, title: "The screen under the mouse, at once" },
                  { value: "region", label: "Pick an area", icon: SelectionIcon },
                ]}
              />
            </Stack>
            <Row
              label="Show recording controls"
              hint={`A small timer and Stop while recording. Never in the video.${
                settings.performance.gameMode ? " Hidden over fullscreen games (Game mode)." : ""
              }`}
            >
              <Toggle
                label="Show recording controls"
                checked={r.showControls}
                onChange={(v) => void onChange((s) => void (s.record.showControls = v))}
              />
            </Row>
          </Group>
        </>
      );
      break;

    case "clips": {
      const src = settings.clips.source;
      const SrcIcon = src.kind === "window" ? AppWindowIcon : src.kind === "display" ? MonitorIcon : SparkleIcon;
      page = (
        <>
          <ReplayCard mode={settings.clips.mode} hotkey={settings.hotkeys.clip.label} onSave={onSaveClip} />
          <Group>
            <div className="flex items-center gap-3 px-3.5 py-3">
              <span
                aria-hidden
                className={cn(
                  "grid size-9 shrink-0 place-items-center rounded-[10px]",
                  src.kind === "window"
                    ? "bg-[#6d7cff]/15 text-[#9eb4ff]"
                    : "bg-white/[0.06] text-fg-secondary",
                )}
              >
                <SrcIcon className="size-4" weight={src.kind === "auto" ? "fill" : "bold"} />
              </span>
              <div className="min-w-0 flex-1">
                <p className="truncate text-[13px] font-medium text-fg">
                  Clip source · <span className="text-fg-secondary">{clipSourceName(src)}</span>
                </p>
                <p className="mt-0.5 truncate text-[11.5px] leading-snug text-fg-muted">{clipSourceSubtitle(src)}</p>
              </div>
              {src.kind !== "auto" && (
                <PillButton
                  size="xs"
                  variant="quiet"
                  onClick={() => void onChange((s) => void (s.clips.source = { kind: "auto" }))}
                >
                  Auto
                </PillButton>
              )}
              <PillButton size="xs" variant="ghost" onClick={onPickClipSource}>
                Choose…
              </PillButton>
            </div>
            <Stack label="Instant replay" hint={mode.note}>
              <Segmented<ReplayMode>
                label="Instant replay"
                value={settings.clips.mode}
                onChange={(v) => void onChange((s) => void (s.clips.mode = v))}
                options={REPLAY_MODES.map((m) => ({ value: m.value, label: m.label, title: m.note }))}
              />
            </Stack>
          </Group>
          <PictureControls section="clips" settings={settings} onChange={onChange} />
          <p className="-mt-3 px-1 text-[12px] leading-relaxed text-fg-muted">
            Changing picture settings restarts the replay buffer. Higher settings use more GPU and disk space.
          </p>
          <Group title="Saving clips">
            <Stack label="Clip length">
              <Segmented<number>
                label="Clip length"
                value={settings.clips.seconds}
                onChange={(v) => void onChange((s) => void (s.clips.seconds = v))}
                options={CLIP_SECONDS.map((v) => ({ value: v, label: formatSeconds(v) }))}
              />
            </Stack>
            {hotkeyRow(
              "clip",
              "Save clip",
              settings.clips.mode === "off" ? "Disabled while instant replay is off" : `Saves the last ${clipLen}`,
              settings.clips.mode === "off",
            )}
            <Row label="Play a sound when a clip is saved" hint="You hear it inside fullscreen games">
              <Toggle
                label="Play a sound when a clip is saved"
                checked={settings.clips.sound}
                onChange={(v) => void onChange((s) => void (s.clips.sound = v))}
              />
            </Row>
          </Group>
          <p className="-mt-1 px-1 text-[12px] leading-relaxed text-fg-muted">
            Clips use your{" "}
            <LinkButton onClick={() => go("audio")}>Audio</LinkButton> settings. New clips go to{" "}
            <LinkButton onClick={() => go("storage")}>{shortFolder(settings.folders.clips)}</LinkButton>.
          </p>
        </>
      );
      break;
    }

    case "audio":
      page = (
        <Group>
          <DeviceRow
            source="system"
            label="PC audio"
            hint="What you hear: games, calls, videos"
            pick={r.systemAudio}
            devices={devices?.outputs ?? null}
            onEdit={(mutate) => void onChange((s) => mutate(s.record.systemAudio))}
          />
          <DeviceRow
            source="mic"
            label="Microphone"
            hint="Your voice"
            pick={r.mic}
            devices={devices?.inputs ?? null}
            onEdit={(mutate) => void onChange((s) => mutate(s.record.mic))}
          />
          <div className="px-3.5 py-3">
            <p className="text-[13px] text-fg">Separate tracks</p>
            <p className="mt-0.5 text-[11.5px] leading-snug text-fg-muted">
              Each source is recorded as its own track, PC audio and Mic, so one can be turned down later without the
              other.
            </p>
            <div className="mt-3 flex items-center gap-3">
              <div className="min-w-0 flex-1">
                <p className="text-[12.5px] text-fg-secondary">Also add a combined track</p>
                <p className="text-[11.5px] text-fg-muted">Plays right in any player</p>
              </div>
              <Toggle
                label="Also add a combined track"
                checked={r.mixedTrack}
                onChange={(v) => void onChange((s) => void (s.record.mixedTrack = v))}
              />
            </div>
            <ol aria-label="Tracks in a new recording or clip" className="mt-3 grid gap-1">
              {plan.length === 0 ? (
                <li className="flex h-8 items-center rounded-[10px] bg-white/[0.03] px-2.5 text-[12px] text-fg-muted">
                  No audio: both sources are off
                </li>
              ) : (
                plan.map((t, i) => (
                  <li
                    key={t}
                    className="view-in flex h-8 items-center gap-2.5 rounded-[10px] border border-white/[0.05] bg-white/[0.03] px-2.5"
                  >
                    <span className="w-[54px] shrink-0 font-mono text-[10.5px] text-fg-muted">Track {i + 1}</span>
                    <TrackIcon name={t} />
                    <span className="text-[12px] text-fg-secondary">{t}</span>
                    {t === "PC + Mic" && <span className="ml-auto text-[11px] text-fg-muted">plays everywhere</span>}
                  </li>
                ))
              )}
            </ol>
            {r.mixedTrack && !(r.systemAudio.enabled && r.mic.enabled) && plan.length > 0 && (
              <p className="mt-2 text-[11px] text-fg-muted">The combined track is added when both sources are on.</p>
            )}
          </div>
        </Group>
      );
      break;

    case "performance":
      page = (
        <Group>
          <Row
            label="Game mode"
            hint="Over fullscreen games, Snip hides its recording bar and pop-ups: drawing over a game makes Windows add lag. A short sound confirms instead."
          >
            <Toggle
              label="Game mode"
              checked={settings.performance.gameMode}
              onChange={(v) => void onChange((s) => void (s.performance.gameMode = v))}
            />
          </Row>
          <Row
            label="Smooth recordings in heavy games"
            hint="Snip's small GPU work goes before the game's, so recordings stay smooth when a game uses all of the GPU."
          >
            <Toggle
              label="Smooth recordings in heavy games"
              checked={settings.performance.gpuPriority}
              onChange={(v) => void onChange((s) => void (s.performance.gpuPriority = v))}
            />
          </Row>
        </Group>
      );
      break;

    case "storage":
      page = (
        <>
          <StorageUsagePanel captures={captures} usage={usage} onReview={onReviewStorage} onOpen={onOpenCapture} />
          <Group title="New files">
            <FolderRow
              label="Recordings"
              hint="New recordings are written here"
              path={settings.folders.recordings}
              onPick={() => void folder(settings.folders.recordings, (s, p) => void (s.folders.recordings = p))}
              onOpen={() => void api.openExternal(settings.folders.recordings)}
            />
            <FolderRow
              label="Clips"
              hint="New clips are written here"
              path={settings.folders.clips}
              onPick={() => void folder(settings.folders.clips, (s, p) => void (s.folders.clips = p))}
              onOpen={() => void api.openExternal(settings.folders.clips)}
            />
            <FolderRow
              label="Recent screenshots"
              hint="Where the screenshots in the gallery live"
              path={status?.capturesDir ?? "…"}
              onOpen={() => status && void api.openExternal(status.capturesDir)}
            />
          </Group>
          <Group title="Save">
            <FolderRow
              label="Save screenshots to"
              hint="Where Save puts screenshots. Save to… asks each time."
              path={settings.folders.saveImages}
              onPick={() => void folder(settings.folders.saveImages, (s, p) => void (s.folders.saveImages = p))}
              onOpen={() => void api.openExternal(settings.folders.saveImages)}
            />
            <FolderRow
              label="Save recordings and clips to"
              hint="Where Save puts videos"
              path={settings.folders.saveVideos}
              onPick={() => void folder(settings.folders.saveVideos, (s, p) => void (s.folders.saveVideos = p))}
              onOpen={() => void api.openExternal(settings.folders.saveVideos)}
            />
          </Group>
        </>
      );
      break;
  }

  return (
    <>
      <div
        aria-hidden
        data-state={state}
        onClick={onClose}
        className="scrim absolute inset-x-0 bottom-0 top-[var(--bar-h)] z-40 bg-black/55"
      />
      <div className="pointer-events-none absolute inset-x-2 bottom-2 top-[calc(var(--bar-h)+8px)] z-50 flex items-center justify-center">
        <div
          ref={sheet}
          role="dialog"
          aria-label="Settings"
          data-state={state}
          inert={state === "out"}
          className="settings-sheet pointer-events-auto relative flex h-full max-h-[680px] w-full max-w-[880px] overflow-hidden rounded-[20px] bg-sunk-2/95 shadow-[0_24px_80px_rgba(0,0,0,0.85)] backdrop-blur-xl"
        >
          <span aria-hidden className="stroke-lit pointer-events-none absolute! inset-0 z-10 rounded-[inherit]" />

          {/* the sections; icons alone when the window is very narrow */}
          <div className="flex w-[204px] shrink-0 flex-col border-r border-white/[0.06] bg-white/[0.02] max-[860px]:w-[178px] max-[600px]:w-[60px]">
            <div className="flex h-16 shrink-0 items-center gap-2.5 px-4 max-[600px]:justify-center max-[600px]:px-0 [@media(max-height:560px)]:h-14">
              <span className="grid size-8 shrink-0 place-items-center rounded-[10px] bg-white/[0.06] text-fg-secondary">
                <GearSixIcon className="size-[17px]" />
              </span>
              <div className="min-w-0 max-[600px]:hidden">
                <h2 className="text-[14px] font-semibold leading-tight text-fg">Settings</h2>
                <p className="truncate text-[11px] text-fg-muted">Changes save at once</p>
              </div>
            </div>
            <div
              ref={tabs}
              role="tablist"
              aria-label="Settings sections"
              aria-orientation="vertical"
              onKeyDown={onTabKey}
              className="scroll-quiet flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto px-2.5 pb-3 max-[600px]:px-2"
            >
              {SECTIONS.map((s) => {
                const on = s.id === active;
                const Glyph = s.icon;
                return (
                  <button
                    key={s.id}
                    type="button"
                    role="tab"
                    id={`settings-tab-${s.id}`}
                    data-section={s.id}
                    aria-selected={on}
                    aria-controls="settings-page"
                    tabIndex={on ? 0 : -1}
                    title={s.label}
                    onClick={() => go(s.id)}
                    className={cn(
                      "interactive relative flex h-9 shrink-0 items-center gap-2.5 rounded-[10px] px-2.5 text-[12.5px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-white/30 max-[600px]:justify-center max-[600px]:px-0 [@media(max-height:560px)]:h-8",
                      on
                        ? "bg-white/[0.1] text-fg shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]"
                        : "text-fg-muted hover:bg-white/[0.05] hover:text-fg-secondary",
                    )}
                  >
                    <Glyph className="size-4 shrink-0" weight={on ? "fill" : "regular"} />
                    <span className="min-w-0 flex-1 truncate text-left max-[600px]:sr-only">{s.label}</span>
                    {s.id === "clips" && <ReplayDot />}
                  </button>
                );
              })}
            </div>
          </div>

          {/* the open section */}
          <div className="flex min-w-0 flex-1 flex-col">
            <div className="flex h-16 shrink-0 items-center gap-3 border-b border-white/[0.06] pl-7 pr-3 max-[860px]:pl-5 [@media(max-height:560px)]:h-14">
              <div className="min-w-0 flex-1">
                <h3 className="truncate text-[15px] font-semibold leading-tight text-fg">{sec.label}</h3>
                <p className="truncate text-[11.5px] text-fg-muted">{sec.blurb}</p>
              </div>
              <IconButton label="Close settings" title="Close (Esc)" onClick={onClose}>
                <XIcon className="size-4" />
              </IconButton>
            </div>
            <div
              key={active}
              id="settings-page"
              role="tabpanel"
              aria-labelledby={`settings-tab-${active}`}
              className="scroll-quiet min-h-0 flex-1 overflow-y-auto px-7 py-6 [scrollbar-gutter:stable] max-[860px]:px-5 max-[860px]:py-5"
            >
              <div className="view-in flex max-w-[640px] flex-col gap-6">{page}</div>
            </div>
          </div>
        </div>
      </div>
    </>
  );
}

/* ── instant replay, live ───────────────────────────────────────────────── */

/** What instant replay is doing right now (the replay-state event), and a button to save a clip of it. */
function ReplayCard({ mode, hotkey, onSave }: { mode: ReplayMode; hotkey: string; onSave: () => void }) {
  const r = useStore(replayStore);
  const running = !!r?.running;
  const saving = !!r?.saving;
  const total = Math.max(1000, (r?.seconds ?? 30) * 1000);
  const held = Math.min(total, Math.max(0, r?.bufferedMs ?? 0));
  const full = held >= total;

  /* no report from the backend (yet): say only what the settings say */
  const waiting = !running && mode !== "off" && !!r?.waiting;
  const title =
    mode === "off" && !running
      ? "Instant replay is off"
      : !r
        ? "Instant replay"
        : running
          ? saving
            ? "Saving a clip…"
            : r.frozen ? "Replay paused" : "Instant replay is on"
          : waiting
            ? r.waiting!
            : mode === "games"
              ? "Waiting for a game"
              : "Not running";
  const sub =
    mode === "off" && !running
      ? "Pick While gaming or Always below"
      : !r
        ? "Checking replay status…"
        : running
          ? r.frozen ? "Last clip available for up to 90 seconds" : (r.monitor ?? "Recording the screen")
          : waiting
            ? "Restore the selected source or pick a new one"
            : mode === "games"
              ? "Starts by itself when a fullscreen game or app is in front"
              : "Instant replay isn't running right now";

  return (
    <section
      aria-label="Instant replay now"
      className={cn(
        "relative rounded-[16px] p-3.5",
        running ? "stroke-aurora bg-white/[0.035]" : "border border-white/[0.06] bg-white/[0.025]",
      )}
    >
      <div className="flex items-center gap-3">
        <span
          aria-hidden
          className={cn(
            "grid size-9 shrink-0 place-items-center rounded-[11px]",
            running
              ? "bg-orb-tilt shadow-[0_0_22px_-6px_rgba(106,142,254,0.8),inset_0_1px_0_rgba(255,255,255,0.18)]"
              : "bg-white/[0.06]",
          )}
        >
          <ClockCounterClockwiseIcon className={cn("size-[18px]", running ? "text-white" : "text-fg-muted")} weight="bold" />
        </span>
        <div role="status" className="min-w-0 flex-1">
          <p className="truncate text-[13px] font-medium text-fg">{title}</p>
          <p className="truncate text-[11.5px] text-fg-muted">{sub}</p>
        </div>
        <OrbButton
          size="xs"
          label={saving ? "Saving…" : "Save clip now"}
          icon={DownloadSimpleIcon}
          muted={!running}
          disabled={!running || saving}
          title={running ? `Save the last ${formatSeconds(held / 1000)} (${hotkey})` : undefined}
          onClick={onSave}
        />
      </div>
      {running && (
        <div className="mt-3.5">
          <div className="mb-1.5 flex items-baseline justify-between gap-3 text-[11.5px]">
            <span className="text-fg-muted">{full ? "Ready" : "Filling up"}</span>
            <span className="font-mono tabular-nums text-fg-secondary">
              {formatSeconds(held / 1000)}
              <span className="text-fg-muted"> of {formatSeconds(total / 1000)}</span>
            </span>
          </div>
          <div
            role="progressbar"
            aria-label="Buffered"
            aria-valuemin={0}
            aria-valuemax={total / 1000}
            aria-valuenow={Math.floor(held / 1000)}
            className="h-1.5 overflow-hidden rounded-pill bg-white/[0.06]"
          >
            <div className="replay-fill h-full rounded-pill bg-orb-tilt" style={{ width: `${(held / total) * 100}%` }} />
          </div>
        </div>
      )}
    </section>
  );
}

/** a small lit dot by Clips while instant replay runs */
function ReplayDot() {
  const running = useStoreValue(replayStore, (r) => !!r?.running && !r.frozen);
  if (!running) return null;
  return (
    <span
      aria-label="Instant replay is on"
      className="size-1.5 shrink-0 rounded-full bg-[#8aa5fc] shadow-[0_0_8px_rgba(109,124,255,0.9)] max-[600px]:absolute max-[600px]:right-2.5 max-[600px]:top-2"
    />
  );
}

/* ── pieces ─────────────────────────────────────────────────────────────── */

function PictureControls({
  section,
  settings,
  onChange,
}: {
  section: "record" | "clips";
  settings: Settings;
  onChange: Change;
}) {
  const picture = settings[section];
  return (
    <Group title={section === "clips" ? "Clip quality" : "Picture"}>
      <SliderRow label="Frame rate" hint="Smoother motion">
        <WakeSlider
          label="Frame rate"
          min={0}
          max={FPS.length - 1}
          value={Math.max(0, FPS.indexOf(picture.fps))}
          onChange={(i) => void onChange((s) => void (s[section].fps = FPS[i]))}
          display={(i) => ({ text: String(FPS[i]), unit: "fps" })}
        />
      </SliderRow>
      <SliderRow label="Resolution" hint="Never upscales">
        <WakeSlider
          label="Resolution"
          min={0}
          max={RESOLUTIONS.length - 1}
          value={Math.max(0, RESOLUTIONS.indexOf(picture.resolution))}
          onChange={(i) => void onChange((s) => void (s[section].resolution = RESOLUTIONS[i]))}
          display={(i) =>
            RESOLUTIONS[i] === "native"
              ? { text: "Native", unit: "" }
              : { text: RESOLUTIONS[i].replace("p", ""), unit: "p" }
          }
        />
      </SliderRow>
      <SliderRow label="Quality" hint={`≈ ${MBPS[picture.quality]} Mbps at 1080p60`}>
        <WakeSlider
          label="Quality"
          min={0}
          max={QUALITIES.length - 1}
          value={Math.max(0, QUALITIES.indexOf(picture.quality))}
          onChange={(i) => void onChange((s) => void (s[section].quality = QUALITIES[i]))}
          display={(i) => ({ text: QUALITY_NAME[QUALITIES[i]], unit: "" })}
        />
      </SliderRow>
      <Stack
        label="Codec"
        hint={picture.codec === "hevc" ? "Smaller files, requires HEVC support" : "H.264 plays everywhere"}
      >
        <Segmented<Codec>
          label="Codec"
          value={picture.codec}
          onChange={(v) => void onChange((s) => void (s[section].codec = v))}
          options={[
            { value: "h264", label: "H.264" },
            { value: "hevc", label: "HEVC", title: "Requires HEVC support" },
          ]}
        />
      </Stack>
      <Row label="Show the cursor" hint="Draw the mouse pointer into the video">
        <Toggle
          label="Show the cursor"
          checked={picture.cursor}
          onChange={(v) => void onChange((s) => void (s[section].cursor = v))}
        />
      </Row>
    </Group>
  );
}

const STORAGE_CATEGORIES = [
  { tab: "image", label: "Screenshots" },
  { tab: "video", label: "Recordings" },
  { tab: "clip", label: "Clips" },
] as const;

function StorageUsagePanel({ captures, usage, onReview, onOpen }: {
  captures: Capture[] | null;
  usage: StorageUsage | null;
  onReview: (tab: CaptureTab) => void;
  onOpen: (id: string) => void;
}) {
  const largest = useMemo(() => captures?.toSorted((a, b) => b.bytes - a.bytes).slice(0, 5) ?? [], [captures]);
  return (
    <Group title="Gallery storage">
      {usage ? <>
        <Row label="Capture files" hint="Includes original files in Snip’s gallery. Exported copies are separate.">
          <span className="shrink-0 text-[16px] font-semibold tabular-nums text-fg">
            {formatBytes(usage.all.bytes)}
          </span>
        </Row>
        {STORAGE_CATEGORIES.map(({ tab, label }) => (
          <Row key={tab} label={label} hint={plural(usage[tab].count, "file")}>
            <span className="shrink-0 text-[12px] tabular-nums text-fg-secondary">{formatBytes(usage[tab].bytes)}</span>
            <PillButton size="xs" variant="ghost" aria-label={`Review ${label.toLowerCase()}`}
              disabled={!usage[tab].count} onClick={() => onReview(tab)}>Review</PillButton>
          </Row>
        ))}
        {largest.length > 0 && (
          <details className="px-3.5 py-3">
            <summary className="cursor-pointer rounded-sm text-[13px] text-fg outline-none focus-visible:ring-2 focus-visible:ring-white/40">
              Largest captures
            </summary>
            <ul className="mt-2 divide-y divide-white/[0.05]">
              {largest.map((capture) => {
                const noun = nounOf(capture);
                const label = noun[0].toUpperCase() + noun.slice(1);
                return (
                  <li key={capture.id} className="flex items-center gap-3 py-2">
                    <div className="min-w-0 flex-1">
                      <div className="text-[12px] text-fg">{label}</div>
                      <div className="truncate text-[11.5px] text-fg-muted">{formatWhen(capture.createdMs)}</div>
                    </div>
                    <span className="shrink-0 text-[12px] tabular-nums text-fg-secondary">{formatBytes(capture.bytes)}</span>
                    <PillButton size="xs" variant="ghost" onClick={() => onOpen(capture.id)}>Open</PillButton>
                  </li>
                );
              })}
            </ul>
          </details>
        )}
      </> : <p role="status" className="px-3.5 py-3 text-[13px] text-fg-secondary">Loading capture sizes…</p>}
    </Group>
  );
}

function UninstallSnip({ disabled }: { disabled: boolean }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const recording = useStoreValue(recordingStore, (s) => s.active);
  const replay = useStoreValue(replayStore, (s) => !!s?.running);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function uninstall() {
    setBusy(true);
    setError("");
    try {
      await api.uninstallSnip();
      dialog.current?.close();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Row label="Uninstall Snip" hint={recording ? "Finish recording to uninstall Snip." : "Keep your captures and library on this PC."}>
      <PillButton size="xs" variant="ghost" disabled={disabled || recording} aria-haspopup="dialog"
        onClick={() => { setError(""); dialog.current?.showModal(); }}>
        Uninstall…
      </PillButton>
      <dialog ref={dialog} data-snip-modal aria-labelledby="uninstall-title" aria-describedby="uninstall-body"
        onCancel={(e) => { if (busy) e.preventDefault(); }}
        className="m-auto w-[400px] max-w-[94vw] rounded-[22px] border border-white/10 bg-surface p-6 text-fg shadow-2xl backdrop:bg-black/70">
        <h3 id="uninstall-title" className="text-[16px] font-semibold">Uninstall Snip?</h3>
        <p id="uninstall-body" className="mt-2 text-[13px] leading-relaxed text-fg-secondary">
          Snip will close, remove this copy and restore your Windows shortcuts. Your screenshots, recordings and saved clips will stay on this PC.
        </p>
        {replay && (
          <p className="mt-2 text-[13px] text-fg-muted">Save any replay you want to keep before uninstalling.</p>
        )}
        {(recording || error) && (
          <p role="alert" className="mt-3 text-[13px] text-negative">{recording ? "Finish recording to uninstall Snip." : error}</p>
        )}
        <div className="mt-6 flex justify-end gap-2.5">
          <PillButton variant="ghost" disabled={busy} onClick={() => dialog.current?.close()}>Cancel</PillButton>
          <PillButton variant="danger" disabled={busy || recording} onClick={() => void uninstall()}>
            {busy ? "Uninstalling…" : "Uninstall Snip"}
          </PillButton>
        </div>
      </dialog>
    </Row>
  );
}

function Group({ title, children }: { title?: string; children: ReactNode }) {
  return (
    <section aria-label={title}>
      {title && (
        <h4 className="mb-2 px-1 text-[10.5px] font-medium uppercase tracking-[0.12em] text-fg-muted">{title}</h4>
      )}
      <div className="divide-y divide-white/[0.05] rounded-[16px] border border-white/[0.06] bg-white/[0.025]">
        {children}
      </div>
    </section>
  );
}

/** a word in a sentence that opens another section */
function LinkButton({ children, onClick }: { children: ReactNode; onClick: () => void }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="rounded-[4px] text-fg-secondary underline decoration-white/25 underline-offset-[3px] outline-none transition-colors hover:text-fg hover:decoration-white/60 focus-visible:ring-2 focus-visible:ring-white/30"
    >
      {children}
    </button>
  );
}

function Row({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <div className="flex items-center gap-3 px-3.5 py-3">
      <div className="min-w-0 flex-1">
        <p className="text-[13px] text-fg">{label}</p>
        {hint && <p className="mt-0.5 text-[11.5px] leading-snug text-fg-muted">{hint}</p>}
      </div>
      {children}
    </div>
  );
}

function Stack({ label, hint, aside, children }: { label: string; hint?: string; aside?: ReactNode; children: ReactNode }) {
  return (
    <div className="px-3.5 py-3">
      <div className="mb-2 flex items-center justify-between gap-3">
        <p className="text-[13px] text-fg">{label}</p>
        {aside}
      </div>
      {children}
      {hint && <p className="mt-2 text-[11.5px] leading-snug text-fg-muted">{hint}</p>}
    </div>
  );
}

function SliderRow({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <div className="flex items-center gap-3 px-3.5 py-1.5">
      <div className="w-[118px] shrink-0">
        <p className="text-[13px] text-fg">{label}</p>
        {hint && <p className="mt-0.5 text-[11px] leading-snug text-fg-muted">{hint}</p>}
      </div>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

function HotkeyRow({
  label,
  hint,
  keys,
  listening,
  dimmed,
  onChange,
  onCancel,
}: {
  label: string;
  hint: ReactNode;
  keys: string;
  listening: boolean;
  dimmed?: boolean;
  onChange: () => void;
  onCancel: () => void;
}) {
  return (
    <div className="px-3.5 py-3">
      <div className="flex items-center gap-3">
        <div className="min-w-0 flex-1">
          <p className="text-[13px] text-fg">{label}</p>
          <p className="mt-0.5 text-[11.5px] leading-snug text-fg-muted">{hint}</p>
        </div>
        {!listening && <KeyCaps label={keys} className={dimmed ? "opacity-40" : undefined} />}
        <PillButton
          size="xs"
          variant="ghost"
          onClick={listening ? onCancel : onChange}
          aria-label={listening ? `Cancel changing the ${label} shortcut` : `Change the ${label} shortcut`}
          className="min-w-[66px]"
        >
          {listening ? "Cancel" : "Change"}
        </PillButton>
      </div>
      {listening && (
        <div
          role="status"
          className="view-in stroke-aurora mt-2.5 flex h-10 items-center gap-2.5 rounded-[12px] bg-white/[0.03] px-3 text-[12.5px] text-fg"
        >
          <span className="listen-glow size-2 shrink-0 rounded-full bg-accent-indigo shadow-[0_0_10px_rgba(109,124,255,0.9)]" />
          Press the new shortcut…
          <span className="ml-auto flex items-center gap-1.5 text-[11.5px] text-fg-muted">
            <KeyCaps label="Esc" size="sm" /> to cancel
          </span>
        </div>
      )}
    </div>
  );
}

function FolderRow({
  label,
  hint,
  path,
  onPick,
  onOpen,
}: {
  label: string;
  hint?: string;
  path: string;
  /** none: the folder is Snip's own, it can only be opened */
  onPick?: () => void;
  onOpen: () => void;
}) {
  return (
    <div className="px-3.5 py-3">
      <p className="text-[13px] text-fg">{label}</p>
      {hint && <p className="mt-0.5 text-[11.5px] leading-snug text-fg-muted">{hint}</p>}
      <div className="mt-2 flex h-9 items-center gap-2 rounded-[10px] border border-white/[0.08] bg-white/[0.04] pl-2.5 pr-1">
        <FolderSimpleIcon className="size-4 shrink-0 text-fg-muted" />
        <button
          type="button"
          onClick={onOpen}
          title={`Open ${path}`}
          className="min-w-0 flex-1 truncate text-left text-[12.5px] text-fg-secondary outline-none hover:text-fg focus-visible:underline"
          style={{ direction: "rtl" }}
        >
          <bdi dir="ltr">{path}</bdi>
        </button>
        <button
          type="button"
          onClick={onPick ?? onOpen}
          aria-label={onPick ? `Change the ${label} folder` : `Open the ${label} folder`}
          className="interactive flex h-7 shrink-0 items-center gap-1.5 rounded-[8px] bg-white/[0.06] px-2.5 text-[12px] text-fg-secondary outline-none hover:bg-white/[0.12] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/30"
        >
          {onPick ? (
            "Change"
          ) : (
            <>
              <ArrowSquareOutIcon className="size-3.5" />
              Open
            </>
          )}
        </button>
      </div>
    </div>
  );
}

function audioEditTags(p: AudioPick): string[] {
  const tags: string[] = [];
  if (p.noiseGateDb !== null) tags.push(`Gate ${p.noiseGateDb} dB`);
  if (p.bassDb !== 0) tags.push(`Bass ${p.bassDb > 0 ? `+${p.bassDb}` : p.bassDb} dB`);
  if (p.trebleDb !== 0) tags.push(`Treble ${p.trebleDb > 0 ? `+${p.trebleDb}` : p.trebleDb} dB`);
  if (p.mono) tags.push("Mono");
  if (p.highPass) tags.push("Low-cut");
  if (p.limiter) tags.push("Limiter");
  return tags;
}

function dbToPct(db: number): number {
  return Math.max(0, Math.min(100, ((db + 60) / 60) * 100));
}

function AudioMeter({
  source,
  enabled,
  gateDb,
}: {
  source: "system" | "mic";
  enabled: boolean;
  gateDb: number | null;
}) {
  const levels = useStore(audioLevelsStore);
  const lvl = enabled ? levels[source] : null;
  const peakDb = lvl ? lvl.peakDb : -60;
  const rawDb = lvl ? lvl.rawDb : -60;
  const peakPct = dbToPct(peakDb);
  const rawPct = dbToPct(rawDb);
  const gatePct = gateDb !== null ? dbToPct(gateDb) : null;
  const clipping = !!lvl?.clipping;
  const gated = !!lvl?.gated;

  const reading = !enabled
    ? "Off"
    : clipping
      ? "Clip"
      : gated
        ? "Gated"
        : peakDb <= -59
          ? "Quiet"
          : `${Math.round(peakDb)} dB`;

  return (
    <div className={cn("mt-1.5 flex items-center gap-2.5", !enabled && "opacity-40")}>
      <div
        aria-label="Audio level"
        className="relative h-[6px] min-w-0 flex-1 overflow-hidden rounded-full bg-white/[0.06]"
      >
        {/* Faint pre-gate input ghost so you can see quiet room/line noise relative to the gate line */}
        {enabled && gated && rawPct > 1 && (
          <div
            className="absolute inset-y-0 left-0 rounded-full bg-white/15 transition-[width] duration-75"
            style={{ width: `${rawPct}%` }}
          />
        )}
        {/* Active post-edit output level */}
        <div
          className={cn(
            "absolute inset-y-0 left-0 rounded-full transition-[width] duration-75",
            clipping
              ? "bg-gradient-to-r from-[#6d7cff] via-[#ffb37a] to-[#f1948d]"
              : peakDb > -12
                ? "bg-gradient-to-r from-[#6d7cff] via-[#8aa5fc] to-[#ffb37a]"
                : "bg-gradient-to-r from-[#6d7cff] to-[#8aa5fc]",
          )}
          style={{ width: `${peakPct}%` }}
        />
        {/* Noise gate threshold marker */}
        {gatePct !== null && (
          <span
            aria-hidden
            title={`Noise gate threshold (${gateDb} dB)`}
            className="pointer-events-none absolute -inset-y-[1px] w-[2px] -translate-x-1/2 rounded-full bg-[#ffb37a]/90 shadow-[0_0_6px_rgba(255,179,122,0.8)]"
            style={{ left: `${gatePct}%` }}
          />
        )}
      </div>
      <span
        className={cn(
          "w-[48px] shrink-0 text-right font-mono text-[10.5px] tabular-nums",
          clipping ? "text-code-del" : gated ? "text-[#ffb37a]/85" : "text-fg-muted",
        )}
      >
        {reading}
      </span>
    </div>
  );
}

function DeviceRow({
  source,
  label,
  hint,
  pick,
  devices,
  onEdit,
}: {
  source: "system" | "mic";
  label: string;
  hint: string;
  pick: AudioPick;
  devices: AudioDevice[] | null;
  onEdit: (mutate: (p: AudioPick) => void) => void;
}) {
  const [open, setOpen] = useState(false);
  const def = devices?.find((d) => d.isDefault);
  const options = [
    { value: "", label: def ? `Default · ${def.name}` : "Windows default" },
    ...(devices ?? []).map((d) => ({ value: d.id, label: d.name })),
  ];
  if (pick.deviceId && devices && !devices.some((d) => d.id === pick.deviceId)) {
    options.push({ value: pick.deviceId, label: "A device that is not connected" });
  }

  const tags = audioEditTags(pick);
  const isEdited = pick.volume !== 100 || tags.length > 0;
  const gateSliderVal = pick.noiseGateDb === null ? -62 : pick.noiseGateDb;

  const resetAll = () =>
    onEdit((p) => {
      p.volume = 100;
      p.mono = false;
      p.noiseGateDb = null;
      p.highPass = false;
      p.bassDb = 0;
      p.trebleDb = 0;
      p.limiter = false;
    });

  return (
    <div className="px-3.5 py-3">
      <div className="flex items-center gap-2.5">
        <div className="min-w-0 flex-1">
          <p className="text-[13px] text-fg">{label}</p>
          <p className="mt-0.5 text-[11.5px] leading-snug text-fg-muted">{hint}</p>
        </div>
        <button
          type="button"
          aria-expanded={open}
          aria-label={`Edit ${label} audio`}
          disabled={!pick.enabled}
          onClick={() => setOpen((v) => !v)}
          className={cn(
            "interactive inline-flex h-7 shrink-0 items-center gap-1.5 rounded-pill border px-2.5 text-[11.5px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-white/30 disabled:pointer-events-none disabled:opacity-40",
            open
              ? "border-white/[0.2] bg-white/[0.1] text-fg"
              : tags.length > 0
                ? "border-[#8aa5fc]/35 bg-[#6d7cff]/12 text-[#b7c8ff] hover:bg-[#6d7cff]/18"
                : "border-white/[0.08] bg-white/[0.04] text-fg-secondary hover:border-white/[0.15] hover:bg-white/[0.08] hover:text-fg",
          )}
        >
          <SlidersHorizontalIcon className="size-3.5 shrink-0" />
          Edit audio
          {tags.length > 0 && (
            <span className="rounded-full bg-[#8aa5fc]/25 px-1.5 py-[1px] font-mono text-[10px] leading-tight text-[#dbe4ff]">
              {tags.length}
            </span>
          )}
        </button>
        <Toggle
          label={label}
          checked={pick.enabled}
          onChange={(v) => onEdit((p) => void (p.enabled = v))}
        />
      </div>

      <div className="mt-2.5">
        <Select
          label={`${label} device`}
          value={pick.deviceId ?? ""}
          disabled={!pick.enabled}
          onChange={(v) => onEdit((p) => void (p.deviceId = v || null))}
          options={options}
        />
      </div>

      {/* Volume + live level meter */}
      <div className="mt-2.5 flex items-center gap-3">
        <span className={cn("w-[74px] shrink-0 text-[12px] text-fg-secondary", !pick.enabled && "opacity-40")}>
          Volume
        </span>
        <div className="min-w-0 flex-1">
          <WakeSlider
            label={`${label} volume`}
            min={0}
            max={200}
            step={5}
            bars={64}
            defaultValue={100}
            disabled={!pick.enabled}
            value={pick.volume}
            onChange={(v) => onEdit((p) => void (p.volume = v))}
            display={(v) => ({ text: String(v), unit: "%" })}
          />
        </div>
      </div>
      <AudioMeter source={source} enabled={pick.enabled} gateDb={pick.noiseGateDb} />

      {/* Active filter summary pills when collapsed */}
      {!open && pick.enabled && tags.length > 0 && (
        <div className="mt-2 flex flex-wrap items-center gap-1.5">
          {tags.map((t) => (
            <button
              key={t}
              type="button"
              onClick={() => setOpen(true)}
              className="rounded-pill border border-white/[0.07] bg-white/[0.04] px-2 py-0.5 font-mono text-[10.5px] text-fg-secondary transition-colors hover:border-white/[0.15] hover:text-fg"
            >
              {t}
            </button>
          ))}
        </div>
      )}

      {/* Expanded per-source audio editing controls */}
      {open && pick.enabled && (
        <div className="view-in mt-3 rounded-[12px] border border-white/[0.06] bg-white/[0.025] p-3">
          <div className="mb-1 flex items-center justify-between gap-2">
            <p className="text-[11px] font-medium uppercase tracking-[0.1em] text-fg-muted">
              {label} effects
            </p>
            <button
              type="button"
              disabled={!isEdited}
              onClick={resetAll}
              className="interactive inline-flex items-center gap-1 rounded-[6px] px-1.5 py-0.5 text-[11px] text-fg-muted outline-none hover:bg-white/[0.06] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/30 disabled:pointer-events-none disabled:opacity-35"
            >
              <ArrowCounterClockwiseIcon className="size-3" />
              Reset
            </button>
          </div>

          <div className="space-y-0.5">
            <div className="flex items-center gap-3">
              <div className="w-[84px] shrink-0">
                <p className="text-[12px] text-fg-secondary">Noise gate</p>
                <p className="text-[10.5px] leading-tight text-fg-muted">Cuts quiet noise</p>
              </div>
              <div className="min-w-0 flex-1">
                <WakeSlider
                  label={`${label} noise gate`}
                  min={-62}
                  max={-10}
                  step={2}
                  bars={64}
                  defaultValue={-62}
                  value={gateSliderVal}
                  onChange={(v) => onEdit((p) => void (p.noiseGateDb = v <= -62 ? null : v))}
                  display={(v) => (v <= -62 ? { text: "Off", unit: "" } : { text: String(v), unit: "dB" })}
                />
              </div>
            </div>

            <div className="flex items-center gap-3">
              <div className="w-[84px] shrink-0">
                <p className="text-[12px] text-fg-secondary">Bass</p>
                <p className="text-[10.5px] leading-tight text-fg-muted">Low warmth</p>
              </div>
              <div className="min-w-0 flex-1">
                <WakeSlider
                  label={`${label} bass`}
                  min={-12}
                  max={12}
                  step={1}
                  bars={64}
                  bipolar
                  defaultValue={0}
                  value={pick.bassDb}
                  onChange={(v) => onEdit((p) => void (p.bassDb = v))}
                  display={(v) => ({ text: v > 0 ? `+${v}` : String(v), unit: "dB" })}
                />
              </div>
            </div>

            <div className="flex items-center gap-3">
              <div className="w-[84px] shrink-0">
                <p className="text-[12px] text-fg-secondary">Treble</p>
                <p className="text-[10.5px] leading-tight text-fg-muted">Clarity & air</p>
              </div>
              <div className="min-w-0 flex-1">
                <WakeSlider
                  label={`${label} treble`}
                  min={-12}
                  max={12}
                  step={1}
                  bars={64}
                  bipolar
                  defaultValue={0}
                  value={pick.trebleDb}
                  onChange={(v) => onEdit((p) => void (p.trebleDb = v))}
                  display={(v) => ({ text: v > 0 ? `+${v}` : String(v), unit: "dB" })}
                />
              </div>
            </div>
          </div>

          <div className="mt-2.5 divide-y divide-white/[0.05] border-t border-white/[0.06] pt-1">
            <div className="flex items-center gap-3 py-2">
              <div className="min-w-0 flex-1">
                <p className="text-[12px] text-fg-secondary">Mono</p>
                <p className="text-[11px] text-fg-muted">Combines left and right into both ears</p>
              </div>
              <Toggle
                label={`${label} mono`}
                checked={pick.mono}
                onChange={(v) => onEdit((p) => void (p.mono = v))}
              />
            </div>
            <div className="flex items-center gap-3 py-2">
              <div className="min-w-0 flex-1">
                <p className="text-[12px] text-fg-secondary">Low-cut (80 Hz)</p>
                <p className="text-[11px] text-fg-muted">Reduces desk rumble, hum and plosives</p>
              </div>
              <Toggle
                label={`${label} low-cut`}
                checked={pick.highPass}
                onChange={(v) => onEdit((p) => void (p.highPass = v))}
              />
            </div>
            <div className="flex items-center gap-3 pt-2">
              <div className="min-w-0 flex-1">
                <p className="text-[12px] text-fg-secondary">Peak limiter</p>
                <p className="text-[11px] text-fg-muted">Softens sudden loud spikes to stop clipping</p>
              </div>
              <Toggle
                label={`${label} peak limiter`}
                checked={pick.limiter}
                onChange={(v) => onEdit((p) => void (p.limiter = v))}
              />
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

function TrackIcon({ name }: { name: string }) {
  const cls = "size-3.5 shrink-0 text-fg-muted";
  if (name === "PC + Mic") return <WaveformIcon className={cls} />;
  if (name === "Mic") return <MicrophoneIcon className={cls} />;
  return <SpeakerHighIcon className={cls} />;
}

function StatusLine({
  label,
  value,
  tone,
  plain,
  action,
}: {
  label: string;
  value: string;
  tone: "ok" | "muted";
  plain?: boolean;
  action?: ReactNode;
}) {
  return (
    <div className="flex items-center gap-3 py-1.5">
      <span className="flex-1 whitespace-nowrap text-[12.5px] leading-[18px] text-fg-secondary">{label}</span>
      <span
        className={cn(
          "flex min-w-0 max-w-[66%] items-start gap-1.5 text-right text-[12px] leading-[18px]",
          tone === "ok" ? "text-positive" : "text-fg-muted",
          plain && "font-mono text-[11px]",
        )}
      >
        {!plain && <span className="mt-[6px] size-1.5 shrink-0 rounded-full bg-current" />}
        <span>{value}</span>
      </span>
      {action && <span className="shrink-0 text-[11.5px]">{action}</span>}
    </div>
  );
}
