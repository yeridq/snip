/* The UI ⇄ backend contract (docs/CONTRACT.md), word for word. All JSON is camelCase. */

export type CaptureKind = "image" | "video";

export interface Capture {
  id: string; // stable id (file stem), unique
  kind: CaptureKind;
  path: string; // absolute file path (PNG for images, MP4 for videos)
  thumb: string | null; // absolute path of a small PNG thumbnail (video: poster frame); null = none yet
  createdMs: number; // unix epoch ms
  width: number; // pixels
  height: number;
  bytes: number; // file size
  durationMs: number | null; // videos only
  fps: number | null; // videos only
  audioTracks: string[] | null; // videos only, in file order, e.g. ["PC + Mic", "PC audio", "Mic"]; [] = silent
  savedTo: string[]; // absolute paths of copies made with save_captures (empty = never saved)
  clip: boolean; // true = an instant-replay clip (kind is "video"); false for screenshots and recordings
}

export interface Hotkey {
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  win: boolean;
  vk: number; // Win32 virtual-key code of the main key
  label: string; // display text made by the backend, e.g. "Win + Shift + S", "Ctrl + ]"
}

export type SnipMode = "rect" | "window" | "full" | "free";
export type Resolution = "native" | "2160p" | "1440p" | "1080p" | "720p" | "480p";
export type Quality = "low" | "medium" | "high" | "ultra";
export type Codec = "h264" | "hevc";
export type RecordTarget = "monitor" | "region";

export type HotkeyWhich = "snip" | "record" | "clip";
export type ReplayMode = "off" | "games" | "always";
export type AudioExportFormat = "m4a" | "wav";

export type ClipSource =
  | { kind: "auto" }
  | { kind: "display"; deviceName: string; label: string }
  | { kind: "window"; hwnd: number; title: string; process: string };

export interface CaptureDisplay {
  deviceName: string;
  label: string;
  width: number;
  height: number;
  x: number;
  y: number;
  primary: boolean;
  thumb: string | null;
}

export interface CaptureWindow {
  hwnd: number;
  title: string;
  process: string;
  appName: string;
  width: number;
  height: number;
  minimized: boolean;
  fullscreen: boolean;
  thumb: string | null;
  icon: string | null;
}

export interface CaptureSources {
  displays: CaptureDisplay[];
  windows: CaptureWindow[];
}

export interface AudioPick {
  enabled: boolean;
  deviceId: string | null; // null = Windows default
  volume: number; // 0..200 (percent, default 100)
  mono: boolean; // mix stereo down to mono, default false
  noiseGateDb: number | null; // -60..-10 dBFS, or null when off
  highPass: boolean; // 80 Hz rumble / low-cut filter, default false
  bassDb: number; // -12..12 dB low-shelf, default 0
  trebleDb: number; // -12..12 dB high-shelf, default 0
  limiter: boolean; // soft peak limiter, default false
}

export interface PictureSettings {
  fps: number; // 24, 30, 60, 120, 144 or 240, default 60
  resolution: Resolution; // default "native" (never upscales)
  quality: Quality; // bitrate preset, default "high"
  codec: Codec; // default "h264"
  cursor: boolean; // draw the mouse cursor, default true
}

export interface Settings {
  hotkeys: {
    snip: Hotkey; // default Win + Shift + S
    record: Hotkey; // default Ctrl + ]
    clip: Hotkey; // default Alt + F10: saves the last `clips.seconds` of instant replay
    printScreen: boolean; // the PrtScn key also opens the snip overlay (default true)
  };
  capture: {
    copyToClipboard: boolean; // default true
    showToast: boolean; // the little "copied" card after a snip, default true
    defaultMode: SnipMode; // overlay starts in this mode, default "rect"
  };
  record: PictureSettings & {
    target: RecordTarget; // what the record hotkey records: the monitor under the mouse, or ask for a region
    systemAudio: AudioPick; // null deviceId = Windows default output
    mic: AudioPick; // null deviceId = Windows default input
    mixedTrack: boolean; // also write a first track with PC + mic mixed (plays right everywhere), default true
    showControls: boolean; // the small floating timer/stop bar while recording (never in the video), default true
  };
  clips: PictureSettings & {
    // Replay has its own picture settings and shares audio tracks with recordings.
    mode: ReplayMode; // "off"; "games" = only while a fullscreen app/game is in front; "always"
    seconds: number; // clip length: one of 15, 30, 60, 120, 300; default 30
    sound: boolean; // a short sound when a clip is saved (works inside fullscreen games), default true
    source: ClipSource; // what instant replay captures: auto, a specific display, or a specific window
  };
  performance: {
    gameMode: boolean; // while a fullscreen game is in front: hide the recording bar and pop-ups (they make Windows
    // compose over the game, which adds lag); a short sound confirms instead. default true
    gpuPriority: boolean; // give Snip's (small) GPU work priority over the game, so recordings stay smooth when a game
    // uses all of the GPU. default true
  };
  folders: {
    recordings: string; // where recordings are written, default %USERPROFILE%\Videos\Snip
    clips: string; // where clips are written, default %USERPROFILE%\Videos\Snip\Clips
    saveImages: string; // default target of "Save" for screenshots, default %USERPROFILE%\Pictures\Screenshots
    saveVideos: string; // default target of "Save" for recordings and clips, default %USERPROFILE%\Videos
  };
  general: {
    startWithWindows: boolean;
    notificationsMuted: boolean; // default true
    privacySetupDone: boolean;
    replaceWindowsSnip: boolean; // opt in to replace Windows' default Snipping Tool (per-user HKCU, reversible)
  };
}

export interface AudioDevice {
  id: string;
  name: string;
  isDefault: boolean;
}
export interface AudioDevices {
  outputs: AudioDevice[];
  inputs: AudioDevice[];
}

export interface RecordingState {
  active: boolean;
  startedMs: number | null; // unix ms when recording began
  elapsedMs: number; // 0 when idle
  micMuted: boolean;
  path: string | null; // file being written
}

export interface ReplayState {
  mode: ReplayMode;
  frozen?: boolean;
  running: boolean; // the buffer is capturing right now
  seconds: number; // clip length (settings.clips.seconds)
  bufferedMs: number; // how much a clip saved now would hold (grows to seconds*1000), 0 when not running
  saving: boolean; // a clip is being written
  monitor: string | null; // active target label, e.g. "Display 1 · 1920×1080" or "Roblox · 1720×1080"
  sourceKind?: "auto" | "display" | "window";
  waiting?: string | null; // e.g. "Waiting for Roblox" when a pinned window is closed/minimized
}

export interface SystemStatus {
  version: string;
  capturesDir: string; // where recent screenshots live
}

export interface DefaultSnipStatus {
  applied: boolean; // Snip's HKCU Windows Snipping Tool replacement is active for this exe
  registeredExe: string | null;
  currentExe: string;
  screenclipDefault: boolean; // live Windows effective handler for ms-screenclip: is Snip
  screenclipHandler: string; // e.g. "Snip", "Screen Snipping", "Snipping Tool"
  screensketchDefault: boolean; // live Windows effective handler for ms-screensketch: is Snip
  screensketchHandler: string;
  appPathRegistered: boolean; // App Paths\SnippingTool.exe points to Snip
  windowsPrintScreenDisabled: boolean; // Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled == 0
  snippingToolInstalled: boolean; // Microsoft.ScreenSketch Store app installed for this user
  hasBackup: boolean; // original Windows values saved and restorable
}

/* ── events (backend → UI) ─────────────────────────────────────────────── */

export interface HotkeyCaptured {
  which: HotkeyWhich;
  hotkey: Hotkey | null; // null = cancelled (Esc), or see `rejected`
  // a key that would take typing (no Ctrl, Alt or Win, not an F key), e.g. "Shift + S": refused, still listening
  rejected?: string | null;
}

export interface AudioLevel {
  rawDb: number; // pre-FX input peak in dBFS (-60..0)
  peakDb: number; // post-FX output peak in dBFS (-60..0)
  clipping: boolean;
  gated: boolean;
}
export interface AudioLevels {
  system: AudioLevel | null;
  mic: AudioLevel | null;
}

export interface FocusCapture {
  id: string;
}

export interface EventMap {
  "captures-changed": null;
  "recording-state": RecordingState;
  "hotkey-captured": HotkeyCaptured;
  "replay-state": ReplayState;
  "settings-changed": Settings;
  "focus-capture": FocusCapture;
  "audio-levels": AudioLevels;
}

export type EventName = keyof EventMap;
