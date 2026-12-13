import { useEffect, useRef, useState } from "react";

/** Keeps something mounted for `ms` after it closes, so it can play its way out. */
export function usePresence(open: boolean, ms: number): boolean {
  const [mounted, setMounted] = useState(open);
  if (open && !mounted) setMounted(true);
  useEffect(() => {
    if (open || !mounted) return;
    const t = window.setTimeout(() => setMounted(false), ms);
    return () => window.clearTimeout(t);
  }, [open, mounted, ms]);
  return mounted;
}

/** The latest value, for handlers that are made once. */
export function useLatest<T>(value: T) {
  const ref = useRef(value);
  ref.current = value;
  return ref;
}
