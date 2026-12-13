/* In-memory stand-in for the Rust backend, used when the UI runs in a plain browser (vite dev, screenshots).
 *
 *   ?empty=1          start with no captures
 *   ?recording=1      start in the middle of a recording
 *   ?game=1           a fullscreen game is in front (and has been for a while): instant replay "While gaming" runs
 *                     with a full buffer. From the console: __snipMock.game(true | false)
 *   ?replay=<mode>    start with settings.clips.mode = off | games | always
 *   ?hotkeyDelay=ms   how long capture_hotkey waits before the new shortcut is "pressed" (default 1500)
 *
 * Captures are fake screenshots drawn as SVG data URLs (any aspect: tall pages, phone shots, ultra-wide monitors),
 * plus a few recordings and instant-replay clips that all play one short WebM, made once in the background with a
 * canvas and MediaRecorder. */

import { friendlyAppName } from "./clipSource";
import { trackPlan } from "./tracks";
import type {
  AudioDevices,
  AudioExportFormat,
  AudioLevel,
  AudioPick,
  Capture,
  CaptureDisplay,
  CaptureKind,
  CaptureSources,
  CaptureWindow,
  DefaultSnipStatus,
  EventMap,
  EventName,
  Hotkey,
  HotkeyWhich,
  RecordingState,
  ReplayMode,
  ReplayState,
  Settings,
  SnipMode,
  SystemStatus,
} from "./types";

const params = new URLSearchParams(location.search);
const EMPTY = params.has("empty");
const RECORDING = params.has("recording");
const GAME = params.has("game");
const REPLAY_MODES: ReplayMode[] = ["off", "games", "always"];
const START_MODE = REPLAY_MODES.find((m) => m === params.get("replay")) ?? "games";
/** how long "the user" takes to press the new shortcut */
const HOTKEY_DELAY = Number(params.get("hotkeyDelay") ?? 1500);

const HOME = "C:\\Users\\Demo";
const CAPTURES_DIR = `${HOME}\\AppData\\Local\\Snip\\Captures`;

/* ── a little randomness that comes out the same every load ─────────────── */

function rng(seed: number) {
  let s = seed | 0;
  return () => {
    s = (s + 0x6d2b79f5) | 0;
    let t = Math.imul(s ^ (s >>> 15), 1 | s);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
type Rand = () => number;
const clamp = (v: number, a: number, b: number) => Math.min(b, Math.max(a, v));
const pick = <T,>(R: Rand, xs: readonly T[]): T => xs[Math.floor(R() * xs.length) % xs.length];

/* ── fake screenshots, drawn as SVG ─────────────────────────────────────── */

const n1 = (v: number) => Math.round(v * 10) / 10;
function rect(x: number, y: number, w: number, h: number, fill: string, rx = 0, op = 1): string {
  if (w <= 0 || h <= 0) return "";
  return `<rect x="${n1(x)}" y="${n1(y)}" width="${n1(w)}" height="${n1(h)}"${rx ? ` rx="${n1(rx)}"` : ""} fill="${fill}"${op < 1 ? ` opacity="${op}"` : ""}/>`;
}
function circle(cx: number, cy: number, r: number, fill: string, op = 1): string {
  return `<circle cx="${n1(cx)}" cy="${n1(cy)}" r="${n1(r)}" fill="${fill}"${op < 1 ? ` opacity="${op}"` : ""}/>`;
}
function lin(id: string, stops: [number, string][], x2 = 1, y2 = 1): string {
  return `<linearGradient id="${id}" x1="0" y1="0" x2="${x2}" y2="${y2}">${stops
    .map(([o, c]) => `<stop offset="${o}" stop-color="${c}"/>`)
    .join("")}</linearGradient>`;
}
function rad(id: string, cx: number, cy: number, r: number, stops: [number, string, number?][]): string {
  return `<radialGradient id="${id}" cx="${cx}" cy="${cy}" r="${r}">${stops
    .map(([o, c, a]) => `<stop offset="${o}" stop-color="${c}"${a !== undefined ? ` stop-opacity="${a}"` : ""}/>`)
    .join("")}</radialGradient>`;
}

const ACCENTS = ["#6d7cff", "#9a7bff", "#ffb37a", "#5b8dee", "#34d399", "#ec8cc2", "#f1948d", "#86a5fe"];
const CODE = ["#86a5fe", "#ec8cc2", "#f1948d", "#c798f2", "#80b876", "#d4d4d4", "#8b8b93"];
const HEROES: [string, string, string][] = [
  ["#5b6cff", "#9a7bff", "#ffb37a"],
  ["#1f8a70", "#34d399", "#bef264"],
  ["#ef6f6c", "#f6a07a", "#ffd6a5"],
  ["#2b59c3", "#5b8dee", "#a5c7f9"],
];

type Scene =
  | "editor"
  | "browser"
  | "browserDark"
  | "chat"
  | "sheet"
  | "landscape"
  | "article"
  | "dialog"
  | "desktop"
  | "chart"
  | "phone"
  | "strip"
  | "game";

function editor(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const top = clamp(h * 0.04, 18, 40);
  const side = Math.max(70, w * 0.17);
  const lh = clamp(h / 40, 9, 26);
  o.push(rect(0, 0, w, h, "#15161b"), rect(0, 0, w, top, "#1b1c22"));
  let tx = side;
  for (let i = 0; i < 3; i++) {
    const tw = clamp(w * 0.09, 50, 180);
    o.push(rect(tx, 0, tw, top, i === 0 ? "#15161b" : "#1b1c22"));
    o.push(rect(tx + tw * 0.16, top * 0.42, tw * 0.55, top * 0.18, i === 0 ? "#d4d4d4" : "#5c5c66", top * 0.09));
    tx += tw + 1;
  }
  o.push(rect(0, top, side, h - top, "#111217"));
  for (let y = top + lh; y < h - lh * 2; y += lh * 1.3) {
    const ind = Math.floor(R() * 3) * lh * 0.8;
    if (R() < 0.07) o.push(rect(0, y - lh * 0.4, side, lh * 1.25, "#1f2233"));
    o.push(rect(lh * 0.8 + ind, y, lh * 0.5, lh * 0.5, pick(R, CODE), 2, 0.8));
    o.push(rect(lh * 1.6 + ind, y, (side - lh * 2.6 - ind) * (0.4 + R() * 0.5), lh * 0.5, "#3a3c47", lh * 0.22));
  }
  const gx = side + lh * 2.4;
  for (let y = top + lh; y < h - lh * 1.6; y += lh * 1.4) {
    o.push(rect(side + lh * 0.6, y, lh * 0.9, lh * 0.5, "#34363f", lh * 0.15));
    if (R() < 0.12) continue;
    let x = gx + Math.floor(R() * 4) * lh * 1.4;
    const n = 1 + Math.floor(R() * 4);
    for (let k = 0; k < n && x < w - lh * 2; k++) {
      const sw = Math.min(lh * (2 + R() * 9), w - lh * 2 - x);
      o.push(rect(x, y, sw, lh * 0.55, pick(R, CODE), lh * 0.25));
      x += sw + lh * 0.6;
    }
  }
  o.push(rect(0, h - top * 0.7, w, top * 0.7, "#1b1c22"), rect(0, h - top * 0.7, side * 0.45, top * 0.7, "#5b6bf0"));
  return ["", o.join("")];
}

function browser(w: number, h: number, R: Rand, dark: boolean): [string, string] {
  const o: string[] = [];
  const [c1, c2, c3] = pick(R, HEROES);
  const bg = dark ? "#0e0f13" : "#f4f4f7";
  const card = dark ? "#17181e" : "#ffffff";
  const ink = dark ? "#e6e6ea" : "#1d1d24";
  const soft = dark ? "#3a3b44" : "#d9d9e1";
  const chrome = clamp(h * 0.06, 22, 60);
  const u = clamp(Math.min(w, h) / 40, 6, 30);
  o.push(rect(0, 0, w, h, bg), rect(0, 0, w, chrome, dark ? "#1a1b21" : "#e6e6ec"));
  o.push(rect(w * 0.18, chrome * 0.22, w * 0.5, chrome * 0.56, dark ? "#26272e" : "#ffffff", chrome * 0.28));
  for (let i = 0; i < 3; i++) o.push(circle(chrome * (0.5 + i * 0.55), chrome / 2, chrome * 0.12, dark ? "#3a3b44" : "#c7c7d1"));
  const nav = chrome + u * 1.2;
  o.push(circle(w * 0.07 + u * 0.6, nav + u * 0.6, u * 0.6, c1));
  for (let i = 0; i < 4; i++) o.push(rect(w * 0.55 + i * w * 0.09, nav + u * 0.35, w * 0.06, u * 0.5, soft, u * 0.25));
  const hy = nav + u * 2.6;
  const hh = Math.min(h * 0.36, w * 0.3);
  o.push(rect(w * 0.07, hy, w * 0.86, hh, "url(#hero)", u * 1.2));
  o.push(rect(w * 0.12, hy + hh * 0.3, w * 0.36, hh * 0.12, "#ffffff", hh * 0.06, 0.95));
  o.push(rect(w * 0.12, hy + hh * 0.5, w * 0.26, hh * 0.08, "#ffffff", hh * 0.04, 0.7));
  o.push(rect(w * 0.12, hy + hh * 0.68, w * 0.12, hh * 0.13, "#ffffff", hh * 0.065, 0.95));
  const cols = w > h * 1.2 ? 3 : 2;
  const gap = w * 0.02;
  const cw = (w * 0.86 - gap * (cols - 1)) / cols;
  for (let y = hy + hh + u * 2; y < h - u; y += cw * 0.78 + gap) {
    for (let c = 0; c < cols; c++) {
      const x = w * 0.07 + c * (cw + gap);
      const ch = Math.min(cw * 0.78, h - y - u);
      if (ch < u * 3) break;
      o.push(rect(x, y, cw, ch, card, u * 0.8));
      o.push(rect(x + u * 0.6, y + u * 0.6, cw - u * 1.2, ch * 0.55, pick(R, ACCENTS), u * 0.5, 0.75));
      o.push(rect(x + u * 0.6, y + ch * 0.55 + u * 1.2, cw * 0.6, u * 0.6, ink, u * 0.3, 0.85));
      o.push(rect(x + u * 0.6, y + ch * 0.55 + u * 2.3, cw * 0.4, u * 0.5, soft, u * 0.25));
    }
  }
  return [lin("hero", [[0, c1], [0.55, c2], [1, c3]], 1, 0.4), o.join("")];
}

function chat(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const u = clamp(Math.min(w, h) / 36, 6, 28);
  const side = w * 0.27;
  o.push(rect(0, 0, w, h, "#0f1014"), rect(0, 0, side, h, "#14151b"));
  for (let y = u * 1.2, i = 0; y < h - u * 2; y += u * 3.1, i++) {
    if (i === 1) o.push(rect(u * 0.4, y - u * 0.5, side - u * 0.8, u * 2.9, "#1f2130", u * 0.6));
    o.push(circle(u * 1.6, y + u * 0.95, u * 0.95, ACCENTS[i % ACCENTS.length], 0.9));
    o.push(rect(u * 3.1, y + u * 0.25, side * (0.35 + R() * 0.3), u * 0.55, "#d4d4d8", u * 0.27, 0.85));
    o.push(rect(u * 3.1, y + u * 1.15, side * (0.25 + R() * 0.35), u * 0.45, "#55565f", u * 0.22));
  }
  o.push(rect(side, 0, w - side, u * 3, "#121318"));
  o.push(circle(side + u * 1.5, u * 1.5, u * 0.8, ACCENTS[1]), rect(side + u * 2.8, u * 1.2, w * 0.15, u * 0.6, "#e4e4e7", u * 0.3));
  let y = u * 4.2;
  while (y < h - u * 6) {
    const me = R() < 0.45;
    const lines = 1 + Math.floor(R() * 3);
    const bw = (w - side) * (0.25 + R() * 0.32);
    const bh = u * (0.9 + lines * 0.95);
    const x = me ? w - u * 1.2 - bw : side + u * 1.2;
    o.push(rect(x, y, bw, bh, me ? "#5b6cff" : "#202229", u * 0.8));
    for (let l = 0; l < lines; l++) {
      const lw = (bw - u * 1.6) * (l === lines - 1 ? 0.55 + R() * 0.4 : 1);
      o.push(rect(x + u * 0.8, y + u * 0.6 + l * u * 0.95, lw, u * 0.45, "#ffffff", u * 0.22, me ? 0.85 : 0.6));
    }
    y += bh + u * 0.9;
  }
  o.push(rect(side + u, h - u * 3.4, w - side - u * 2, u * 2.4, "#1b1c23", u * 1.2));
  o.push(circle(w - u * 2.6, h - u * 2.2, u * 0.75, "#6d7cff"));
  return ["", o.join("")];
}

function sheet(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const u = clamp(Math.min(w, h) / 40, 6, 24);
  const top = u * 4.5;
  o.push(rect(0, 0, w, h, "#ffffff"), rect(0, 0, w, top, "#f3f3f5"), rect(0, top * 0.3, w, 1, "#e2e2e8"));
  for (let i = 0; i < 9; i++) o.push(rect(u + i * u * 2.2, top * 0.45, u * 1.4, u * 1.4, i % 3 === 0 ? "#1f9d55" : "#c9c9d2", u * 0.3, i % 3 === 0 ? 0.8 : 1));
  const rh = u * 1.4;
  const cw = u * 6.2;
  const head = u * 2.4;
  o.push(rect(0, top, w, rh, "#f0f0f3"), rect(0, top, head, h - top, "#f0f0f3"));
  for (let x = head; x < w; x += cw) o.push(rect(x, top, 1, h - top, "#e3e3e8"));
  for (let y = top + rh, r = 0; y < h; y += rh, r++) {
    o.push(rect(0, y, w, 1, "#e3e3e8"));
    for (let x = head, c = 0; x < w - cw * 0.3; x += cw, c++) {
      if (R() < 0.18 || r === 0) {
        if (r === 0) o.push(rect(x + u * 0.4, y + rh * 0.3, cw * 0.55, rh * 0.4, "#3f3f46", rh * 0.2, 0.75));
        continue;
      }
      if (c === 3 && R() < 0.5) o.push(rect(x + 1, y + 1, cw - 1, rh - 1, R() < 0.5 ? "#dcfce7" : "#fee2e2"));
      const num = c > 1;
      const tw = cw * (num ? 0.35 + R() * 0.25 : 0.4 + R() * 0.45);
      o.push(rect(num ? x + cw - u * 0.4 - tw : x + u * 0.4, y + rh * 0.32, tw, rh * 0.36, num ? "#52525b" : "#71717a", rh * 0.18, 0.8));
    }
  }
  const sx = head + cw * 2;
  const sy = top + rh * 4;
  o.push(`<rect x="${n1(sx)}" y="${n1(sy)}" width="${n1(cw)}" height="${n1(rh)}" fill="none" stroke="#1f9d55" stroke-width="${n1(Math.max(2, u * 0.18))}"/>`);
  return ["", o.join("")];
}

function landscape(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const skies: [string, string, string][] = [
    ["#141838", "#5a3d7a", "#f2a27a"],
    ["#0b1a3a", "#2b5c8a", "#9fd3e6"],
    ["#1a0f2e", "#7a2e5e", "#ff9e6d"],
  ];
  const [s1, s2, s3] = pick(R, skies);
  const defs =
    lin("sky", [[0, s1], [0.6, s2], [1, s3]], 0, 1) +
    rad("sun", 0.5, 0.5, 0.5, [[0, "#fff1d6", 1], [0.35, "#ffd9a8", 0.9], [1, "#ffb37a", 0]]);
  o.push(rect(0, 0, w, h, "url(#sky)"));
  for (let i = 0; i < 40; i++) o.push(circle(R() * w, R() * h * 0.45, Math.max(1, Math.min(w, h) * 0.002 * (0.5 + R())), "#ffffff", 0.3 + R() * 0.5));
  const sr = Math.min(w, h) * 0.22;
  const sx = w * (0.55 + R() * 0.2);
  o.push(`<circle cx="${n1(sx)}" cy="${n1(h * 0.6)}" r="${n1(sr * 1.8)}" fill="url(#sun)"/>`, circle(sx, h * 0.6, sr * 0.45, "#fff3df"));
  const layers = ["#3b2d5c", "#2a2048", "#1b1533", "#0d0b1a"];
  layers.forEach((col, li) => {
    const base = h * (0.55 + li * 0.12);
    const amp = h * (0.16 - li * 0.025);
    const steps = 8 + li * 3;
    let d = `M0 ${n1(h)} L0 ${n1(base)}`;
    for (let k = 1; k <= steps; k++) {
      const x = (k / steps) * w;
      const y = base - amp * (0.3 + R() * 0.9) + (k % 2 ? amp * 0.4 : 0);
      d += ` L${n1(x)} ${n1(y)}`;
    }
    d += ` L${n1(w)} ${n1(h)} Z`;
    o.push(`<path d="${d}" fill="${col}"/>`);
  });
  return [defs, o.join("")];
}

function article(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const u = clamp(w / 48, 6, 22);
  const x0 = w * 0.1;
  const cw = w * 0.8;
  const [c1, c2] = pick(R, HEROES);
  o.push(rect(0, 0, w, h, "#fbfbfc"), rect(0, 0, w, u * 3.2, "#ffffff"), rect(0, u * 3.2, w, 1, "#ececf1"));
  o.push(circle(x0 + u * 0.7, u * 1.6, u * 0.7, c1), rect(x0 + u * 2, u * 1.3, cw * 0.18, u * 0.6, "#27272a", u * 0.3));
  let y = u * 5.5;
  o.push(rect(x0, y, cw * 0.92, u * 1.4, "#18181b", u * 0.5), rect(x0, y + u * 2, cw * 0.6, u * 1.4, "#18181b", u * 0.5));
  y += u * 4.4;
  o.push(circle(x0 + u * 0.8, y + u * 0.8, u * 0.8, c2), rect(x0 + u * 2.2, y + u * 0.5, cw * 0.25, u * 0.6, "#a1a1aa", u * 0.3));
  y += u * 3;
  while (y < h - u * 3) {
    const roll = R();
    if (roll < 0.22) {
      const ih = Math.min(cw * (0.42 + R() * 0.2), h - y - u * 2);
      if (ih > u * 4) o.push(rect(x0, y, cw, ih, pick(R, ACCENTS), u * 0.8, 0.8));
      y += ih + u * 1.6;
    } else if (roll < 0.36) {
      o.push(rect(x0, y, cw * (0.35 + R() * 0.3), u * 1.0, "#27272a", u * 0.4));
      y += u * 2.2;
    } else {
      const lines = 3 + Math.floor(R() * 4);
      for (let l = 0; l < lines && y < h - u * 2; l++) {
        o.push(rect(x0, y, cw * (l === lines - 1 ? 0.3 + R() * 0.5 : 0.94 + R() * 0.06), u * 0.55, "#a1a1aa", u * 0.27, 0.75));
        y += u * 1.15;
      }
      y += u * 1.2;
    }
  }
  return ["", o.join("")];
}

function dialog(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const u = clamp(Math.min(w, h) / 16, 6, 28);
  const acc = pick(R, ["#6d7cff", "#5b8dee", "#9a7bff"]);
  o.push(rect(0, 0, w, h, "#1c1d22"), rect(0, 0, w, u * 1.6, "#232429"));
  o.push(rect(u * 0.7, u * 0.55, w * 0.25, u * 0.5, "#a1a1aa", u * 0.25, 0.8));
  o.push(circle(u * 1.9, u * 3.6, u * 1.1, acc, 0.9), rect(u * 1.55, u * 3.2, u * 0.7, u * 0.8, "#ffffff", u * 0.15, 0.9));
  o.push(rect(u * 3.7, u * 2.9, w * 0.45, u * 0.75, "#f4f4f5", u * 0.35));
  for (let l = 0; l < 3; l++) o.push(rect(u * 3.7, u * (4.2 + l * 0.9), (w - u * 5) * (l === 2 ? 0.5 : 0.95), u * 0.45, "#71717a", u * 0.22));
  const by = h - u * 2.4;
  o.push(rect(w - u * 9.2, by, u * 4, u * 1.6, "#2c2d33", u * 0.5), rect(w - u * 4.8, by, u * 4, u * 1.6, acc, u * 0.5));
  o.push(rect(w - u * 8.4, by + u * 0.6, u * 2.4, u * 0.4, "#d4d4d8", u * 0.2), rect(w - u * 4.0, by + u * 0.6, u * 2.4, u * 0.4, "#ffffff", u * 0.2));
  return ["", o.join("")];
}

function desktop(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const defs =
    rad("wp", 0.3, 0.25, 0.9, [[0, "#5866ee"], [0.45, "#241a5c"], [1, "#07070f"]]) +
    rad("wp2", 0.8, 0.85, 0.6, [[0, "#ff9e6d", 0.55], [1, "#ff9e6d", 0]]);
  o.push(rect(0, 0, w, h, "url(#wp)"), rect(0, 0, w, h, "url(#wp2)"));
  const tb = clamp(h * 0.05, 24, 60);
  const wins = w / h > 2.2 ? 3 : 2;
  for (let i = 0; i < wins; i++) {
    const ww = w * (wins === 3 ? 0.27 : 0.42);
    const wh = (h - tb) * (0.5 + R() * 0.2);
    const wx = w * (0.06 + i * (wins === 3 ? 0.31 : 0.46)) + R() * w * 0.02;
    const wy = (h - tb) * (0.1 + R() * 0.15);
    const tbh = clamp(wh * 0.07, 14, 36);
    o.push(rect(wx + 6, wy + 10, ww, wh, "#000000", 10, 0.35));
    o.push(rect(wx, wy, ww, wh, i % 2 ? "#f4f4f7" : "#16171c", 10), rect(wx, wy, ww, tbh, i % 2 ? "#e6e6ec" : "#1f2026", 10));
    o.push(rect(wx, wy + tbh - 10, ww, 10, i % 2 ? "#e6e6ec" : "#1f2026"));
    for (let y = wy + tbh * 1.8; y < wy + wh - tbh; y += tbh * 0.9) {
      o.push(rect(wx + tbh * 0.8, y, (ww - tbh * 1.6) * (0.3 + R() * 0.65), tbh * 0.35, i % 2 ? "#a1a1aa" : pick(R, CODE), tbh * 0.17, 0.85));
    }
  }
  o.push(rect(0, h - tb, w, tb, "#0d0e13", 0, 0.92));
  const icons = 7;
  const is = tb * 0.62;
  const ix = w / 2 - (icons * is * 1.35) / 2;
  for (let i = 0; i < icons; i++) o.push(rect(ix + i * is * 1.35, h - tb + (tb - is) / 2, is, is, i === 0 ? "#6d7cff" : ACCENTS[(i + 2) % ACCENTS.length], is * 0.25, i === 0 ? 1 : 0.85));
  o.push(rect(w - tb * 3.2, h - tb * 0.62, tb * 2.4, tb * 0.24, "#d4d4d8", tb * 0.12, 0.7));
  return [defs, o.join("")];
}

function chart(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const u = clamp(Math.min(w, h) / 36, 6, 26);
  const side = Math.max(u * 4, w * 0.14);
  o.push(rect(0, 0, w, h, "#0b0c10"), rect(0, 0, side, h, "#101117"));
  for (let i = 0; i < 6; i++) o.push(rect(u, u * (3 + i * 2), side - u * 2, u * 0.6, i === 1 ? "#e4e4e7" : "#3f3f46", u * 0.3, i === 1 ? 0.9 : 1));
  const x0 = side + u;
  const cw = w - side - u * 2;
  const k = cw > u * 30 ? 4 : 2;
  const kw = (cw - u * (k - 1)) / k;
  for (let i = 0; i < k; i++) {
    const x = x0 + i * (kw + u);
    o.push(rect(x, u, kw, u * 4.4, "#14151c", u * 0.7));
    o.push(rect(x + u * 0.8, u * 1.8, kw * 0.35, u * 0.5, "#71717a", u * 0.25));
    o.push(rect(x + u * 0.8, u * 2.8, kw * 0.55, u * 1.1, "#f4f4f5", u * 0.4));
    o.push(rect(x + kw - u * 3.4, u * 2.9, u * 2.4, u * 0.9, i % 2 ? "#3b1d1d" : "#112b1f", u * 0.45));
  }
  const cy = u * 6.4;
  const ch = h - cy - u;
  o.push(rect(x0, cy, cw, ch, "#14151c", u * 0.7));
  const bars = Math.max(6, Math.floor(cw / (u * 2.2)));
  const bw = (cw - u * 2) / bars;
  const pts: string[] = [];
  for (let i = 0; i < bars; i++) {
    const v = 0.25 + 0.55 * Math.abs(Math.sin(i * 0.55 + R())) + R() * 0.1;
    const bh = (ch - u * 3) * v;
    o.push(rect(x0 + u + i * bw + bw * 0.18, cy + ch - u - bh, bw * 0.64, bh, i === bars - 3 ? "#9a7bff" : "#6d7cff", Math.min(6, bw * 0.2), i === bars - 3 ? 1 : 0.75));
    pts.push(`${n1(x0 + u + i * bw + bw / 2)},${n1(cy + u * 2 + (ch - u * 4) * (0.15 + 0.5 * (1 - v) + R() * 0.1))}`);
  }
  o.push(`<polyline points="${pts.join(" ")}" fill="none" stroke="#ffb37a" stroke-width="${n1(Math.max(2, u * 0.22))}" stroke-linejoin="round" stroke-linecap="round"/>`);
  return ["", o.join("")];
}

function phone(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const u = w / 24;
  const [c1, c2, c3] = pick(R, HEROES);
  o.push(rect(0, 0, w, h, "#0f0f12"));
  o.push(rect(u, u * 0.7, u * 3, u * 0.6, "#e4e4e7", u * 0.3), rect(w - u * 4.2, u * 0.7, u * 3.2, u * 0.6, "#e4e4e7", u * 0.3));
  o.push(rect(u, u * 2.6, w * 0.4, u * 1.3, "#f4f4f5", u * 0.5));
  for (let i = 0; i < 5; i++) {
    o.push(circle(u * 2.6 + i * u * 4.6, u * 6.8, u * 1.9, [c1, c2, c3, "#5b8dee", "#ec8cc2"][i]));
    o.push(circle(u * 2.6 + i * u * 4.6, u * 6.8, u * 1.55, "#0f0f12"), circle(u * 2.6 + i * u * 4.6, u * 6.8, u * 1.3, "#2a2b31"));
  }
  let y = u * 10;
  while (y < h - u * 6) {
    o.push(circle(u * 1.8, y + u * 0.9, u * 0.9, pick(R, ACCENTS)), rect(u * 3.3, y + u * 0.6, w * 0.3, u * 0.6, "#e4e4e7", u * 0.3));
    const ih = Math.min(w * (0.75 + R() * 0.3), h - y - u * 9);
    if (ih > u * 4) o.push(rect(0, y + u * 2.4, w, ih, `url(#g${Math.floor(R() * 3)})`));
    y += u * 2.4 + Math.max(ih, 0) + u * 0.8;
    o.push(rect(u, y, w * 0.7, u * 0.55, "#a1a1aa", u * 0.27, 0.8), rect(u, y + u, w * 0.45, u * 0.55, "#71717a", u * 0.27, 0.8));
    y += u * 3;
  }
  o.push(rect(0, h - u * 4.4, w, u * 4.4, "#141418"));
  for (let i = 0; i < 5; i++) o.push(rect(u * 2.2 + i * (w - u * 4.4) / 4 - u * 0.7, h - u * 3, u * 1.4, u * 1.4, i === 0 ? "#f4f4f5" : "#52525b", u * 0.4));
  const defs =
    lin("g0", [[0, c1], [1, c2]]) + lin("g1", [[0, c2], [1, c3]]) + lin("g2", [[0, "#5b8dee"], [1, "#9a7bff"]]);
  return [defs, o.join("")];
}

function strip(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const u = h / 6;
  o.push(rect(0, 0, w, h, "#1a1b20"), rect(0, h - 2, w, 2, "#2a2b31"));
  let x = u;
  let i = 0;
  while (x < w - u * 3) {
    const big = R() < 0.3;
    const bw = big ? u * (6 + R() * 6) : u * 3;
    o.push(rect(x, u, bw, u * 4, i === 2 ? "#2d2336" : "#24252b", u * 0.8));
    o.push(rect(x + u * 0.9, u * 2.1, u * 1.2, u * 1.8 - u * 0.2, pick(R, ACCENTS), u * 0.35));
    if (big) o.push(rect(x + u * 2.6, u * 2.6, bw - u * 3.6, u * 0.8, "#d4d4d8", u * 0.4, 0.8));
    x += bw + u * 0.7;
    i++;
    if (R() < 0.15) {
      o.push(rect(x, u * 1.5, 2, u * 3, "#3a3b42"));
      x += u * 0.9;
    }
  }
  return ["", o.join("")];
}

/** a frame of a shooter at dusk: a skyline, a road, the HUD (what instant-replay clips are made of) */
function game(w: number, h: number, R: Rand): [string, string] {
  const o: string[] = [];
  const u = Math.min(w, h) / 40;
  const horizon = h * 0.56;
  const defs =
    lin("gsky", [[0, "#0c1430"], [0.62, "#3a4d8c"], [1, "#f2a46e"]], 0, 1) +
    lin("gground", [[0, "#2a2140"], [1, "#0c0a14"]], 0, 1) +
    rad("gsun", 0.5, 0.5, 0.5, [[0, "#ffe6bf", 1], [0.4, "#ffc58e", 0.55], [1, "#ffb37a", 0]]);
  o.push(rect(0, 0, w, horizon, "url(#gsky)"));
  for (let i = 0; i < 30; i++) o.push(circle(R() * w, R() * horizon * 0.5, Math.max(1, u * 0.06), "#ffffff", 0.25 + R() * 0.45));
  o.push(`<circle cx="${n1(w * (0.3 + R() * 0.4))}" cy="${n1(horizon)}" r="${n1(h * 0.3)}" fill="url(#gsun)"/>`);
  let ridge = `M0 ${n1(horizon)}`;
  for (let k = 0; k <= 14; k++) ridge += ` L${n1((k / 14) * w)} ${n1(horizon - h * (0.03 + R() * 0.08))}`;
  o.push(`<path d="${ridge} L${n1(w)} ${n1(horizon)} Z" fill="#262850"/>`);
  for (let i = 0; i < 7; i++) {
    const bw = w * (0.04 + R() * 0.08);
    const bh = h * (0.08 + R() * 0.2);
    const bx = R() * (w - bw);
    o.push(rect(bx, horizon - bh, bw, bh + h * 0.02, i % 2 ? "#18172e" : "#201d38"));
    for (let k = 0; k < 4; k++) {
      if (R() < 0.45) continue;
      o.push(rect(bx + bw * (0.15 + (k % 2) * 0.45), horizon - bh * (0.85 - Math.floor(k / 2) * 0.35), bw * 0.22, bh * 0.08, "#ffcf8a", 0, 0.55));
    }
  }
  o.push(rect(0, horizon, w, h - horizon, "url(#gground)"));
  o.push(
    `<path d="M${n1(w * 0.47)} ${n1(horizon)} L${n1(w * 0.12)} ${n1(h)} L${n1(w * 0.88)} ${n1(h)} L${n1(w * 0.53)} ${n1(horizon)} Z" fill="#15122a"/>`,
  );
  for (let k = 1; k < 6; k++) {
    const t = k / 6;
    const y = horizon + (h - horizon) * t * t;
    const s = 1 + t * 4;
    o.push(rect(w / 2 - u * 0.12 * s, y, u * 0.24 * s, (h - horizon) * 0.025 * s, "#f4d58d", 0, 0.7));
  }
  /* the HUD: crosshair, health, ammo, minimap, a kill feed */
  const cx = w / 2;
  const cy = h / 2;
  const arm = u * 0.9;
  const t = Math.max(1.5, u * 0.14);
  o.push(
    rect(cx - arm * 1.6, cy - t / 2, arm, t, "#ffffff", 0, 0.9),
    rect(cx + arm * 0.6, cy - t / 2, arm, t, "#ffffff", 0, 0.9),
    rect(cx - t / 2, cy - arm * 1.6, t, arm, "#ffffff", 0, 0.9),
    rect(cx - t / 2, cy + arm * 0.6, t, arm, "#ffffff", 0, 0.9),
  );
  /* health and ammo along the bottom middle, clear of the corners where the gallery puts its badges */
  o.push(rect(w * 0.36, h - u * 2.2, w * 0.2, u * 0.8, "#000000", u * 0.3, 0.45));
  o.push(rect(w * 0.36, h - u * 2.2, w * 0.2 * (0.4 + R() * 0.55), u * 0.8, "#34d399", u * 0.3, 0.9));
  o.push(rect(w * 0.58, h - u * 2.8, w * 0.06, u * 1.4, "#ffffff", u * 0.3, 0.9));
  const mr = Math.min(w, h) * 0.085;
  const mx = w - u * 1.2 - mr;
  const my = u * 1.2 + mr;
  o.push(circle(mx, my, mr, "#0b0d18", 0.72));
  o.push(`<circle cx="${n1(mx)}" cy="${n1(my)}" r="${n1(mr)}" fill="none" stroke="#ffffff" stroke-opacity="0.35" stroke-width="${n1(t)}"/>`);
  for (let i = 0; i < 4; i++) o.push(circle(mx + (R() - 0.5) * mr * 1.2, my + (R() - 0.5) * mr * 1.2, u * 0.22, i ? "#f87171" : "#6d7cff", 0.95));
  for (let i = 0; i < 3; i++) {
    const y = u * 1.2 + i * u * 1.1;
    o.push(rect(u * 1.2, y, w * (0.08 + R() * 0.05), u * 0.7, "#000000", u * 0.2, 0.4));
    o.push(rect(u * 1.5, y + u * 0.22, w * 0.05, u * 0.26, i === 0 ? "#ffb37a" : "#e4e4e7", u * 0.13, 0.85));
  }
  return [defs, o.join("")];
}

function draw(scene: Scene, w: number, h: number, seed: number): string {
  const R = rng(seed);
  const [defs, body] =
    scene === "game"
      ? game(w, h, R)
      : scene === "editor"
      ? editor(w, h, R)
      : scene === "browser"
        ? browser(w, h, R, false)
        : scene === "browserDark"
          ? browser(w, h, R, true)
          : scene === "chat"
            ? chat(w, h, R)
            : scene === "sheet"
              ? sheet(w, h, R)
              : scene === "landscape"
                ? landscape(w, h, R)
                : scene === "article"
                  ? article(w, h, R)
                  : scene === "dialog"
                    ? dialog(w, h, R)
                    : scene === "desktop"
                      ? desktop(w, h, R)
                      : scene === "chart"
                        ? chart(w, h, R)
                        : scene === "phone"
                          ? phone(w, h, R)
                          : strip(w, h, R);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}">${
    defs ? `<defs>${defs}</defs>` : ""
  }${body}</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

/* ── the fake library ──────────────────────────────────────────────────── */

type Spec = {
  /** 0 = today (then `at` is minutes ago), else days ago (then `at` is [hour, minute]) */
  day: number;
  at: number | [number, number];
  scene: Scene;
  w: number;
  h: number;
  video?: { fps: number; s: number; tracks: string[] };
  /** an instant-replay clip (needs `video`) */
  clip?: boolean;
  saved?: boolean;
  noThumb?: boolean;
};

const ALL3 = ["PC + Mic", "PC audio", "Mic"];
const SPECS: Spec[] = [
  { day: 0, at: 3, scene: "browser", w: 2560, h: 1440 },
  { day: 0, at: 18, scene: "editor", w: 1920, h: 1080, video: { fps: 60, s: 42, tracks: ALL3 } },
  { day: 0, at: 47, scene: "dialog", w: 480, h: 300, saved: true },
  { day: 0, at: 95, scene: "article", w: 900, h: 2600 },
  { day: 0, at: 160, scene: "chart", w: 1600, h: 900 },
  { day: 0, at: 240, scene: "landscape", w: 5120, h: 1440, saved: true },
  { day: 1, at: [21, 14], scene: "landscape", w: 2560, h: 1440, video: { fps: 144, s: 72, tracks: ["PC audio"] }, saved: true },
  { day: 1, at: [18, 3], scene: "chat", w: 1280, h: 800 },
  { day: 1, at: [16, 41], scene: "phone", w: 1080, h: 2340 },
  { day: 1, at: [11, 27], scene: "sheet", w: 1440, h: 900, noThumb: true },
  { day: 1, at: [9, 52], scene: "editor", w: 1920, h: 1200 },
  { day: 2, at: [22, 8], scene: "desktop", w: 3440, h: 1440 },
  { day: 2, at: [17, 30], scene: "dialog", w: 640, h: 420 },
  { day: 2, at: [15, 2], scene: "desktop", w: 1920, h: 1080, video: { fps: 30, s: 185, tracks: ALL3 } },
  { day: 2, at: [10, 45], scene: "browserDark", w: 1366, h: 768 },
  { day: 3, at: [19, 20], scene: "landscape", w: 1920, h: 1080, saved: true },
  { day: 3, at: [14, 11], scene: "article", w: 1200, h: 3400 },
  { day: 3, at: [9, 5], scene: "chart", w: 1000, h: 1000 },
  { day: 4, at: [16, 58], scene: "strip", w: 2400, h: 360 },
  { day: 4, at: [12, 33], scene: "chat", w: 1600, h: 1000 },
  { day: 6, at: [20, 40], scene: "chart", w: 1280, h: 720, video: { fps: 24, s: 18, tracks: [] } },
  { day: 6, at: [17, 15], scene: "editor", w: 2560, h: 1600 },
  { day: 6, at: [13, 2], scene: "browser", w: 1920, h: 1080, saved: true },
  { day: 6, at: [10, 20], scene: "phone", w: 1170, h: 2532 },
  { day: 12, at: [18, 44], scene: "landscape", w: 3840, h: 2160 },
  { day: 12, at: [15, 9], scene: "sheet", w: 1920, h: 1080 },
  { day: 12, at: [11, 51], scene: "dialog", w: 520, h: 340, saved: true },
  { day: 40, at: [20, 12], scene: "editor", w: 3840, h: 2160, video: { fps: 60, s: 9, tracks: ["Mic"] } },
  { day: 40, at: [16, 30], scene: "desktop", w: 2560, h: 1440, noThumb: true },
  { day: 40, at: [14, 3], scene: "article", w: 800, h: 2000 },
  { day: 40, at: [9, 47], scene: "chat", w: 1280, h: 720 },
  /* instant-replay clips (last, so the captures above keep their pictures) */
  { day: 0, at: 9, scene: "game", w: 2560, h: 1440, video: { fps: 60, s: 30, tracks: ALL3 }, clip: true },
  { day: 0, at: 64, scene: "game", w: 2560, h: 1440, video: { fps: 60, s: 30, tracks: ALL3 }, clip: true, saved: true },
  { day: 1, at: [22, 31], scene: "game", w: 1920, h: 1080, video: { fps: 144, s: 60, tracks: ["PC audio"] }, clip: true },
  { day: 1, at: [22, 2], scene: "game", w: 1920, h: 1080, video: { fps: 144, s: 15, tracks: ["PC audio"] }, clip: true },
  { day: 3, at: [21, 47], scene: "game", w: 3440, h: 1440, video: { fps: 120, s: 120, tracks: ALL3 }, clip: true },
];

const pad = (v: number) => String(v).padStart(2, "0");
const stamp = (d: Date) =>
  `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}`;

/** Mbps for a 1080p60 recording at each quality (the settings panel shows the same numbers). */
const MBPS = { low: 7, medium: 11, high: 16, ultra: 24 } as const;

function makeCapture(spec: Spec, seed: number, now: number): Capture {
  const d =
    spec.day === 0
      ? new Date(now - (spec.at as number) * 60_000 - seed * 1_000)
      : (() => {
          const x = new Date(now);
          x.setDate(x.getDate() - spec.day);
          const [hh, mm] = spec.at as [number, number];
          x.setHours(hh, mm, seed % 60, 0);
          return x;
        })();
  const art = draw(spec.scene, spec.w, spec.h, seed * 7919 + 17);
  const video = spec.video;
  const clip = !!(video && spec.clip);
  const id = `${clip ? "Clip" : video ? "Recording" : "Snip"} ${stamp(d)}`;
  const R = rng(seed);
  const savedTo = spec.saved
    ? [video ? `${HOME}\\Videos\\${id}.mp4` : `${HOME}\\Pictures\\Screenshots\\${id}.png`]
    : [];
  return {
    id,
    kind: video ? "video" : "image",
    // The real backend gives file paths; the mock hands out data URLs the UI can show directly. A video gets the
    // playable demo once makeDemoVideo() is done (until then it has the path the real file would have).
    path: video ? `${HOME}\\Videos\\Snip\\${clip ? "Clips\\" : ""}${id}.mp4` : art,
    thumb: spec.noThumb && !video ? null : art,
    createdMs: d.getTime(),
    width: spec.w,
    height: spec.h,
    bytes: video
      ? Math.round(((video.s * MBPS.high * 1_000_000) / 8) * (spec.h / 1080) * (0.85 + R() * 0.3))
      : Math.round(spec.w * spec.h * (0.16 + R() * 0.28)),
    // a clip is cut to its length; a recording stops wherever the hand did
    durationMs: video ? video.s * 1000 + (clip ? 0 : Math.floor(R() * 900)) : null,
    fps: video ? video.fps : null,
    audioTracks: video ? video.tracks : null,
    savedTo,
    clip,
  };
}

const now0 = Date.now();
let captures: Capture[] = EMPTY ? [] : SPECS.map((s, i) => makeCapture(s, i + 1, now0)).sort((a, b) => b.createdMs - a.createdMs);
let nextSeed = 100;

const SNIP_HOTKEY: Hotkey = { ctrl: false, alt: false, shift: true, win: true, vk: 0x53, label: "Win + Shift + S" };
const RECORD_HOTKEY: Hotkey = { ctrl: true, alt: false, shift: false, win: false, vk: 0xdd, label: "Ctrl + ]" };
const CLIP_HOTKEY: Hotkey = { ctrl: false, alt: true, shift: false, win: false, vk: 0x79, label: "Alt + F10" };

const DEFAULT_AUDIO: AudioPick = {
  enabled: true,
  deviceId: null,
  volume: 100,
  mono: false,
  noiseGateDb: null,
  highPass: false,
  bassDb: 0,
  trebleDb: 0,
  limiter: false,
};

const DEFAULT_PICTURE = { fps: 60, resolution: "native", quality: "high", codec: "h264", cursor: true } as const;

let settings: Settings = {
  hotkeys: { snip: SNIP_HOTKEY, record: RECORD_HOTKEY, clip: CLIP_HOTKEY, printScreen: true },
  capture: { copyToClipboard: true, showToast: true, defaultMode: "rect" },
  record: {
    ...DEFAULT_PICTURE,
    target: "monitor",
    systemAudio: { ...DEFAULT_AUDIO },
    mic: { ...DEFAULT_AUDIO, enabled: !params.has("setup") },
    mixedTrack: true,
    showControls: true,
  },
  clips: { ...DEFAULT_PICTURE, mode: params.has("setup") ? "off" : START_MODE, seconds: 30, sound: true, source: { kind: "auto" } },
  performance: { gameMode: true, gpuPriority: true },
  folders: {
    recordings: `${HOME}\\Videos\\Snip`,
    clips: `${HOME}\\Videos\\Snip\\Clips`,
    saveImages: `${HOME}\\Pictures\\Screenshots`,
    saveVideos: `${HOME}\\Videos`,
  },
  general: { startWithWindows: true, notificationsMuted: false, replaceWindowsSnip: !params.has("setup"), privacySetupDone: !params.has("setup") },
};

const DEVICES: AudioDevices = {
  outputs: [
    { id: "{0.0.0.00000000}.{a1}", name: "Headphones (HyperX Cloud III)", isDefault: true },
    { id: "{0.0.0.00000000}.{a2}", name: "Speakers (Realtek(R) Audio)", isDefault: false },
    { id: "{0.0.0.00000000}.{a3}", name: "LG ULTRAGEAR (NVIDIA High Definition Audio)", isDefault: false },
  ],
  inputs: [
    { id: "{0.0.1.00000000}.{b1}", name: "Microphone (HyperX Cloud III)", isDefault: true },
    { id: "{0.0.1.00000000}.{b2}", name: "Microphone Array (Realtek(R) Audio)", isDefault: false },
  ],
};

const STATUS: SystemStatus = {
  version: "0.1.5",
  capturesDir: CAPTURES_DIR,
};

let defaultSnip: DefaultSnipStatus = {
  applied: true,
  registeredExe: `${HOME}\\AppData\\Local\\Programs\\Snip\\snip.exe`,
  currentExe: `${HOME}\\AppData\\Local\\Programs\\Snip\\snip.exe`,
  screenclipDefault: true,
  screenclipHandler: "Snip",
  screensketchDefault: true,
  screensketchHandler: "Snip",
  appPathRegistered: true,
  windowsPrintScreenDisabled: true,
  snippingToolInstalled: false,
  hasBackup: true,
};

/* ── events ────────────────────────────────────────────────────────────── */

const listeners = new Map<string, Set<(payload: never) => void>>();

export function listen<K extends EventName>(name: K, cb: (payload: EventMap[K]) => void): () => void {
  const set = listeners.get(name) ?? new Set<(payload: never) => void>();
  listeners.set(name, set);
  const fn = cb as (payload: never) => void;
  set.add(fn);
  return () => {
    set.delete(fn);
  };
}

function emit<K extends EventName>(name: K, payload: EventMap[K]) {
  for (const cb of listeners.get(name) ?? []) {
    try {
      (cb as (p: EventMap[K]) => void)(structuredClone(payload));
    } catch (e) {
      console.error(`[mock] ${name} listener`, e);
    }
  }
}

/* ── the recorder ──────────────────────────────────────────────────────── */

let recording: RecordingState = { active: false, startedMs: null, elapsedMs: 0, micMuted: false, path: null };
let tick: number | undefined;

function beginRecording(startedMs: number) {
  const id = `Recording ${stamp(new Date(startedMs))}`;
  recording = { active: true, startedMs, elapsedMs: Date.now() - startedMs, micMuted: false, path: `${settings.folders.recordings}\\${id}.mp4` };
  emit("recording-state", recording);
  window.clearInterval(tick);
  tick = window.setInterval(() => {
    recording = { ...recording, elapsedMs: Date.now() - (recording.startedMs ?? Date.now()) };
    emit("recording-state", recording);
  }, 1000);
}

const RES_H: Record<Settings["record"]["resolution"], number> = {
  native: 1440,
  "2160p": 2160,
  "1440p": 1440,
  "1080p": 1080,
  "720p": 720,
  "480p": 480,
};

function finishRecording() {
  window.clearInterval(tick);
  if (!recording.active) return;
  const started = recording.startedMs ?? Date.now();
  const durationMs = Math.max(1000, Date.now() - started);
  const h = Math.min(1440, RES_H[settings.record.resolution]);
  const w = Math.round((h * 16) / 9);
  const id = `Recording ${stamp(new Date(started))}`;
  const art = draw("desktop", w, h, nextSeed++ * 104729);
  captures = [
    {
      id,
      kind: "video",
      path: demoVideoUrl ?? recording.path ?? `${settings.folders.recordings}\\${id}.mp4`,
      thumb: art,
      createdMs: started,
      width: w,
      height: h,
      bytes: Math.round(((durationMs / 1000) * MBPS[settings.record.quality] * 1_000_000 * (h / 1080)) / 8),
      durationMs,
      fps: settings.record.fps,
      audioTracks: trackPlan(settings),
      savedTo: [],
      clip: false,
    },
    ...captures,
  ];
  recording = { active: false, startedMs: null, elapsedMs: 0, micMuted: false, path: null };
  emit("recording-state", recording);
  emit("captures-changed", null);
}

if (RECORDING) beginRecording(Date.now() - 83_000);

/* ── instant replay ────────────────────────────────────────────────────── */

function mockAppIcon(letter: string, bg: string): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32"><rect width="32" height="32" rx="8" fill="${bg}"/><text x="16" y="21" text-anchor="middle" font-family="system-ui,sans-serif" font-size="16" font-weight="700" fill="#ffffff">${letter}</text></svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

const MOCK_DISPLAYS: CaptureDisplay[] = [
  {
    deviceName: "\\\\.\\DISPLAY1",
    label: "Display 1",
    width: 2560,
    height: 1440,
    x: 0,
    y: 0,
    primary: true,
    thumb: draw("desktop", 640, 360, 4101),
  },
  {
    deviceName: "\\\\.\\DISPLAY2",
    label: "Display 2",
    width: 1920,
    height: 1080,
    x: 2560,
    y: 180,
    primary: false,
    thumb: draw("chart", 640, 360, 4102),
  },
];

const MOCK_WINDOWS: CaptureWindow[] = [
  {
    hwnd: 10101,
    title: "Roblox",
    process: "RobloxPlayerBeta.exe",
    appName: "Roblox",
    width: 1720,
    height: 1080,
    minimized: false,
    fullscreen: true,
    thumb: draw("game", 640, 400, 4201),
    icon: mockAppIcon("R", "#4f63ff"),
  },
  {
    hwnd: 10102,
    title: "Snip — Workspace · Visual Studio Code",
    process: "Code.exe",
    appName: "VS Code",
    width: 1680,
    height: 1020,
    minimized: false,
    fullscreen: false,
    thumb: draw("editor", 640, 400, 4202),
    icon: mockAppIcon("C", "#2b7de9"),
  },
  {
    hwnd: 10103,
    title: "Dashboard — Microsoft Edge",
    process: "msedge.exe",
    appName: "Microsoft Edge",
    width: 1520,
    height: 940,
    minimized: false,
    fullscreen: false,
    thumb: draw("browserDark", 640, 400, 4203),
    icon: mockAppIcon("E", "#1995d4"),
  },
  {
    hwnd: 10104,
    title: "#general — Discord",
    process: "Discord.exe",
    appName: "Discord",
    width: 1360,
    height: 860,
    minimized: false,
    fullscreen: false,
    thumb: draw("chat", 640, 400, 4204),
    icon: mockAppIcon("D", "#5865f2"),
  },
  {
    hwnd: 10105,
    title: "Spotify Premium",
    process: "Spotify.exe",
    appName: "Spotify",
    width: 1200,
    height: 800,
    minimized: true,
    fullscreen: false,
    thumb: null,
    icon: mockAppIcon("S", "#1db954"),
  },
];

function mockCaptureSources(): CaptureSources {
  return { displays: clone(MOCK_DISPLAYS), windows: clone(MOCK_WINDOWS) };
}

/** a fullscreen game is in front: what "While gaming" waits for (?game=1, or __snipMock.game(true)) */
let gameInFront = GAME;
let replay: ReplayState = {
  mode: "off",
  running: false,
  seconds: 30,
  bufferedMs: 0,
  saving: false,
  monitor: null,
  sourceKind: "auto",
  waiting: null,
};
/** the moment the buffer counts from */
let replayFrom = 0;
let replayTick: number | undefined;

const buffered = () => (replay.running ? Math.min(replay.seconds * 1000, Date.now() - replayFrom) : 0);

/** Starts, stops or resizes the buffer to match the settings and what is in front. `full`: it has been running for a
 * while already (a game that was open before the window). */
function syncReplay(full = false) {
  const { mode, seconds, source } = settings.clips;
  let run = false;
  let monitor: string | null = null;
  let waiting: string | null = null;

  if (mode !== "off") {
    if (source.kind === "window") {
      const w =
        MOCK_WINDOWS.find((x) => x.hwnd === source.hwnd && x.process.toLowerCase() === source.process.toLowerCase());
      if (w && !w.minimized) {
        run = mode === "always" || (gameInFront && w.fullscreen);
        monitor = `${w.appName} · ${w.width}×${w.height}`;
      } else {
        waiting = `Waiting for ${friendlyAppName(source.process, source.title)}`;
      }
    } else if (source.kind === "display") {
      run = mode === "always" || (mode === "games" && gameInFront);
      if (run) {
        const d = MOCK_DISPLAYS.find((x) => x.deviceName === source.deviceName);
        if (d) monitor = d.label + " · " + d.width + "×" + d.height;
        else { run = false; waiting = "Waiting for the selected display"; }
      }
    } else {
      run = mode === "always" || (mode === "games" && gameInFront);
      if (run) {
        const d = MOCK_DISPLAYS[0];
        monitor = `${d.label} · ${d.width}×${d.height}`;
      }
    }
  }

  const targetChanged = monitor !== replay.monitor;
  if (run && (!replay.running || targetChanged)) replayFrom = Date.now() - (full ? seconds * 1000 : 0);
  // a longer clip fills on from what is kept; a shorter one is cut at once
  else if (run && seconds > replay.seconds) replayFrom = Date.now() - buffered();
  replay = {
    mode,
    running: run,
    seconds,
    bufferedMs: 0,
    saving: run && replay.saving,
    monitor,
    sourceKind: source.kind,
    waiting,
  };
  replay.bufferedMs = buffered();
  emit("replay-state", replay);
  window.clearInterval(replayTick);
  if (run)
    replayTick = window.setInterval(() => {
      replay = { ...replay, bufferedMs: buffered() };
      emit("replay-state", replay);
    }, 1000);
}

function addClip(ms: number) {
  const h = Math.min(1440, RES_H[settings.clips.resolution]);
  const w = Math.round((h * 16) / 9);
  const created = Date.now();
  const id = `Clip ${stamp(new Date(created))}`;
  captures = [
    {
      id,
      kind: "video",
      path: demoVideoUrl ?? `${settings.folders.clips}\\${id}.mp4`,
      thumb: draw("game", w, h, nextSeed++ * 7727),
      createdMs: created,
      width: w,
      height: h,
      bytes: Math.round(((ms / 1000) * MBPS[settings.clips.quality] * 1_000_000 * (h / 1080)) / 8),
      durationMs: ms,
      fps: settings.clips.fps,
      audioTracks: trackPlan(settings),
      savedTo: [],
      clip: true,
    },
    ...captures,
  ];
  emit("captures-changed", null);
}

syncReplay(GAME);

/* A real, playable video for the recordings and clips: a few seconds of canvas animation through MediaRecorder, made
 * once when the page is idle. Every fake video plays it (its poster is still its own). */
let demoVideoUrl: string | null = null;

async function makeDemoVideo(): Promise<string | null> {
  if (typeof MediaRecorder === "undefined") return null;
  const type = ["video/webm;codecs=vp9", "video/webm;codecs=vp8", "video/webm"].find((t) => MediaRecorder.isTypeSupported(t));
  if (!type) return null;
  const c = document.createElement("canvas");
  c.width = 640;
  c.height = 360;
  const g = c.getContext("2d");
  if (!g) return null;
  const rec = new MediaRecorder(c.captureStream(30), { mimeType: type, videoBitsPerSecond: 1_200_000 });
  const chunks: Blob[] = [];
  rec.ondataavailable = (e) => {
    if (e.data.size) chunks.push(e.data);
  };
  const stopped = new Promise<void>((res) => (rec.onstop = () => res()));
  rec.start();
  const t0 = performance.now();
  const DURATION = 3000;
  await new Promise<void>((res) => {
    const frame = () => {
      const t = (performance.now() - t0) / 1000;
      const bg = g.createLinearGradient(0, 0, 640, 360);
      bg.addColorStop(0, "#141838");
      bg.addColorStop(0.6, "#2a2160");
      bg.addColorStop(1, "#5a3d7a");
      g.fillStyle = bg;
      g.fillRect(0, 0, 640, 360);
      for (let i = 0; i < 5; i++) {
        g.fillStyle = ["#6d7cff", "#9a7bff", "#ffb37a", "#5b8dee", "#34d399"][i];
        g.globalAlpha = 0.85;
        const x = 70 + i * 110;
        const hh = 60 + 70 * Math.abs(Math.sin(t * 2 + i));
        g.fillRect(x, 300 - hh, 60, hh);
      }
      g.globalAlpha = 1;
      g.fillStyle = "#ffffff";
      g.beginPath();
      g.arc(320 + Math.cos(t * 2.1) * 180, 120 + Math.sin(t * 3.2) * 50, 14, 0, Math.PI * 2);
      g.fill();
      g.font = "600 22px ui-monospace, monospace";
      g.fillText(`Snip mock video · ${t.toFixed(1)}s`, 24, 40);
      if (performance.now() - t0 < DURATION) window.setTimeout(frame, 33);
      else res();
    };
    frame();
  });
  rec.stop();
  await stopped;
  return URL.createObjectURL(new Blob(chunks, { type: "video/webm" }));
}

const idle = (fn: () => void) =>
  typeof window.requestIdleCallback === "function"
    ? window.requestIdleCallback(fn, { timeout: 2500 })
    : window.setTimeout(fn, 1500);
idle(() => {
  makeDemoVideo()
    .then((url) => {
      if (!url) return;
      demoVideoUrl = url;
      captures = captures.map((c) => (c.kind === "video" ? { ...c, path: url } : c));
      emit("captures-changed", null);
    })
    .catch((e) => console.warn("[mock] no demo video", e));
});

/* ── settings ──────────────────────────────────────────────────────────── */

function keyName(vk: number): string {
  if ((vk >= 0x41 && vk <= 0x5a) || (vk >= 0x30 && vk <= 0x39)) return String.fromCharCode(vk);
  if (vk >= 0x70 && vk <= 0x87) return `F${vk - 0x6f}`;
  const names: Record<number, string> = {
    0x2c: "PrtScn",
    0xdb: "[",
    0xdd: "]",
    0xba: ";",
    0xbc: ",",
    0xbe: ".",
    0xbf: "/",
    0xc0: "`",
    0xde: "'",
    0xdc: "\\",
    0xbd: "-",
    0xbb: "=",
    0x20: "Space",
    0x2e: "Delete",
    0x2d: "Insert",
    0x24: "Home",
    0x23: "End",
    0x21: "PageUp",
    0x22: "PageDown",
  };
  return names[vk] ?? `Key ${vk}`;
}

function label(k: Hotkey): string {
  return [k.win && "Win", k.ctrl && "Ctrl", k.alt && "Alt", k.shift && "Shift", keyName(k.vk)].filter(Boolean).join(" + ");
}

const sameCombo = (a: Hotkey, b: Hotkey) =>
  a.vk === b.vk && a.ctrl === b.ctrl && a.alt === b.alt && a.shift === b.shift && a.win === b.win;

const HOTKEY_USE: Record<HotkeyWhich, string> = { snip: "to snip", record: "to record", clip: "to save clips" };
const WHICH: HotkeyWhich[] = ["snip", "record", "clip"];

function storeSettings(next: Settings): Settings {
  for (const a of WHICH)
    for (const b of WHICH) {
      if (a >= b || !sameCombo(next.hotkeys[a], next.hotkeys[b])) continue;
      // the one that changed now clashes with the one that was already there
      const kept = sameCombo(next.hotkeys[a], settings.hotkeys[a]) ? a : b;
      throw `That shortcut is already used ${HOTKEY_USE[kept]}.`;
    }
  for (const { fps } of [next.record, next.clips]) {
    if (![24, 30, 60, 120, 144, 240].includes(fps)) throw `Unsupported frame rate: ${fps}`;
  }
  if (![15, 30, 60, 120, 300].includes(next.clips.seconds)) throw `Unsupported clip length: ${next.clips.seconds} s`;
  if (!REPLAY_MODES.includes(next.clips.mode)) throw `Unknown instant replay mode: ${next.clips.mode}`;
  const s = structuredClone(next);
  for (const w of WHICH) s.hotkeys[w].label = label(s.hotkeys[w]);
  settings = s;
  syncReplay();
  return s;
}

/* ── mock audio monitor + track preview blobs ──────────────────────────── */

let monitorTick: number | undefined;
let monitorPhase = 0;

function mockLevel(pick: AudioPick, baseDb: number): AudioLevel | null {
  if (!pick.enabled) return null;
  const rawDb = clamp(baseDb, -60, 0);
  const gated = pick.noiseGateDb !== null && rawDb < pick.noiseGateDb;
  const volDb = pick.volume <= 0 ? -60 : 20 * Math.log10(pick.volume / 100);
  let peakDb = gated ? -60 : clamp(rawDb + volDb + (pick.bassDb + pick.trebleDb) * 0.15, -60, 0);
  if (pick.limiter && peakDb > -1.0) peakDb = -1.0;
  return { rawDb, peakDb, clipping: peakDb >= -0.5, gated };
}

function startMockMonitor() {
  if (monitorTick !== undefined) return;
  monitorTick = window.setInterval(() => {
    monitorPhase += 0.19;
    const sysBase = -20 + Math.sin(monitorPhase * 1.3) * 7 + Math.sin(monitorPhase * 3.1) * 4;
    const micBase = -28 + Math.sin(monitorPhase * 0.9 + 1.2) * 14 + Math.cos(monitorPhase * 2.4) * 5;
    emit("audio-levels", {
      system: mockLevel(settings.record.systemAudio, sysBase),
      mic: mockLevel(settings.record.mic, micBase),
    });
  }, 60);
}

function stopMockMonitor() {
  if (monitorTick !== undefined) {
    window.clearInterval(monitorTick);
    monitorTick = undefined;
  }
}

const mockTrackUrls = new Map<number, string>();
function mockTrackAudioUrl(index: number): string {
  const cached = mockTrackUrls.get(index);
  if (cached) return cached;
  // Tiny 3-second silent-ish soft WAV so <audio> syncs smoothly in browser mock mode.
  const sr = 8000;
  const secs = 3;
  const samples = sr * secs;
  const buf = new ArrayBuffer(44 + samples * 2);
  const v = new DataView(buf);
  const writeStr = (off: number, s: string) => {
    for (let i = 0; i < s.length; i++) v.setUint8(off + i, s.charCodeAt(i));
  };
  writeStr(0, "RIFF");
  v.setUint32(4, 36 + samples * 2, true);
  writeStr(8, "WAVEfmt ");
  v.setUint32(16, 16, true);
  v.setUint16(20, 1, true);
  v.setUint16(22, 1, true);
  v.setUint32(24, sr, true);
  v.setUint32(28, sr * 2, true);
  v.setUint16(32, 2, true);
  v.setUint16(34, 16, true);
  writeStr(36, "data");
  v.setUint32(40, samples * 2, true);
  const freq = [330, 440, 554][index % 3];
  for (let i = 0; i < samples; i++) {
    const env = Math.sin((i / samples) * Math.PI);
    v.setInt16(44 + i * 2, Math.round(Math.sin((2 * Math.PI * freq * i) / sr) * 1200 * env), true);
  }
  const url = URL.createObjectURL(new Blob([buf], { type: "audio/wav" }));
  mockTrackUrls.set(index, url);
  return url;
}

/* ── commands ──────────────────────────────────────────────────────────── */

let hotkeyTimer: number | undefined;
let hotkeyWhich: HotkeyWhich | null = null;
/** what "the user" presses for each shortcut */
const PRESSED: Record<HotkeyWhich, Hotkey> = {
  snip: { ctrl: true, alt: false, shift: true, win: false, vk: 0x58, label: "" },
  record: { ctrl: true, alt: false, shift: true, win: false, vk: 0x52, label: "" },
  clip: { ctrl: false, alt: true, shift: false, win: false, vk: 0x78, label: "" },
};

const sleep = (ms: number) => new Promise((r) => window.setTimeout(r, ms));
const clone = <T,>(v: T): T => structuredClone(v);
const arg = <T,>(args: Record<string, unknown> | undefined, key: string) => (args ?? {})[key] as T;

function newSnip(mode: SnipMode | null) {
  const R = rng(nextSeed * 31);
  const scenes: [Scene, number, number][] = [
    ["browser", 1920, 1080],
    ["dialog", 560, 360],
    ["chat", 1440, 900],
    ["editor", 2560, 1440],
    ["chart", 1200, 800],
  ];
  const [scene, w, h] = mode === "full" ? (["desktop", 2560, 1440] as const) : pick(R, scenes);
  const created = Date.now();
  const art = draw(scene, w, h, nextSeed++ * 6151);
  captures = [
    {
      id: `Snip ${stamp(new Date(created))}`,
      kind: "image",
      path: art,
      thumb: art,
      createdMs: created,
      width: w,
      height: h,
      bytes: Math.round(w * h * 0.3),
      durationMs: null,
      fps: null,
      audioTracks: null,
      savedTo: [],
      clip: false,
    },
    ...captures,
  ];
  emit("captures-changed", null);
}

function fileName(c: Capture) {
  return `${c.id}.${c.kind === "video" ? "mp4" : "png"}`;
}

export async function invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown> {
  await sleep(25 + Math.random() * 45);
  switch (cmd) {
    case "list_captures":
      return clone(captures);

    case "delete_captures": {
      const ids = new Set(arg<string[]>(args, "ids"));
      const before = captures.length;
      captures = captures.filter((c) => !ids.has(c.id));
      emit("captures-changed", null);
      return before - captures.length;
    }

    case "delete_all_captures": {
      const kind = arg<CaptureKind | null>(args, "kind");
      const before = captures.length;
      captures = kind ? captures.filter((c) => c.kind !== kind) : [];
      emit("captures-changed", null);
      return before - captures.length;
    }

    case "save_captures": {
      const ids = new Set(arg<string[]>(args, "ids"));
      const folder = arg<string | null>(args, "folder");
      const out: string[] = [];
      captures = captures.map((c) => {
        if (!ids.has(c.id)) return c;
        const dir = folder ?? (c.kind === "video" ? settings.folders.saveVideos : settings.folders.saveImages);
        let target = `${dir}\\${fileName(c)}`;
        for (let n = 2; c.savedTo.includes(target); n++) target = `${dir}\\${c.id} (${n}).${c.kind === "video" ? "mp4" : "png"}`;
        out.push(target);
        return { ...c, savedTo: [...c.savedTo, target] };
      });
      if (!out.length) throw "Nothing to save: those captures are gone.";
      emit("captures-changed", null);
      return out;
    }

    case "save_edited_image":
    case "trim_capture": {
      const c = captures.find((item) => item.id === args?.id);
      if (!c || !args) throw "Original unavailable";
      const tracks = args.tracks as number[] | null;
      const edited: Capture = {
        ...c, id: "Edited " + Date.now(), savedTo: [], createdMs: Date.now(),
        ...(c.kind === "image"
          ? { path: String(args.path), thumb: String(args.path), width: Number(args.width), height: Number(args.height), bytes: Number(args.bytes) }
          : { durationMs: Number(args.endMs) - Number(args.startMs), audioTracks: tracks?.map(i => c.audioTracks![i]) ?? c.audioTracks }),
      };
      captures = [edited, ...captures];
      emit("captures-changed", null);
      return edited;
    }

    case "copy_capture":
    case "open_capture":
    case "reveal_capture": {
      const id = arg<string>(args, "id");
      if (!captures.some((c) => c.id === id)) throw "That capture is gone.";
      console.info(`[mock] ${cmd}`, id);
      return null;
    }

    case "get_settings":
      return clone(settings);

    case "set_settings":
      return clone(storeSettings(arg<Settings>(args, "settings")));

    case "list_audio_devices":
      return clone(DEVICES);

    case "start_audio_monitor": {
      startMockMonitor();
      return null;
    }

    case "stop_audio_monitor": {
      stopMockMonitor();
      return null;
    }

    case "prepare_video_tracks": {
      const id = arg<string>(args, "id");
      const c = captures.find((x) => x.id === id);
      if (!c) throw "That capture is gone.";
      const n = c.audioTracks?.length ?? 0;
      return Array.from({ length: n }, (_, i) => mockTrackAudioUrl(i));
    }

    case "export_capture_video": {
      const id = arg<string>(args, "id");
      const tracks = arg<number[]>(args, "tracks");
      const folder = arg<string | null>(args, "folder");
      const c = captures.find((x) => x.id === id);
      if (!c) throw "That capture is gone.";
      const dir = folder ?? settings.folders.saveVideos;
      const labels = (c.audioTracks ?? []).filter((_, i) => tracks.includes(i));
      const full = tracks.length === (c.audioTracks?.length ?? 0);
      const suffix = full ? "" : labels.length ? ` (${labels.join(", ")})` : " (no audio)";
      const target = `${dir}\\${c.id}${suffix}.mp4`;
      captures = captures.map((x) => (x.id === id ? { ...x, savedTo: [...x.savedTo, target] } : x));
      emit("captures-changed", null);
      return target;
    }

    case "export_capture_audio": {
      const id = arg<string>(args, "id");
      const tracks = arg<number[]>(args, "tracks");
      const format = arg<AudioExportFormat>(args, "format");
      const folder = arg<string | null>(args, "folder");
      const c = captures.find((x) => x.id === id);
      if (!c) throw "That capture is gone.";
      if (!tracks.length) throw "Select at least one track to export.";
      const dir = folder ?? settings.folders.saveVideos;
      return tracks.map((i) => `${dir}\\${c.id} - ${c.audioTracks?.[i] ?? `Track ${i + 1}`}.${format}`);
    }

    case "copy_capture_with_tracks": {
      const id = arg<string>(args, "id");
      if (!captures.some((x) => x.id === id)) throw "That capture is gone.";
      console.info("[mock] copy_capture_with_tracks", id, arg<number[]>(args, "tracks"));
      return null;
    }

    case "apply_capture_tracks": {
      const id = arg<string>(args, "id");
      const tracks = arg<number[]>(args, "tracks");
      const c = captures.find((x) => x.id === id);
      if (!c) throw "That capture is gone.";
      const kept = tracks.map((i) => c.audioTracks?.[i] ?? `Track ${i + 1}`);
      const origN = Math.max(1, c.audioTracks?.length ?? 1);
      const updated: Capture = {
        ...c,
        audioTracks: kept,
        bytes: Math.max(1024, Math.round(c.bytes * (0.94 + 0.06 * (kept.length / origN)))),
      };
      captures = captures.map((x) => (x.id === id ? updated : x));
      emit("captures-changed", null);
      return clone(updated);
    }

    case "capture_hotkey": {
      const which = arg<HotkeyWhich>(args, "which");
      window.clearTimeout(hotkeyTimer);
      hotkeyWhich = which;
      // "the user presses" Ctrl + Shift + X (snip), Ctrl + Shift + R (record) or Alt + F9 (clip) after a moment
      hotkeyTimer = window.setTimeout(() => {
        hotkeyWhich = null;
        const hk = { ...PRESSED[which] };
        emit("hotkey-captured", { which, hotkey: { ...hk, label: label(hk) } });
      }, HOTKEY_DELAY);
      return null;
    }

    case "cancel_hotkey_capture": {
      window.clearTimeout(hotkeyTimer);
      if (hotkeyWhich) emit("hotkey-captured", { which: hotkeyWhich, hotkey: null });
      hotkeyWhich = null;
      return null;
    }

    case "start_snip": {
      const mode = arg<SnipMode | null>(args, "mode");
      console.info("[mock] start_snip: the overlay would open now", mode ?? settings.capture.defaultMode);
      window.setTimeout(() => newSnip(mode), 1400);
      return null;
    }

    case "start_recording": {
      if (recording.active) throw "Already recording.";
      const region = arg<boolean>(args, "region");
      if (region) window.setTimeout(() => beginRecording(Date.now()), 900);
      else beginRecording(Date.now());
      return null;
    }

    case "stop_recording":
      finishRecording();
      return null;

    case "get_recording_state":
      return clone(recording);

    case "set_mic_muted": {
      if (!recording.active) throw "Not recording.";
      recording = { ...recording, micMuted: arg<boolean>(args, "muted") };
      emit("recording-state", recording);
      return null;
    }

    case "check_update":
      if (params.get("update") === "offline") throw "Couldn’t reach GitHub. Try again later.";
      return params.has("update") ? "0.2.0" : null;
    case "uninstall_snip":
      await new Promise((resolve) => setTimeout(resolve, 500));
      if (params.get("uninstall") === "error") throw "Couldn’t start the uninstaller.";
      return null;
    case "install_update":
      await new Promise((resolve) => setTimeout(resolve, 600));
      if (params.get("update") === "error") throw "Update download failed. Try again later.";
      params.delete("update");
      return null;

    case "get_status":
      return clone(STATUS);

    case "get_default_snip_status":
      return clone(defaultSnip);

    case "apply_default_snip": {
      defaultSnip = {
        ...defaultSnip,
        applied: true,
        registeredExe: defaultSnip.currentExe,
        screenclipDefault: true,
        screenclipHandler: "Snip",
        screensketchDefault: true,
        screensketchHandler: "Snip",
        appPathRegistered: true,
        windowsPrintScreenDisabled: true,
        hasBackup: true,
      };
      if (!settings.general.replaceWindowsSnip) {
        settings = { ...settings, general: { ...settings.general, replaceWindowsSnip: true } };
        emit("settings-changed", settings);
      }
      return clone(defaultSnip);
    }

    case "restore_default_snip": {
      defaultSnip = {
        ...defaultSnip,
        applied: false,
        registeredExe: null,
        screenclipDefault: false,
        screenclipHandler: "Screen Snipping",
        screensketchDefault: false,
        screensketchHandler: "None",
        appPathRegistered: false,
        windowsPrintScreenDisabled: false,
        hasBackup: false,
      };
      if (settings.general.replaceWindowsSnip) {
        settings = { ...settings, general: { ...settings.general, replaceWindowsSnip: false } };
        emit("settings-changed", settings);
      }
      return clone(defaultSnip);
    }

    case "open_default_apps":
      console.info("[mock] open_default_apps");
      return null;

    case "remove_windows_snipping_tool": {
      defaultSnip = { ...defaultSnip, snippingToolInstalled: false };
      return clone(defaultSnip);
    }

    case "get_replay_state":
      return clone({ ...replay, bufferedMs: buffered() });

    case "list_capture_sources":
      return mockCaptureSources();

    case "save_clip": {
      if (!replay.running)
        throw settings.clips.mode === "off"
          ? "Instant replay is off. Turn it on in Settings → Clips."
          : replay.waiting
            ? `${replay.waiting} to open or unminimize.`
            : "Instant replay isn't running: no fullscreen game is in front.";
      if (replay.saving) throw "A clip is being saved already.";
      const ms = buffered();
      replay = { ...replay, saving: true, bufferedMs: ms };
      emit("replay-state", replay);
      window.setTimeout(() => {
        addClip(Math.max(1000, ms));
        replay = { ...replay, saving: false, bufferedMs: buffered() };
        emit("replay-state", replay);
      }, 1100);
      return null;
    }

    case "open_external":
      console.info("[mock] open_external", arg<string>(args, "target"));
      return null;

    default:
      throw `Unknown command: ${cmd}`;
  }
}

/* For poking at the UI from the devtools console (or a test): __snipMock.emit("focus-capture", { id }),
   __snipMock.game(true) (a fullscreen game comes to the front: "While gaming" starts buffering) */
(window as unknown as { __snipMock: unknown }).__snipMock = {
  emit,
  captures: () => clone(captures),
  settings: () => clone(settings),
  replay: () => clone({ ...replay, bufferedMs: buffered() }),
  game: (inFront: boolean) => {
    gameInFront = inFront;
    syncReplay();
  },
};

/** Stands in for the folder dialog: "the user picks D:\Shared\Snips". */
export async function pickFolder(defaultPath?: string): Promise<string | null> {
  console.info("[mock] folder picker opened at", defaultPath);
  await sleep(250);
  return "D:\\Shared\\Snips";
}
