import type { CSSProperties } from "react";

/** Snip's mark: the Studio mark (a rounded frame, stroke 2, a dot) with its frame broken into a selection's four
 * corners and the dot grown into the thing captured. Drawn in currentColor so it reads on any finish. */
export function SnipMark({ className, style }: { className?: string; style?: CSSProperties }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" aria-hidden className={className} style={style}>
      <g stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
        <path d="M2.75 9.25V7.75a5 5 0 0 1 5-5h1.5" />
        <path d="M14.75 2.75h1.5a5 5 0 0 1 5 5v1.5" />
        <path d="M21.25 14.75v1.5a5 5 0 0 1-5 5h-1.5" />
        <path d="M9.25 21.25h-1.5a5 5 0 0 1-5-5v-1.5" />
      </g>
      <rect x="8" y="8" width="8" height="8" rx="2.6" fill="currentColor" />
    </svg>
  );
}

/** The mark seated on the aurora orb, as the app shows itself. */
export function SnipBadge({ size = 24, className }: { size?: number; className?: string }) {
  return (
    <span
      className={`bg-orb grid shrink-0 place-items-center text-on-brand shadow-[0_0_18px_-4px_rgba(122,133,235,0.65),inset_0_1px_0_rgba(255,255,255,0.25)] ${className ?? ""}`}
      style={{ width: size, height: size, borderRadius: Math.round(size * 0.31) }}
    >
      <SnipMark style={{ width: size * 0.66, height: size * 0.66 }} />
    </span>
  );
}
