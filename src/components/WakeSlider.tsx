import { useEffect, useLayoutEffect, useRef, useState } from "react";

/* The site's Wake slider (components/wake-slider.tsx), stepped.

   A range with no thumb: a row of thin bars, solid up to the value and faint after it, with the reading beside them.
   Drag anywhere along it. Drag slowly and the bars simply fill; drag fast and every bar the value sweeps past springs
   up, taller the faster you went, and settles back — a wake left behind the hand.

   The heights change every frame, so they go straight onto each bar's transform from a ref. React renders when the
   value changes, and the frame loop runs only while some bar still has energy: at rest it costs nothing. */

const H = 18; // a bar at rest, px
const GAP = 4; // bar pitch minus its width
const BAR = 3;
const VALUE_RESERVE = 70; // gap + the reading
const clamp = (v: number, a: number, b: number) => Math.min(b, Math.max(a, v));

export function WakeSlider({
  value,
  onChange,
  min,
  max,
  step = 1,
  label,
  bars = 30,
  wake = 60,
  disabled = false,
  bipolar = false,
  defaultValue,
  display,
}: {
  value: number;
  onChange: (value: number) => void;
  min: number;
  max: number;
  /** value increment (default 1) */
  step?: number;
  label: string;
  /** how many bars make the track, at most */
  bars?: number;
  /** how high the wake rises, 0..100 */
  wake?: number;
  disabled?: boolean;
  /** light bars from 0 outward (for -12..+12 dB EQ) */
  bipolar?: boolean;
  /** double-click track or click reading to reset here */
  defaultValue?: number;
  /** the reading for a value */
  display: (value: number) => { text: string; unit: string };
}) {
  const shown = display(value);
  const root = useRef<HTMLDivElement | null>(null);
  const [fitBars, setFitBars] = useState<number | null>(null);

  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const measure = () => {
      const avail = el.clientWidth - VALUE_RESERVE;
      if (avail <= 0) return;
      const count = Math.floor((avail + GAP) / (BAR + GAP));
      setFitBars((prev) => (prev === count ? prev : count));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const n = Math.round(clamp(fitBars !== null ? Math.min(bars, fitBars) : bars, 6, 64));
  const span = Math.max(1, max - min);
  const track = useRef<HTMLDivElement | null>(null);
  const els = useRef<(HTMLSpanElement | null)[]>([]);
  const st = useRef({
    energy: new Float32Array(n),
    down: false,
    lastX: 0,
    lastT: 0,
    speed: 0,
    raf: 0,
    at: (value - min) / span,
  });
  const knob = useRef(wake);
  const report = useRef({ value, onChange });

  useEffect(() => {
    knob.current = wake;
    report.current = { value, onChange };
  });

  useEffect(() => {
    st.current.energy = new Float32Array(n);
    els.current.length = n;
  }, [n]);

  useEffect(() => {
    if (!st.current.down) st.current.at = clamp((value - min) / span, 0, 1);
  }, [value, min, span]);

  const loop = () => {
    const s = st.current;
    if (s.raf) return;
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) {
      s.energy.fill(0);
      return;
    }
    let prev = performance.now();
    const run = (now: number) => {
      const dt = Math.min(0.05, (now - prev) / 1000);
      prev = now;
      let live = false;
      const fall = Math.exp(-dt * 6.5);
      for (let i = 0; i < s.energy.length; i++) {
        s.energy[i] *= fall;
        if (s.energy[i] < 0.002) s.energy[i] = 0;
        else live = true;
        const b = els.current[i];
        if (b) b.style.transform = s.energy[i] ? `scaleY(${(1 + s.energy[i] * 1.6).toFixed(3)})` : "";
      }
      s.raf = live || s.down ? requestAnimationFrame(run) : 0;
    };
    s.raf = requestAnimationFrame(run);
  };

  useEffect(() => {
    const s = st.current;
    return () => cancelAnimationFrame(s.raf);
  }, []);

  const quantize = (f: number) => {
    const raw = min + f * span;
    const snapped = min + Math.round((raw - min) / step) * step;
    return clamp(snapped, min, max);
  };

  const to = (f: number, speed: number) => {
    if (disabled) return;
    const s = st.current;
    f = clamp(f, 0, 1);
    const from = s.at;
    s.at = f;
    const a = Math.round(from * (n - 1));
    const b = Math.round(f * (n - 1));
    const push = (1 - Math.exp(-speed / 900)) * (knob.current / 60);
    for (let i = Math.min(a, b); i <= Math.max(a, b); i++) s.energy[i] = Math.max(s.energy[i], push);
    const next = quantize(f);
    if (next !== report.current.value) report.current.onChange(next);
    loop();
  };

  const frac = (clientX: number) => {
    const r = track.current!.getBoundingClientRect();
    return (clientX - r.left) / r.width;
  };

  const lit = Math.round(((clamp(value, min, max) - min) / span) * (n - 1));
  const zeroBar = bipolar ? Math.round(((clamp(0, min, max) - min) / span) * (n - 1)) : 0;
  const canReset = !disabled && defaultValue !== undefined && value !== defaultValue;

  const isOn = (i: number) => {
    if (!bipolar) return i <= lit;
    return i >= Math.min(zeroBar, lit) && i <= Math.max(zeroBar, lit);
  };

  return (
    <div ref={root} className={`wks${disabled ? " pointer-events-none opacity-40" : ""}`}>
      <div
        ref={track}
        className="wks-track"
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-label={label}
        aria-disabled={disabled || undefined}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={value}
        aria-valuetext={`${shown.text}${shown.unit ? ` ${shown.unit}` : ""}`}
        style={{ width: n * (BAR + GAP) - GAP, height: H * 2.6 }}
        onDoubleClick={() => {
          if (canReset && defaultValue !== undefined) to((defaultValue - min) / span, 500);
        }}
        onPointerDown={(e) => {
          if (disabled) return;
          const s = st.current;
          try {
            e.currentTarget.setPointerCapture(e.pointerId);
          } catch {
            /* a scripted pointer */
          }
          s.down = true;
          s.lastX = e.clientX;
          s.lastT = performance.now();
          s.speed = 0;
          to(frac(e.clientX), 0);
        }}
        onPointerMove={(e) => {
          const s = st.current;
          if (!s.down || disabled) return;
          const now = performance.now();
          const dt = Math.max(0.008, (now - s.lastT) / 1000);
          const v = Math.abs(e.clientX - s.lastX) / dt;
          s.speed = s.speed * 0.5 + v * 0.5;
          s.lastX = e.clientX;
          s.lastT = now;
          to(frac(e.clientX), s.speed);
        }}
        onPointerUp={(e) => {
          const s = st.current;
          s.down = false;
          s.at = clamp((report.current.value - min) / span, 0, 1);
          try {
            e.currentTarget.releasePointerCapture(e.pointerId);
          } catch {
            /* never captured */
          }
        }}
        onPointerCancel={() => {
          st.current.down = false;
        }}
        onKeyDown={(e) => {
          if (disabled) return;
          let next: number | null = null;
          if (e.key === "ArrowRight" || e.key === "ArrowUp") next = value + step;
          if (e.key === "ArrowLeft" || e.key === "ArrowDown") next = value - step;
          if (e.key === "Home") next = min;
          if (e.key === "End") next = max;
          if (next === null) return;
          e.preventDefault();
          to((clamp(next, min, max) - min) / span, 600);
        }}
      >
        {Array.from({ length: n }, (_, i) => (
          <span
            key={i}
            ref={(b) => {
              els.current[i] = b;
            }}
            className="wks-bar"
            data-on={isOn(i) || undefined}
            style={{ height: bipolar && i === zeroBar ? H + 4 : H }}
          />
        ))}
      </div>
      {canReset ? (
        <button
          type="button"
          title="Reset to default"
          onClick={() => defaultValue !== undefined && to((defaultValue - min) / span, 500)}
          className="wks-value rounded-[4px] outline-none transition-colors hover:text-white focus-visible:ring-2 focus-visible:ring-white/30"
        >
          {shown.text}
          {shown.unit && <span className="wks-unit">{shown.unit}</span>}
        </button>
      ) : (
        <span className="wks-value" aria-hidden>
          {shown.text}
          {shown.unit && <span className="wks-unit">{shown.unit}</span>}
        </span>
      )}
    </div>
  );
}
