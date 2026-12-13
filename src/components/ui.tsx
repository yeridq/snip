import type { Icon } from "@phosphor-icons/react";
import { ArrowUpRightIcon, CaretDownIcon, WindowsLogoIcon } from "@phosphor-icons/react";
import {
  useEffect,
  type ButtonHTMLAttributes,
  type ComponentPropsWithRef,
  type CSSProperties,
  type ReactNode,
  type RefObject,
} from "react";

import { cn, keyCaps } from "@/lib/format";

/* ── uimaxx's OrbButton (the site's components/ui/orb-button.tsx): a dark lit pill with the aurora orb seated in the
   leading slot. The muted twin swaps the sphere for a flat chip, so a pair reads as one chosen and one not. "bar" is
   Snip's size for the 44px title bar. ─────────────────────────────────────────────────────────────────────────── */

const ORB_SIZES = {
  bar: {
    pill: "h-8 gap-2 rounded-[11px] py-1 pl-1 pr-3",
    orb: "size-6 rounded-[8px]",
    icon: "size-3",
    label: "text-[12.5px] tracking-[0.01em]",
  },
  xs: {
    pill: "h-9 gap-2 rounded-xl py-1 pl-1 pr-3",
    orb: "size-7 rounded-[9px]",
    icon: "size-3",
    label: "text-[13px] tracking-[0.01em]",
  },
  sm: {
    pill: "h-[47px] gap-2.5 rounded-2xl py-[5px] pl-[5px] pr-4",
    orb: "size-[37px] rounded-xl",
    icon: "size-3.5",
    label: "text-sm tracking-[0.01em]",
  },
};

export function OrbButton({
  label,
  icon: Glyph = ArrowUpRightIcon,
  glyph,
  size = "sm",
  muted = false,
  className,
  ...props
}: {
  label: string;
  icon?: Icon;
  /** something else in the orb's place (the record dot) */
  glyph?: ReactNode;
  size?: keyof typeof ORB_SIZES;
  muted?: boolean;
} & ButtonHTMLAttributes<HTMLButtonElement>) {
  const s = ORB_SIZES[size];
  return (
    <button
      type="button"
      className={cn(
        "stroke-lit fill-action inline-flex shrink-0 items-center interactive outline-none hover:brightness-110 focus-visible:ring-2 focus-visible:ring-white/40 disabled:pointer-events-none disabled:opacity-50",
        s.pill,
        className,
      )}
      {...props}
    >
      <span
        aria-hidden
        className={cn(
          "grid shrink-0 place-items-center",
          s.orb,
          muted ? "bg-white/[0.05]" : "bg-orb-tilt shadow-[0_1px_26px_rgba(100,123,176,0.5)]",
        )}
      >
        {glyph ?? <Glyph className={cn(s.icon, muted ? "text-fg/70" : "text-white")} weight="bold" />}
      </span>
      <span className={cn("whitespace-nowrap font-semibold leading-none", s.label, muted ? "text-fg/75" : "text-fg")}>
        {label}
      </span>
    </button>
  );
}

/* ── uimaxx's PillButton ──────────────────────────────────────────────────────────────────────────────────────── */

const PILL_VARIANTS = {
  solid: "bg-white text-sunk font-semibold hover:bg-white/90",
  ghost: "border border-white/[0.07] bg-white/[0.05] text-fg-secondary hover:bg-white/[0.08] hover:text-fg",
  quiet: "text-fg-secondary hover:text-fg",
  danger: "bg-negative text-[#1d0a0a] font-semibold hover:bg-negative/90",
};
const PILL_SIZES = {
  xs: "h-7 px-2.5 text-[12px]",
  sm: "h-8 px-3 text-xs",
  md: "h-9 px-4 text-[13px]",
};

export function PillButton({
  children,
  variant = "solid",
  size = "md",
  className,
  ...props
}: {
  variant?: keyof typeof PILL_VARIANTS;
  size?: keyof typeof PILL_SIZES;
} & ComponentPropsWithRef<"button">) {
  return (
    <button
      type="button"
      className={cn(
        "inline-flex shrink-0 items-center justify-center gap-1.5 rounded-pill leading-none interactive outline-none focus-visible:ring-2 focus-visible:ring-white/40 disabled:pointer-events-none disabled:opacity-50",
        PILL_VARIANTS[variant],
        PILL_SIZES[size],
        className,
      )}
      {...props}
    >
      {children}
    </button>
  );
}

/* ── the library viewer's Chip ────────────────────────────────────────────────────────────────────────────────── */

export function Chip({
  icon: Glyph,
  label,
  tone,
  pressed,
  className,
  ...props
}: {
  icon?: Icon;
  label: ReactNode;
  /** danger: armed, red; risky: neutral until hovered; ok: done, green */
  tone?: "danger" | "risky" | "ok";
  pressed?: boolean;
} & ButtonHTMLAttributes<HTMLButtonElement>) {
  return (
    <button
      type="button"
      aria-pressed={pressed}
      className={cn(
        "interactive inline-flex h-8 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-pill border px-3 text-[12px] outline-none focus-visible:ring-2 focus-visible:ring-white/40 disabled:pointer-events-none disabled:opacity-50",
        tone === "danger"
          ? "border-code-del/40 bg-code-del/10 text-code-del hover:bg-code-del/20"
          : tone === "ok"
            ? "border-code-add/30 bg-code-add/10 text-code-add"
            : tone === "risky"
              ? "border-white/[0.08] bg-white/[0.04] text-fg-secondary hover:border-code-del/40 hover:bg-code-del/10 hover:text-code-del"
              : pressed
                ? "border-white/[0.22] bg-white/[0.1] text-fg"
                : "border-white/[0.08] bg-white/[0.04] text-fg-secondary hover:border-white/[0.16] hover:bg-white/[0.08] hover:text-fg",
        className,
      )}
      {...props}
    >
      {Glyph && <Glyph className="size-3.5 shrink-0" weight={tone === "ok" ? "bold" : "regular"} />}
      {label}
    </button>
  );
}

/* ── a square icon button (window controls, gear, close) ──────────────────────────────────────────────────────── */

export function IconButton({
  label,
  children,
  className,
  ...props
}: { label: string; children: ReactNode } & ButtonHTMLAttributes<HTMLButtonElement>) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      className={cn(
        "interactive grid size-8 shrink-0 place-items-center rounded-[10px] text-fg-secondary outline-none hover:bg-white/[0.07] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/30 disabled:pointer-events-none disabled:opacity-40",
        className,
      )}
      {...props}
    >
      {children}
    </button>
  );
}

/* ── a switch: off is a flat chip, on is the orb ──────────────────────────────────────────────────────────────── */

export function Toggle({
  checked,
  onChange,
  label,
  disabled,
}: {
  checked: boolean;
  onChange: (on: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cn(
        "interactive relative inline-flex h-[22px] w-[38px] shrink-0 items-center rounded-pill p-[3px] outline-none focus-visible:ring-2 focus-visible:ring-white/40 disabled:pointer-events-none disabled:opacity-40",
        checked
          ? "bg-orb-tilt shadow-[0_0_18px_-5px_rgba(106,142,254,0.75),inset_0_1px_0_rgba(255,255,255,0.18)]"
          : "bg-white/[0.07] shadow-[inset_0_0_0_1px_rgba(255,255,255,0.08)]",
      )}
    >
      <span
        className={cn(
          "block size-4 rounded-full shadow-[0_1px_3px_rgba(0,0,0,0.55)] transition-[translate,background-color] duration-200 ease-snap",
          checked ? "translate-x-4 bg-white" : "translate-x-0 bg-fg-muted",
        )}
      />
    </button>
  );
}

/* ── a segmented control (the site's sign-in tabs) ────────────────────────────────────────────────────────────── */

export type SegOption<T> = { value: T; label: string; icon?: Icon; title?: string };

export function Segmented<T extends string | number>({
  value,
  options,
  onChange,
  label,
  className,
}: {
  value: T;
  options: SegOption<T>[];
  onChange: (v: T) => void;
  label: string;
  className?: string;
}) {
  return (
    <div
      role="radiogroup"
      aria-label={label}
      className={cn("grid gap-1 rounded-[12px] border border-white/[0.06] bg-white/[0.03] p-1", className)}
      style={{ gridTemplateColumns: `repeat(${options.length}, minmax(0, 1fr))` }}
    >
      {options.map((o) => {
        const on = o.value === value;
        const Glyph = o.icon;
        return (
          <button
            key={String(o.value)}
            type="button"
            role="radio"
            aria-checked={on}
            title={o.title}
            onClick={() => onChange(o.value)}
            className={cn(
              "interactive flex h-8 min-w-0 items-center justify-center gap-1.5 rounded-[9px] px-1.5 text-[12px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-white/30",
              on ? "bg-white/[0.1] text-fg shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]" : "text-fg-muted hover:text-fg-secondary",
            )}
          >
            {Glyph && <Glyph className="size-3.5 shrink-0" weight={on ? "fill" : "regular"} />}
            <span className="truncate">{o.label}</span>
          </button>
        );
      })}
    </div>
  );
}

/* ── a styled native select ───────────────────────────────────────────────────────────────────────────────────── */

export function Select({
  value,
  onChange,
  options,
  label,
  disabled,
}: {
  value: string;
  onChange: (v: string) => void;
  options: { value: string; label: string }[];
  label: string;
  disabled?: boolean;
}) {
  return (
    <span className={cn("relative block min-w-0", disabled && "opacity-40")}>
      <select
        value={value}
        onChange={(e) => onChange(e.target.value)}
        aria-label={label}
        disabled={disabled}
        className="h-9 w-full appearance-none truncate rounded-[10px] border border-white/[0.08] bg-white/[0.04] pl-3 pr-8 text-[12.5px] text-fg outline-none transition-colors hover:border-white/[0.14] focus-visible:border-white/[0.28] disabled:pointer-events-none [&>option]:bg-[#121214] [&>option]:text-fg"
      >
        {options.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </select>
      <CaretDownIcon
        className="pointer-events-none absolute right-2.5 top-1/2 size-3.5 -translate-y-1/2 text-fg-muted"
        weight="bold"
      />
    </span>
  );
}

/* ── key caps for a shortcut label: "Win + Shift + S" ─────────────────────────────────────────────────────────── */

export function KeyCaps({ label, size = "md", className }: { label: string; size?: "sm" | "md"; className?: string }) {
  return (
    <span className={cn("inline-flex items-center gap-1 align-middle", className)} aria-label={label}>
      {keyCaps(label).map((k, i) => (
        <kbd
          key={i}
          aria-hidden
          className={cn(
            "inline-grid place-items-center rounded-[7px] border border-white/[0.1] bg-white/[0.06] font-sans font-medium leading-none text-fg shadow-[inset_0_-1px_0_rgba(255,255,255,0.04),0_1px_0_rgba(0,0,0,0.7)]",
            size === "sm" ? "h-[22px] min-w-[22px] px-1.5 text-[11px]" : "h-6 min-w-6 px-1.5 text-[11.5px]",
          )}
        >
          {k === "Win" ? <WindowsLogoIcon className={size === "sm" ? "size-3" : "size-3.5"} weight="fill" /> : k}
        </kbd>
      ))}
    </span>
  );
}

/* ── the site's Gradient Glow Button light, held still until a hand is on it ──────────────────────────────────── */

export function GlowRing({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <span className={cn("glow-host group/glow relative inline-flex shrink-0 rounded-full p-[1.5px]", className)}>
      <span
        aria-hidden
        className="pointer-events-none absolute -inset-[2px] overflow-hidden rounded-[inherit] opacity-50 blur-[9px] transition-opacity duration-300 ease-snap group-hover/glow:opacity-100"
      >
        <span className="glow-ring" />
      </span>
      <span aria-hidden className="pointer-events-none absolute inset-0 overflow-hidden rounded-[inherit]">
        <span className="glow-ring" />
      </span>
      <span className="relative inline-flex rounded-[inherit]">{children}</span>
    </span>
  );
}

/* ── a pop-over menu (the site's settings dropdown look) ──────────────────────────────────────────────────────── */

/** Closes on a press outside `ref` or on Escape (which then goes no further). */
export function useDismiss(open: boolean, ref: RefObject<HTMLElement | null>, onClose: () => void) {
  useEffect(() => {
    if (!open) return;
    const down = (e: PointerEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) onClose();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("pointerdown", down, true);
    window.addEventListener("keydown", key, true);
    return () => {
      window.removeEventListener("pointerdown", down, true);
      window.removeEventListener("keydown", key, true);
    };
  }, [open, ref, onClose]);
}

export function MenuPopup({
  children,
  className,
  style,
}: {
  children: ReactNode;
  className?: string;
  style?: CSSProperties;
}) {
  return (
    <div
      role="menu"
      style={style}
      className={cn(
        "menu-pop stroke-lit absolute! z-50 w-[248px] rounded-[16px] bg-sunk-2/95 p-1.5 shadow-2xl shadow-black/60 backdrop-blur-xl",
        className,
      )}
    >
      {children}
    </div>
  );
}

export function MenuItem({
  icon: Glyph,
  label,
  hint,
  danger,
  onSelect,
  disabled,
}: {
  icon: Icon;
  label: string;
  hint?: ReactNode;
  danger?: boolean;
  onSelect: () => void;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      disabled={disabled}
      onClick={onSelect}
      className={cn(
        "flex h-8 w-full items-center gap-2.5 rounded-[9px] px-2 text-left text-[12.5px] outline-none transition-colors disabled:pointer-events-none disabled:opacity-40",
        danger
          ? "text-code-del hover:bg-code-del/10 focus-visible:bg-code-del/10"
          : "text-fg-secondary hover:bg-white/[0.06] hover:text-fg focus-visible:bg-white/[0.06] focus-visible:text-fg",
      )}
    >
      <Glyph className={cn("size-[15px] shrink-0", danger ? "text-code-del" : "text-fg-muted")} />
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {hint && <span className="shrink-0 text-[11px] text-fg-muted">{hint}</span>}
    </button>
  );
}

export const MenuDivider = () => <div className="mx-1 my-1 h-px bg-white/[0.06]" />;

export const MenuLabel = ({ children }: { children: ReactNode }) => (
  <p className="px-2 pb-1 pt-1.5 text-[10px] font-medium uppercase tracking-[0.12em] text-fg-muted">{children}</p>
);
