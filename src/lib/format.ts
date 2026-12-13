import type { Capture } from "./types";

/** Joins class names, skipping the falsy ones. */
export const cn = (...xs: Array<string | false | null | undefined>) => xs.filter(Boolean).join(" ");

/** Bytes the way Explorer shows them (1024-based, KB/MB/GB). */
export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v >= 100 ? Math.round(v) : v.toFixed(1).replace(/\.0$/, "")} ${units[i]}`;
}

/** 0:42, 3:05, 1:02:03 */
export function formatDuration(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}

const startOfDay = (t: number) => {
  const d = new Date(t);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
};

/** Whole calendar days between two instants (DST-safe). */
function daysBetween(a: number, b: number): number {
  return Math.round((startOfDay(a) - startOfDay(b)) / 86_400_000);
}

const timeFmt = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const weekdayFmt = new Intl.DateTimeFormat(undefined, { weekday: "long" });
const dateFmt = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "long" });
const dateYearFmt = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "long", year: "numeric" });

/** Today, Yesterday, Monday … (the last week), then dates. */
export function dayLabel(t: number, now = Date.now()): string {
  const ago = daysBetween(now, t);
  if (ago <= 0) return "Today";
  if (ago === 1) return "Yesterday";
  if (ago < 7) return weekdayFmt.format(t);
  return new Date(t).getFullYear() === new Date(now).getFullYear() ? dateFmt.format(t) : dateYearFmt.format(t);
}

export const formatTime = (t: number) => timeFmt.format(t);

/** "Today, 10:42" */
export const formatWhen = (t: number, now = Date.now()) => `${dayLabel(t, now)}, ${formatTime(t)}`;

export type DayGroup = { key: string; label: string; items: Capture[]; bytes: number };

/** Captures (newest first) grouped by calendar day. */
export function groupByDay(items: Capture[], now = Date.now()): DayGroup[] {
  const groups: DayGroup[] = [];
  let cur: DayGroup | null = null;
  for (const c of items) {
    const key = String(startOfDay(c.createdMs));
    if (!cur || cur.key !== key) {
      cur = { key, label: dayLabel(c.createdMs, now), items: [], bytes: 0 };
      groups.push(cur);
    }
    cur.items.push(c);
    cur.bytes += c.bytes;
  }
  return groups;
}

/** 1080p, 1440p, 4K… for a video's height, else W × H. */
export function resolutionLabel(w: number, h: number): string {
  const short = Math.min(w, h);
  if (short === 2160) return "4K";
  if ([480, 720, 1080, 1440].includes(short)) return `${short}p`;
  return `${w} × ${h}`;
}

/** A folder the way people say it: "Pictures\Screenshots", "Videos" (inside the user's profile), "D:\Shared\Snips",
 * "…\Clips\2026" (deep elsewhere). */
export function shortFolder(path: string): string {
  const clean = path.replace(/[\\/]+$/, "");
  const home = clean.match(/^[a-z]:[\\/]users[\\/][^\\/]+[\\/](.+)$/i);
  const parts = (home ? home[1] : clean).split(/[\\/]/).filter(Boolean);
  if (home) return parts.slice(-2).join("\\");
  if (parts.length <= 3) return parts.length === 1 ? `${parts[0]}\\` : parts.join("\\");
  return `…\\${parts.slice(-2).join("\\")}`;
}

/** The folder a file path sits in. */
export const parentFolder = (path: string) => path.replace(/[\\/][^\\/]*$/, "");

/** "Saved 3 to Pictures\Screenshots", "Saved 2 to Pictures\Screenshots and Videos" */
export function savedText(paths: string[]): string {
  const folders = [...new Set(paths.map((p) => shortFolder(parentFolder(p))))];
  const where = folders.length <= 1 ? folders[0] ?? "" : `${folders.slice(0, -1).join(", ")} and ${folders.at(-1)}`;
  return paths.length === 1 ? `Saved to ${where}` : `Saved ${paths.length} to ${where}`;
}

export const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** What the gallery shows: everything, screenshots, recordings (videos that aren't clips) or clips. */
export type Tab = "all" | "image" | "video" | "clip";
export type CaptureTab = Exclude<Tab, "all">;
export const captureTab = (c: Capture): CaptureTab => c.clip ? "clip" : c.kind;

export function inTab(c: Capture, tab: Tab): boolean {
  return tab === "all" || captureTab(c) === tab;
}

export type StorageUsage = Record<Tab, { count: number; bytes: number }>;

export function captureUsage(items: Capture[]): StorageUsage {
  const usage: StorageUsage = {
    all: { count: items.length, bytes: 0 },
    image: { count: 0, bytes: 0 },
    video: { count: 0, bytes: 0 },
    clip: { count: 0, bytes: 0 },
  };
  for (const capture of items) {
    const bucket = usage[captureTab(capture)];
    bucket.count++;
    bucket.bytes += capture.bytes;
    usage.all.bytes += capture.bytes;
  }
  return usage;
}

/** "screenshot", "recording" or "clip" for one capture. */
export const nounOf = (c: Capture) => (c.clip ? "clip" : c.kind === "video" ? "recording" : "screenshot");

/** "screenshot", "recording", "clip" or "capture" (a mix) for a set of captures. */
export function nounFor(items: Capture[]): string {
  const nouns = new Set(items.map(nounOf));
  return nouns.size === 1 ? [...nouns][0] : "capture";
}

/** A span of time the way people say it: "15 s", "1 min", "5 min"; an odd one in between as "1:15". */
export function formatSeconds(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  if (s < 60) return `${s} s`;
  if (s % 60 === 0) return `${s / 60} min`;
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/** Hotkey label → key caps: "Win + Shift + S" → ["Win", "Shift", "S"]. */
export const keyCaps = (label: string) =>
  label
    .split(" + ")
    .map((k) => k.trim())
    .filter(Boolean);
