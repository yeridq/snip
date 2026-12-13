import { useEffect, useRef } from "react";

/* The site's backdrop (components/data-pixel-arc.tsx), held still: the same hard pixel mosaic cut into an arc, with
   the same curve (|x|^1.8, flatter across the top, falling away at the shoulders) and the same wave added into the
   intensity, evaluated once at time zero on a 2D canvas instead of every frame in a shader. It draws when it mounts
   and again only when its size changes. No loop, no GPU context kept alive. */

type RGB = [number, number, number];
const hex = (h: string): RGB => [parseInt(h.slice(1, 3), 16), parseInt(h.slice(3, 5), 16), parseInt(h.slice(5, 7), 16)];

export function PixelArc({
  className,
  base = "#5866ee",
  accent = "#8f86ff",
  highlight = "#f1eeff",
  density = 89,
  dotSize = 0.69,
  center = 0.4,
  drop = 0.9,
  thickness = 0.35,
  falloff = 2.5,
  opacity = 1,
}: {
  className?: string;
  base?: string;
  accent?: string;
  highlight?: string;
  density?: number;
  dotSize?: number;
  center?: number;
  drop?: number;
  thickness?: number;
  falloff?: number;
  opacity?: number;
}) {
  const ref = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const cb = hex(base);
    const ca = hex(accent);
    const ch = hex(highlight);
    let pending = 0;

    const draw = () => {
      pending = 0;
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const w = canvas.clientWidth;
      const h = canvas.clientHeight;
      if (w < 2 || h < 2) return;
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
      const g = canvas.getContext("2d");
      if (!g) return;
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, w, h);
      const pitch = Math.min(w, h) / density;
      const side = pitch * dotSize;
      const cols = Math.ceil(w / pitch);
      const rows = Math.ceil(h / pitch);
      for (let cy = 0; cy < rows; cy++) {
        const y = (cy + 0.5) * pitch;
        for (let cx = 0; cx < cols; cx++) {
          const x = (cx + 0.5) * pitch;
          const nx = (x / w) * 2 - 1;
          const curveY = h * center + Math.pow(Math.abs(nx), 1.8) * h * drop;
          let i = Math.max(0, 1 - Math.abs(y - curveY) / Math.max(h * thickness, 1));
          if (i <= 0.01) continue;
          // the wave, frozen at t = 0: added, not multiplied, so it scatters live pixels past the band's edge
          i = Math.min(1, Math.max(0, i + Math.sin(nx * 4) * 0.1 + Math.cos(y * 0.01) * 0.1));
          i *= Math.max(0, 1 - Math.pow(Math.abs(nx), falloff));
          if (i <= 0.02) continue;
          const mid = Math.pow(i, 1.5);
          const core = i * i * i;
          const r = Math.min(255, cb[0] * i * 0.35 + ca[0] * mid * 0.95 + ch[0] * core * 0.35);
          const gg = Math.min(255, cb[1] * i * 0.35 + ca[1] * mid * 0.95 + ch[1] * core * 0.35);
          const b = Math.min(255, cb[2] * i * 0.35 + ca[2] * mid * 0.95 + ch[2] * core * 0.35);
          g.fillStyle = `rgba(${r | 0},${gg | 0},${b | 0},${(i * opacity).toFixed(3)})`;
          g.fillRect(x - side / 2, y - side / 2, side, side);
        }
      }
    };

    draw();
    const ro = new ResizeObserver(() => {
      if (!pending) pending = requestAnimationFrame(draw);
    });
    ro.observe(canvas);
    return () => {
      ro.disconnect();
      cancelAnimationFrame(pending);
    };
  }, [base, accent, highlight, density, dotSize, center, drop, thickness, falloff, opacity]);

  return <canvas ref={ref} aria-hidden className={className} />;
}
