import {
  AppWindowIcon,
  ArrowsClockwiseIcon,
  CaretDownIcon,
  CheckSquareIcon,
  ClockCounterClockwiseIcon,
  DotsThreeIcon,
  DownloadSimpleIcon,
  FolderOpenIcon,
  GearSixIcon,
  HardDrivesIcon,
  ImageSquareIcon,
  MicrophoneIcon,
  MicrophoneSlashIcon,
  MinusIcon,
  MonitorIcon,
  ScissorsIcon,
  SelectionIcon,
  SquaresFourIcon,
  StopIcon,
  TrashIcon,
  VideoCameraIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useCallback, useRef, useState, type CSSProperties } from "react";

import { appWindow } from "@/lib/api";
import { clipSourceName } from "@/lib/clipSource";
import { cn, formatDuration, formatSeconds, type Tab } from "@/lib/format";
import { recordingStore, replayStore, useStore, useStoreValue } from "@/lib/store";
import type { ClipSource } from "@/lib/types";
import { SnipBadge } from "./SnipMark";
import { IconButton, MenuDivider, MenuItem, MenuPopup, OrbButton, useDismiss } from "./ui";

export type { Tab } from "@/lib/format";

const TABS: { id: Tab; label: string; icon: typeof ImageSquareIcon }[] = [
  { id: "all", label: "All", icon: SquaresFourIcon },
  { id: "image", label: "Screenshots", icon: ImageSquareIcon },
  { id: "video", label: "Recordings", icon: VideoCameraIcon },
  { id: "clip", label: "Clips", icon: ClockCounterClockwiseIcon },
];

const WHAT: Record<Tab, string> = { all: "captures", image: "screenshots", video: "recordings", clip: "clips" };

/** The frameless window's top: the mark, what to show, the overflow menu, then instant replay, recording, New snip,
 * settings and the window's own buttons. Empty space drags the window (Tauri reads data-tauri-drag-region on the
 * element under the pointer, so everything decorative lets the pointer through to the bar). As the window narrows the
 * words go first (the mark's name and the counts, Record's word, Replay's word), then the tabs become icons. */
export function TitleBar({
  update,
  onUpdate,
  onCheckUpdate,
  tab,
  counts,
  onTab,
  onNewSnip,
  onRecord,
  onStop,
  onMute,
  onSaveClip,
  clipSource,
  onPickClipSource,
  micEnabled,
  recordHotkey,
  recordRegion,
  clipHotkey,
  settingsOpen,
  onToggleSettings,
  onSelectAll,
  folderLabel,
  onOpenFolder,
  onStorage,
  onDeleteAll,
}: {
  update: string | null;
  onUpdate: () => void;
  onCheckUpdate: () => void;
  tab: Tab;
  counts: Record<Tab, number>;
  onTab: (t: Tab) => void;
  onNewSnip: () => void;
  onRecord: (region: boolean) => void;
  onStop: () => void;
  onMute: (muted: boolean) => void;
  onSaveClip: () => void;
  clipSource: ClipSource;
  onPickClipSource: () => void;
  micEnabled: boolean;
  recordHotkey: string | null;
  /** the record shortcut asks for an area rather than taking the screen */
  recordRegion: boolean;
  clipHotkey: string | null;
  settingsOpen: boolean;
  onToggleSettings: () => void;
  onSelectAll: () => void;
  folderLabel: string;
  onOpenFolder: () => void;
  onStorage: () => void;
  onDeleteAll: () => void;
}) {
  const rec = useStore(recordingStore);
  const savingClip = useStoreValue(replayStore, (replay) => !!replay?.saving);

  return (
    <header
      data-tauri-drag-region
      data-update={update || undefined}
      className="group/bar relative z-40 flex h-[var(--bar-h)] shrink-0 items-center gap-2 border-b border-white/[0.05] bg-bg pl-3 pr-1.5 max-[1080px]:data-update:gap-1"
    >
      <div className="pointer-events-none mr-1 flex items-center gap-2">
        <SnipBadge size={24} />
        <span className="text-[13px] font-semibold tracking-[0.01em] text-fg max-[1000px]:hidden">Snip</span>
      </div>

      <div
        role="tablist"
        aria-label="Show"
        className="flex h-8 items-center gap-0.5 rounded-[11px] border border-white/[0.06] bg-white/[0.03] p-[3px]"
      >
        {TABS.map((t) => {
          const on = t.id === tab;
          const Glyph = t.icon;
          return (
            <button
              key={t.id}
              type="button"
              role="tab"
              aria-selected={on}
              title={`${t.label} (${counts[t.id]})`}
              onClick={() => onTab(t.id)}
              className={cn(
                "interactive flex h-6 items-center gap-1.5 rounded-[8px] px-2.5 text-[12px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-white/30 max-[840px]:px-2",
                on ? "bg-white/[0.1] text-fg shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]" : "text-fg-muted hover:text-fg-secondary",
              )}
            >
              {/* narrow: the tabs are icons, named by their title */}
              <Glyph aria-hidden className="hidden size-3.5 shrink-0 max-[840px]:block" weight={on ? "fill" : "regular"} />
              <span className="max-[840px]:sr-only">{t.label}</span>
              <span
                className={cn("text-[11px] tabular-nums max-[1000px]:hidden", on ? "text-fg-secondary" : "text-fg-muted/80")}
              >
                {counts[t.id]}
              </span>
            </button>
          );
        })}
      </div>

      <MoreMenu
        onCheckUpdate={onCheckUpdate}
        what={WHAT[tab]}
        count={counts[tab]}
        folderLabel={folderLabel}
        onSelectAll={onSelectAll}
        onOpenFolder={onOpenFolder}
        onStorage={onStorage}
        onDeleteAll={onDeleteAll}
      />

      {/* Preserve the draggable space on either side, even in a narrow window. */}
      <div className="pointer-events-none @container flex h-full min-w-4 flex-1 items-center justify-center group-data-update/bar:min-w-8">
        {update && (
          <button
            type="button"
            title={rec.active ? "Finish recording to update Snip" : savingClip ? "Saving a clip…" : `Update to Snip ${update}`}
            aria-label={`Update to Snip ${update}`}
            disabled={rec.active || savingClip}
            onClick={onUpdate}
            className="interactive pointer-events-auto inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-[11px] border border-[#8aa5fc]/25 bg-[#8aa5fc]/15 px-2 text-[12.5px] font-semibold leading-none text-[#b5c7ff] outline-none hover:bg-[#8aa5fc]/25 focus-visible:ring-2 focus-visible:ring-[#8aa5fc] disabled:opacity-50 @[92px]:px-2.5"
          >
            <DownloadSimpleIcon aria-hidden weight="bold" className="size-3.5" />
            <span className="hidden @[92px]:inline">Update</span>
          </button>
        )}
      </div>

      <ReplayPill
        hotkey={clipHotkey}
        source={clipSource}
        onSave={onSaveClip}
        onPickSource={onPickClipSource}
        squeezed={rec.active}
      />

      {rec.active ? (
        <RecordingPill
          elapsedMs={rec.elapsedMs}
          micMuted={rec.micMuted}
          micEnabled={micEnabled}
          onMute={onMute}
          onStop={onStop}
        />
      ) : (
        <RecordButton onRecord={onRecord} hotkey={recordHotkey} hotkeyRegion={recordRegion} />
      )}

      <OrbButton size="bar" label="New snip" icon={ScissorsIcon} onClick={onNewSnip} title="New snip" />

      <IconButton
        label="Settings"
        data-settings-toggle=""
        aria-pressed={settingsOpen}
        onClick={onToggleSettings}
        className={cn("hover-spin ml-0.5", settingsOpen && "bg-white/[0.08] text-fg")}
      >
        <GearSixIcon className="size-[17px]" />
      </IconButton>

      <span aria-hidden className="pointer-events-none mx-1 h-4 w-px bg-white/[0.08]" />

      <IconButton label="Minimize" onClick={() => void appWindow.minimize()}>
        <MinusIcon className="size-4" />
      </IconButton>
      <IconButton
        label="Close"
        onClick={() => void appWindow.close()}
        className="hover:bg-[#e5484d] hover:text-white active:bg-[#c93a3f]"
      >
        <XIcon className="size-4" />
      </IconButton>
    </header>
  );
}

function MoreMenu({
  onCheckUpdate,
  what,
  count,
  folderLabel,
  onSelectAll,
  onOpenFolder,
  onStorage,
  onDeleteAll,
}: {
  onCheckUpdate: () => void;
  what: string;
  count: number;
  folderLabel: string;
  onSelectAll: () => void;
  onOpenFolder: () => void;
  onStorage: () => void;
  onDeleteAll: () => void;
}) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const close = useCallback(() => setOpen(false), []);
  useDismiss(open, box, close);
  const run = (fn: () => void) => () => {
    setOpen(false);
    fn();
  };
  return (
    <div ref={box} className="relative">
      <IconButton
        label="More"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className={cn(open && "bg-white/[0.08] text-fg")}
      >
        <DotsThreeIcon className="size-[18px]" weight="bold" />
      </IconButton>
      {open && (
        <MenuPopup className="left-0 top-[calc(100%+8px)]" style={{ "--origin": "top left" } as CSSProperties}>
          <MenuItem icon={CheckSquareIcon} label={`Select all ${what}`} hint="Ctrl A" onSelect={run(onSelectAll)} disabled={!count} />
          <MenuItem icon={FolderOpenIcon} label={folderLabel} onSelect={run(onOpenFolder)} />
          <MenuItem icon={HardDrivesIcon} label="Storage settings" onSelect={run(onStorage)} />
          <MenuItem icon={ArrowsClockwiseIcon} label="Check for updates" onSelect={run(onCheckUpdate)} />
          <MenuDivider />
          <MenuItem
            icon={TrashIcon}
            label={`Delete all ${what}…`}
            hint={count ? String(count) : undefined}
            danger
            disabled={!count}
            onSelect={run(onDeleteAll)}
          />
        </MenuPopup>
      )}
    </div>
  );
}

/** Instant replay pill + visual clip-source switcher.
 * While buffering: split pill — left saves the clip, right opens the visual screen/window picker.
 * While idle or waiting: compact target chip showing what will be clipped (1 click to switch window or full screen). */
function ReplayPill({
  hotkey,
  source,
  onSave,
  onPickSource,
  squeezed,
}: {
  hotkey: string | null;
  source: ClipSource;
  onSave: () => void;
  onPickSource: () => void;
  squeezed: boolean;
}) {
  const r = useStore(replayStore);
  const name = clipSourceName(source);
  const TargetIcon = source.kind === "window" ? AppWindowIcon : MonitorIcon;

  if (r?.running) {
    const held = formatSeconds(r.bufferedMs / 1000);
    const shortLabel = r.frozen ? "Paused" : source.kind === "auto" ? "Replay" : name;
    return (
      <div className="view-in stroke-lit fill-action flex h-8 shrink-0 items-center rounded-[11px] p-1 pr-0.5">
        <button
          type="button"
          onClick={onSave}
          disabled={r.saving}
          title={
            r.saving
              ? "Saving a clip…"
              : r.frozen ? "Replay paused · save the last gameplay clip" : `Instant replay (${r.monitor ?? name}): save the last ${held} as a clip${hotkey ? ` (${hotkey})` : ""}`
          }
          aria-label={r.saving ? "Saving a clip" : `Instant replay: save the last ${held} as a clip`}
          className={cn(
            "interactive flex h-6 items-center gap-2 rounded-[8px] outline-none hover:brightness-125 focus-visible:ring-2 focus-visible:ring-white/40 disabled:pointer-events-none",
            !squeezed && "pr-2",
          )}
        >
          <span aria-hidden className="grid size-6 place-items-center rounded-[8px] bg-white/[0.05]">
            <ClockCounterClockwiseIcon
              className={cn(
                "size-3.5",
                r.saving ? "text-fg-muted" : "text-[#8aa5fc] drop-shadow-[0_0_6px_rgba(109,124,255,0.75)]",
              )}
              weight="bold"
            />
          </span>
          {!squeezed && (
            <span aria-hidden className="flex items-center gap-1.5 leading-none">
              <span className="max-w-[110px] truncate text-[12.5px] font-semibold tracking-[0.01em] text-fg/80 max-[1080px]:hidden max-[1200px]:group-data-update/bar:hidden">
                {shortLabel}
              </span>
              <span className="text-[12px] text-fg-muted max-[1080px]:hidden max-[1200px]:group-data-update/bar:hidden">·</span>
              <span className="font-mono text-[11.5px] font-medium tabular-nums text-fg-secondary">
                {r.saving ? "Saving…" : held}
              </span>
            </span>
          )}
          {!squeezed && !r.saving && (
            <DownloadSimpleIcon aria-hidden className="size-3 text-fg-muted max-[1080px]:hidden max-[1200px]:group-data-update/bar:hidden" weight="bold" />
          )}
        </button>
        <span aria-hidden className="h-4 w-px bg-white/[0.08]" />
        <button
          type="button"
          onClick={onPickSource}
          title={`Change clip source (${r.monitor ?? name})`}
          aria-label={`Change clip source (${r.monitor ?? name})`}
          className="interactive flex h-6 items-center gap-1 rounded-[8px] px-1.5 text-fg-muted outline-none hover:bg-white/[0.06] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/40"
        >
          <TargetIcon className="size-3.5" />
          <CaretDownIcon className="size-2.5" weight="bold" />
        </button>
      </div>
    );
  }

  const waiting = !!r?.waiting;
  const off = r?.mode === "off";
  const label = waiting ? r.waiting! : off ? "Clip · Off" : name;
  return (
    <button
      type="button"
      onClick={onPickSource}
      title={
        waiting
          ? `${r?.waiting} · click to change clip source`
          : off
            ? "Instant replay is off · click to pick a window or screen to clip"
            : `Clip source: ${name} · click to switch window or full screen`
      }
      aria-label={`Change clip source (${label})`}
      className={cn(
        "stroke-lit fill-action interactive flex h-8 shrink-0 items-center gap-1.5 rounded-[11px] p-1 outline-none hover:brightness-125 focus-visible:ring-2 focus-visible:ring-white/40",
        !squeezed && "pr-2",
      )}
    >
      <span aria-hidden className="grid size-6 place-items-center rounded-[8px] bg-white/[0.05]">
        <TargetIcon
          className={cn(
            "size-3.5",
            waiting ? "text-[#ffb37a]" : source.kind === "window" && !off ? "text-[#8aa5fc]" : "text-fg-muted",
          )}
          weight={waiting || source.kind === "window" ? "bold" : "regular"}
        />
      </span>
      {!squeezed && (
        <>
          <span className="max-w-[130px] truncate text-[12px] font-medium leading-none text-fg-secondary max-[1040px]:hidden max-[1160px]:group-data-update/bar:max-w-[64px]">
            {label}
          </span>
          <CaretDownIcon aria-hidden className="size-2.5 text-fg-muted max-[1040px]:hidden" weight="bold" />
        </>
      )}
    </button>
  );
}

/** Record, with a caret for the other way to start one. The muted twin of New snip: one chosen, one not. */
function RecordButton({
  onRecord,
  hotkey,
  hotkeyRegion,
}: {
  onRecord: (region: boolean) => void;
  hotkey: string | null;
  hotkeyRegion: boolean;
}) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const close = useCallback(() => setOpen(false), []);
  useDismiss(open, box, close);
  return (
    <div ref={box} className="relative">
      <div className="stroke-lit fill-action flex h-8 items-center rounded-[11px] p-1 pr-0.5">
        <button
          type="button"
          onClick={() => onRecord(false)}
          title={hotkey ? `Record the screen (${hotkey})` : "Record the screen"}
          className="interactive flex h-6 items-center gap-2 rounded-[8px] pr-2 outline-none hover:brightness-125 focus-visible:ring-2 focus-visible:ring-white/40"
        >
          <span aria-hidden className="grid size-6 place-items-center rounded-[8px] bg-white/[0.05]">
            <span className="size-2.5 rounded-full bg-negative shadow-[0_0_10px_rgba(248,113,113,0.7)]" />
          </span>
          <span className="text-[12.5px] font-semibold leading-none tracking-[0.01em] text-fg/75 max-[880px]:hidden">Record</span>
        </button>
        <span aria-hidden className="h-4 w-px bg-white/[0.08]" />
        <button
          type="button"
          aria-label="More ways to record"
          aria-haspopup="menu"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
          className={cn(
            "interactive grid h-6 w-6 place-items-center rounded-[8px] text-fg-muted outline-none hover:text-fg focus-visible:ring-2 focus-visible:ring-white/40",
            open && "text-fg",
          )}
        >
          <CaretDownIcon className={cn("size-3 transition-transform duration-200", open && "rotate-180")} weight="bold" />
        </button>
      </div>
      {open && (
        <MenuPopup className="right-0 top-[calc(100%+8px)]">
          <MenuItem
            icon={MonitorIcon}
            label="Record the screen"
            hint={hotkey && !hotkeyRegion ? hotkey : undefined}
            onSelect={() => {
              setOpen(false);
              onRecord(false);
            }}
          />
          <MenuItem
            icon={SelectionIcon}
            label="Record an area"
            hint={hotkey && hotkeyRegion ? hotkey : undefined}
            onSelect={() => {
              setOpen(false);
              onRecord(true);
            }}
          />
        </MenuPopup>
      )}
    </div>
  );
}

/** While recording: a breathing red dot, the time, the mic and Stop. The dot is the only thing in the app that
 * moves on its own, and only while a recording runs. */
function RecordingPill({
  elapsedMs,
  micMuted,
  micEnabled,
  onMute,
  onStop,
}: {
  elapsedMs: number;
  micMuted: boolean;
  micEnabled: boolean;
  onMute: (muted: boolean) => void;
  onStop: () => void;
}) {
  return (
    <div
      role="status"
      aria-label={`Recording, ${formatDuration(elapsedMs)}`}
      className="view-in stroke-lit flex h-8 items-center gap-1 rounded-pill bg-negative-bg/80 pl-3 pr-1 shadow-[0_0_26px_-8px_rgba(248,113,113,0.65)]"
    >
      <span aria-hidden className="relative grid size-2.5 place-items-center">
        <span className="rec-halo absolute inset-0 rounded-full bg-negative" />
        <span className="rec-dot relative size-2.5 rounded-full bg-negative" />
      </span>
      <span className="ml-1.5 min-w-[38px] font-mono text-[12px] font-medium tabular-nums text-fg">
        {formatDuration(elapsedMs)}
      </span>
      {micEnabled && (
        <button
          type="button"
          aria-label={micMuted ? "Unmute microphone" : "Mute microphone"}
          title={micMuted ? "Unmute microphone" : "Mute microphone"}
          aria-pressed={micMuted}
          onClick={() => onMute(!micMuted)}
          className={cn(
            "interactive grid size-6 place-items-center rounded-full outline-none hover:bg-white/[0.1] focus-visible:ring-2 focus-visible:ring-white/40",
            micMuted ? "text-negative" : "text-fg-secondary hover:text-fg",
          )}
        >
          {micMuted ? <MicrophoneSlashIcon className="size-3.5" weight="bold" /> : <MicrophoneIcon className="size-3.5" />}
        </button>
      )}
      <button
        type="button"
        onClick={onStop}
        title="Stop recording"
        aria-label="Stop recording"
        className="interactive ml-0.5 flex h-6 items-center gap-1 rounded-pill bg-negative pl-2 pr-2.5 text-[11.5px] font-semibold text-[#1d0a0a] outline-none hover:bg-negative/90 focus-visible:ring-2 focus-visible:ring-white/50 max-[900px]:px-1.5"
      >
        <StopIcon className="size-3" weight="fill" />
        <span className="max-[900px]:hidden">Stop</span>
      </button>
    </div>
  );
}
