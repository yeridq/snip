import { CheckCircleIcon, CopyIcon, DownloadSimpleIcon, InfoIcon, TrashIcon } from "@phosphor-icons/react";
import { useCallback, useEffect, useRef, useState } from "react";

import { cn } from "@/lib/format";

export type ToastKind = "ok" | "saved" | "copied" | "deleted" | "info";
type Toast = { id: number; kind: ToastKind; text: string; leaving: boolean };

const ICONS = {
  ok: CheckCircleIcon,
  saved: DownloadSimpleIcon,
  copied: CopyIcon,
  deleted: TrashIcon,
  info: InfoIcon,
};

/** In-app results: "Saved 3 to Pictures\Screenshots", "Copied". A few at most, each gone after a moment. */
export function useToasts() {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const seq = useRef(0);
  const timers = useRef(new Map<number, number>());

  const dismiss = useCallback((id: number) => {
    setToasts((ts) => ts.map((t) => (t.id === id ? { ...t, leaving: true } : t)));
    window.setTimeout(() => setToasts((ts) => ts.filter((t) => t.id !== id)), 220);
  }, []);

  const push = useCallback(
    (kind: ToastKind, text: string) => {
      const id = ++seq.current;
      setToasts((ts) => [...ts.filter((t) => !t.leaving).slice(-2), { id, kind, text, leaving: false }]);
      timers.current.set(id, window.setTimeout(() => dismiss(id), 2600));
    },
    [dismiss],
  );

  useEffect(() => {
    const t = timers.current;
    return () => t.forEach((h) => window.clearTimeout(h));
  }, []);

  return { toasts, push, dismiss };
}

export function Toasts({
  toasts,
  bottom,
  onDismiss,
}: {
  toasts: Toast[];
  bottom: number;
  onDismiss: (id: number) => void;
}) {
  /* centred: over the gallery, and over the settings sheet when that is open (it is centred too) */
  return (
    <div
      aria-live="polite"
      className="pointer-events-none absolute inset-x-0 z-[60] flex flex-col items-center gap-2 px-4 transition-[bottom] duration-300 ease-glide"
      style={{ bottom }}
    >
      {toasts.map((t) => {
        const Glyph = ICONS[t.kind];
        return (
          <button
            key={t.id}
            type="button"
            role="status"
            onClick={() => onDismiss(t.id)}
            className={cn(
              "stroke-lit pointer-events-auto flex min-h-9 max-w-full items-center gap-2 rounded-pill bg-sunk-2/92 py-2 pl-3 pr-4 text-left text-[12.5px] leading-snug text-fg-secondary shadow-[0_14px_40px_rgba(0,0,0,0.7)] backdrop-blur-xl",
              t.leaving ? "toast-out" : "toast-in",
            )}
          >
            <Glyph
              className={cn(
                "size-4 shrink-0",
                t.kind === "deleted" || t.kind === "info" ? "text-fg-secondary" : "text-positive",
              )}
              weight={t.kind === "ok" ? "fill" : "bold"}
            />
            <span className="min-w-0 break-words">{t.text}</span>
          </button>
        );
      })}
    </div>
  );
}
