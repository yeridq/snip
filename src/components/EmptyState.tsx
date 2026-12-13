import { ClockCounterClockwiseIcon, GearSixIcon, ScissorsIcon } from "@phosphor-icons/react";
import type { ReactNode } from "react";

import { formatSeconds, type Tab } from "@/lib/format";
import { replayStore, useStoreValue } from "@/lib/store";
import type { Settings } from "@/lib/types";
import { PixelArc } from "./PixelArc";
import { SnipBadge } from "./SnipMark";
import { KeyCaps, OrbButton } from "./ui";

const RecordDot = () => <span className="size-2.5 rounded-full bg-negative shadow-[0_0_10px_rgba(248,113,113,0.7)]" />;

const TITLE: Record<Tab, string> = {
  all: "Nothing captured yet",
  image: "No screenshots yet",
  video: "No recordings yet",
  clip: "No clips yet",
};

/** Nothing to show: the mark over the site's arc (held still), the shortcuts, the ways to start. A tab that is empty
 * while the others are not says so in fewer words; the Clips tab says whether instant replay is running. */
export function EmptyState({
  tab,
  settings,
  onSnip,
  onRecord,
  onSaveClip,
  onClipSettings,
}: {
  tab: Tab;
  settings: Settings | null;
  onSnip: () => void;
  onRecord: () => void;
  onSaveClip: () => void;
  /** opens Settings on Clips */
  onClipSettings: () => void;
}) {
  const running = useStoreValue(replayStore, (r) => r?.running ?? false);
  const saving = useStoreValue(replayStore, (r) => r?.saving ?? false);
  const frozen = useStoreValue(replayStore, r => !!r?.frozen);
  const hk = settings?.hotkeys.snip;
  const reserved = hk && !hk.alt && !hk.ctrl &&
    (hk.win && hk.shift && (hk.vk === 83 || hk.vk === 82) || !hk.win && !hk.shift && hk.vk === 44);
  const snip = settings?.general.replaceWindowsSnip || !reserved ? hk?.label : undefined;
  const record = settings?.hotkeys.record.label ?? "Ctrl + ]";
  const clip = settings?.hotkeys.clip.label ?? "Alt + F10";
  const mode = settings?.clips.mode ?? "off";
  const len = formatSeconds(settings?.clips.seconds ?? 30);

  const keys: ReactNode[] = [];
  if (snip && (tab === "all" || tab === "image")) keys.push(<Key key="snip" label={snip} text="to snip" />);
  if (tab === "all" || tab === "video") keys.push(<Key key="record" label={record} text="to record" />);
  if (tab === "all" && mode !== "off") keys.push(<Key key="clip" label={clip} text="to save a clip" />);
  if (tab === "clip" && mode !== "off") keys.push(<Key key="clip" label={clip} text={`saves the last ${len}`} />);

  const replayNote = frozen ? "Replay paused · last clip available" : running
    ? "Instant replay is on"
    : mode === "off"
      ? "Instant replay is off"
      : mode === "games"
        ? "Instant replay waits for a fullscreen game or app"
        : "Instant replay isn't running right now";

  return (
    <div className="relative grid h-full place-items-center overflow-hidden">
      {tab === "all" && (
        <>
          <PixelArc className="pointer-events-none absolute inset-0 size-full" center={0.5} drop={0.8} />
          <div
            aria-hidden
            className="pointer-events-none absolute inset-0 bg-[radial-gradient(ellipse_42%_36%_at_50%_50%,rgba(0,0,0,0.92),rgba(0,0,0,0.5)_60%,transparent_100%)]"
          />
        </>
      )}
      <div className="view-in relative grid justify-items-center gap-6 px-6 pb-6 text-center">
        <SnipBadge size={60} className="shadow-[0_0_70px_-14px_rgba(122,133,235,0.85),inset_0_1px_0_rgba(255,255,255,0.3)]" />
        <div>
          <p className="text-[18px] font-semibold tracking-[-0.005em] text-fg">{TITLE[tab]}</p>
          <p className="mt-3 flex flex-wrap items-center justify-center gap-x-2 gap-y-2 text-[13px] text-fg-muted">
            {keys.flatMap((k, i) => (i ? [<span key={`dot${i}`} aria-hidden>·</span>, k] : [k]))}
          </p>
          {settings?.general.replaceWindowsSnip && settings.hotkeys.printScreen && (tab === "all" || tab === "image") && (
            <p className="mt-2.5 text-[12px] text-fg-muted/80">
              <KeyCaps label="PrtScn" size="sm" className="mr-1.5" />
              works too
            </p>
          )}
          {tab === "clip" && (
            <p className="mt-2.5 text-[12px] text-fg-muted/80">
              <span
                aria-hidden
                className={
                  running
                    ? "mr-2 inline-block size-1.5 rounded-full bg-[#8aa5fc] align-middle shadow-[0_0_8px_rgba(109,124,255,0.9)]"
                    : "mr-2 inline-block size-1.5 rounded-full bg-fg-muted/60 align-middle"
                }
              />
              {replayNote}
            </p>
          )}
        </div>
        <div className="flex flex-wrap items-center justify-center gap-3">
          {(tab === "all" || tab === "image") && <OrbButton size="xs" label="New snip" icon={ScissorsIcon} onClick={onSnip} />}
          {(tab === "all" || tab === "video") && (
            <OrbButton size="xs" muted={tab === "all"} label="Record" glyph={<RecordDot />} onClick={onRecord} />
          )}
          {tab === "clip" &&
            (running ? (
              <OrbButton
                size="xs"
                label={saving ? "Saving…" : "Save clip now"}
                icon={ClockCounterClockwiseIcon}
                disabled={saving}
                onClick={onSaveClip}
              />
            ) : (
              <OrbButton
                size="xs"
                muted
                label={mode === "off" ? "Turn on instant replay" : "Clip settings"}
                icon={GearSixIcon}
                onClick={onClipSettings}
              />
            ))}
        </div>
      </div>
    </div>
  );
}

function Key({ label, text }: { label: string; text: string }) {
  return (
    <span className="inline-flex items-center gap-2">
      <KeyCaps label={label} />
      {text}
    </span>
  );
}
