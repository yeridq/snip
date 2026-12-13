import type { ClipSource } from "./types";

const FRIENDLY_PROCESS: Record<string, string> = {
  robloxplayerbeta: "Roblox",
  robloxstudiobeta: "Roblox Studio",
  msedge: "Microsoft Edge",
  chrome: "Google Chrome",
  firefox: "Firefox",
  brave: "Brave",
  opera: "Opera",
  opera_gx: "Opera",
  discord: "Discord",
  discordptb: "Discord PTB",
  discordcanary: "Discord Canary",
  code: "VS Code",
  cursor: "Cursor",
  windowsterminal: "Terminal",
  explorer: "File Explorer",
  obs64: "OBS Studio",
  spotify: "Spotify",
  steam: "Steam",
  steamwebhelper: "Steam",
  "valorant-win64-shipping": "VALORANT",
  cs2: "Counter-Strike 2",
  "fortniteclient-win64-shipping": "Fortnite",
};

export function friendlyAppName(process: string, title: string): string {
  const stem = process.replace(/\.exe$/i, "");
  const key = stem.toLowerCase();
  if (key in FRIENDLY_PROCESS) return FRIENDLY_PROCESS[key];
  if (key === "javaw" && title.toLowerCase().includes("minecraft")) return "Minecraft";
  if (stem.length > 0) return stem[0].toUpperCase() + stem.slice(1);
  return title || "Window";
}

/** Short label for pills and headers: "Auto", "Display 1", "Roblox", etc. */
export function clipSourceName(source: ClipSource): string {
  switch (source.kind) {
    case "auto":
      return "Auto";
    case "display":
      return source.label || "Display";
    case "window":
      return friendlyAppName(source.process, source.title);
  }
}

/** Descriptive subtitle for settings and cards. */
export function clipSourceSubtitle(source: ClipSource): string {
  switch (source.kind) {
    case "auto":
      return "Full screen · follows fullscreen games or primary display";
    case "display":
      return "Full screen display";
    case "window": {
      const name = friendlyAppName(source.process, source.title);
      if (source.title && source.title !== name) return `Window · ${source.title}`;
      return source.process ? `Window · ${source.process}` : "Application window";
    }
  }
}
