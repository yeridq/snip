import { useLayoutEffect, useRef, useState } from "react";
import {
  ArrowRightIcon, CheckIcon, ClockCounterClockwiseIcon, HardDrivesIcon, ImagesIcon, KeyboardIcon,
  MicrophoneIcon, ScissorsIcon, ShieldCheckIcon, VideoCameraIcon,
} from "@phosphor-icons/react";
import { api } from "@/lib/api";
import type { Settings } from "@/lib/types";
import { SnipBadge } from "./SnipMark";
import { KeyCaps, OrbButton, PillButton, Toggle } from "./ui";

export function PrivacySetup({ settings, onDone }: { settings: Settings; onDone: (s: Settings) => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  const [welcome, setWelcome] = useState(true);
  const [mic, setMic] = useState(false);
  const [replay, setReplay] = useState(false);
  const [replace, setReplace] = useState(settings.general.replaceWindowsSnip || !settings.general.privacySetupDone);
  const [busy, setBusy] = useState(false);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  useLayoutEffect(() => {
    ref.current?.querySelector("h1")?.focus();
  }, [welcome]);

  async function finish() {
    setBusy(true);
    const next = structuredClone(settings);
    next.record.mic.enabled = mic;
    next.clips.mode = replay ? "games" : "off";
    next.general.replaceWindowsSnip = replace;
    next.general.privacySetupDone = true;
    try {
      onDone(await api.setSettings(next));
    } catch {
      setBusy(false);
    }
  }

  const options = [
    { icon: MicrophoneIcon, title: "Microphone", info: "Include your voice in recordings and replay clips.", value: mic, update: setMic },
    { icon: ClockCounterClockwiseIcon, title: "Instant replay", info: "Buffer the last " + settings.clips.seconds + " seconds of fullscreen apps and PC audio. Pause when you switch away.", value: replay, update: setReplay },
    { icon: KeyboardIcon, title: "Replace Windows Snipping Tool", info: "Use Snip for Win + Shift + S, Win + Shift + R and Print Screen. Manage Windows snipping links in Settings → General.", value: replace, update: setReplace },
  ];
  return (
    <dialog ref={ref} data-snip-modal aria-labelledby="privacy-title" onCancel={e => e.preventDefault()}
      className="privacy-setup m-auto max-h-[94vh] w-[464px] max-w-[94vw] overflow-y-auto rounded-[22px] border border-white/10 bg-surface p-6 text-fg shadow-2xl backdrop:bg-black/70">
      <div key={welcome ? "welcome" : "choices"} className="privacy-step" data-direction={welcome ? "back" : "forward"}>
      {welcome ? <>
        <div className="flex items-center gap-3">
          <SnipBadge size={42} />
          <h1 id="privacy-title" tabIndex={-1} className="text-[24px] font-semibold tracking-[-0.04em]">Welcome to Snip</h1>
        </div>
        <p className="mt-4 text-[13px] leading-relaxed text-fg-secondary">
          Close this window anytime. Snip stays in the system tray, ready for your next capture.
        </p>
        <div className="my-4 divide-y divide-white/[0.07] text-[13px]">
          <div className="flex items-center gap-3 py-3">
            <ScissorsIcon className="size-5 text-fg-secondary" />
            <span className="flex-1">Select an area to capture</span>
            <span className="text-fg-secondary">New snip</span>
          </div>
          <div className="flex items-center gap-3 py-3">
            <VideoCameraIcon className="size-5 text-fg-secondary" />
            <span className="flex-1">Start or stop recording</span>
            <KeyCaps label={settings.hotkeys.record.label} size="sm" />
          </div>
          <div className="flex items-center gap-3 py-3">
            <ImagesIcon className="size-5 text-fg-secondary" />
            <span className="flex-1">Resize gallery thumbnails</span>
            <KeyCaps label="Ctrl + Scroll" size="sm" />
          </div>
          <div className="flex items-center gap-3 py-3">
            <HardDrivesIcon className="size-5 text-fg-secondary" />
            <span className="flex-1">Find capture and save folders</span>
            <span className="text-fg-secondary">Settings → Storage</span>
          </div>
        </div>
      </> : <>
        <div className="mb-3 flex items-center gap-2 text-[12px] font-medium text-[#a8bdff]">
          <ShieldCheckIcon size={19} weight="duotone" /> Privacy & shortcuts
        </div>
        <h1 id="privacy-title" tabIndex={-1} className="text-[23px] font-semibold tracking-[-0.04em]">Choose what Snip can capture</h1>
        <p className="mt-1 text-[13px] text-fg-secondary">Change these choices anytime in Settings.</p>
        <div className="mt-4 divide-y divide-white/[0.07]">
          {options.map(({icon: Icon, title, info, value, update}) => (
            <div key={title} className="flex items-center gap-3 py-3.5">
              <Icon size={19} className="shrink-0 text-fg-secondary" />
              <div className="flex-1">
                <div className="text-[13px] font-medium">{title}</div>
                <div className="mt-1 text-[12px] leading-[1.45] text-fg-secondary">{info}</div>
              </div>
              <Toggle checked={value} label={title} onChange={update} disabled={busy} />
            </div>
          ))}
        </div>
      </>}
      </div>
      <footer className="mt-3 flex items-center gap-2">
        <span className="mr-auto text-xs text-fg-muted">Step {welcome ? 1 : 2} of 2</span>
        {welcome ? (
          <OrbButton size="xs" icon={ArrowRightIcon} label="Continue" onClick={() => setWelcome(false)} />
        ) : <>
          <PillButton variant="quiet" disabled={busy} onClick={() => setWelcome(true)}>Back</PillButton>
          <OrbButton size="xs" icon={CheckIcon} label={busy ? "Saving…" : "Open gallery"} disabled={busy} onClick={finish} />
        </>}
      </footer>
    </dialog>
  );
}
