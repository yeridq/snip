import { DownloadSimpleIcon } from "@phosphor-icons/react";
import { useEffect, useRef, useState, type CSSProperties } from "react";

import { cn } from "@/lib/format";
import { PillButton } from "./ui";

export type ConfirmSpec = {
  title: string;
  body: string;
  confirmLabel: string;
  update?: boolean;
  /** up to three pictures for the fan, newest first */
  posters: string[];
  run: () => Promise<void>;
};

/** A question before anything goes to the Recycle Bin: the site's card (age-gate rise, lit hairline, panel fill),
 * with the captures held up as the library's fan of cards. Enter confirms, Esc cancels. */
export function ConfirmDialog({ spec, onDone }: { spec: ConfirmSpec; onDone: () => void }) {
  const [busy, setBusy] = useState(false);
  const confirmRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    confirmRef.current?.focus();
  }, []);

  const go = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await spec.run();
    } finally {
      onDone();
    }
  };

  return (
    <div
      className="lib-in absolute inset-0 z-[70] grid place-items-center bg-black/65 p-6"
      onPointerDown={(e) => {
        if (e.target === e.currentTarget && !busy) onDone();
      }}
      onKeyDown={(e) => {
        if (e.key === "Escape" && !busy) {
          e.stopPropagation();
          onDone();
        }
      }}
    >
      <div
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="confirm-title"
        aria-describedby="confirm-body"
        className="age-in stroke-lit fill-panel w-full max-w-[400px] rounded-[22px] p-6 shadow-2xl shadow-black/70"
      >
        <div className="flex items-center gap-5">
          {spec.update ? (
            <span aria-hidden className="grid size-12 shrink-0 place-items-center rounded-2xl bg-[#8aa5fc]/15 text-[#a7bcff]">
              <DownloadSimpleIcon size={24} weight="bold" />
            </span>
          ) : (
            <CardFan posters={spec.posters} />
          )}
          <div className="min-w-0">
            <h3 id="confirm-title" className="text-[15px] font-semibold leading-snug text-fg">
              {spec.title}
            </h3>
            <p id="confirm-body" className="mt-1.5 text-[13px] leading-[1.6] text-fg-muted">
              {spec.body}
            </p>
          </div>
        </div>
        <div className="mt-6 flex justify-end gap-2.5">
          <PillButton variant="ghost" onClick={onDone} disabled={busy}>
            Cancel
          </PillButton>
          <PillButton ref={confirmRef} variant={spec.update ? "solid" : "danger"} onClick={() => void go()} disabled={busy}>
            {busy ? (spec.update ? "Updating…" : "Moving…") : spec.confirmLabel}
          </PillButton>
        </div>
      </div>
    </div>
  );
}

/** The library's fan (library-stack.tsx): up to three cards held like a hand, the first on top in the middle. */
function CardFan({ posters }: { posters: string[] }) {
  const slots = [
    { i: 2, rot: -12, x: -14 },
    { i: 1, rot: 12, x: 14 },
    { i: 0, rot: 0, x: 0 },
  ];
  return (
    <span aria-hidden className="fan-host relative ml-1 block h-[92px] w-[104px] shrink-0">
      {slots.map(({ i, rot, x }) => {
        const src = posters[i];
        return (
          <span
            key={i}
            className={cn(
              "fan-card absolute left-1/2 top-1/2 h-[78px] w-[56px] overflow-hidden rounded-[7px] border shadow-[0_6px_14px_rgba(0,0,0,0.55)]",
              src ? "border-white/40 bg-black" : "border-white/10 bg-white/[0.06]",
              !src && i !== 0 && "opacity-0",
            )}
            style={{ "--x": `${x}px`, "--r": `${rot}deg` } as CSSProperties}
          >
            {src && <img src={src} alt="" draggable={false} className="size-full object-cover" />}
          </span>
        );
      })}
    </span>
  );
}
