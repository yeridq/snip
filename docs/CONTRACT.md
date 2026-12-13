# Snip — UI ⇄ backend contract

Snip is a tray app (Tauri 2). The Rust side owns everything native: the global hotkeys, the capture overlay, the toast,
the recording bar and the recorder. The web UI is ONE window ("main", label `main`): the gallery of recent captures
plus settings. It is created when the user opens Snip and destroyed when closed (the app keeps running in the tray).

All JSON is camelCase. Commands are called with `invoke(name, args)` from `@tauri-apps/api/core`; argument keys are
camelCase. Errors reject with a string message.

## Types

```ts
export type CaptureKind = "image" | "video";

export interface Capture {
  id: string;               // stable id (file stem), unique
  kind: CaptureKind;
  path: string;             // absolute file path (PNG for images, MP4 for videos)
  thumb: string | null;     // absolute path of a small PNG thumbnail (video: poster frame); null = none yet
  createdMs: number;        // unix epoch ms
  width: number;            // pixels
  height: number;
  bytes: number;            // file size
  durationMs: number | null;      // videos only
  fps: number | null;             // videos only
  audioTracks: string[] | null;   // videos only, in file order, e.g. ["PC + Mic", "PC audio", "Mic"]; [] = silent
  savedTo: string[];        // absolute paths of copies made with save_captures (empty = never saved)
  clip: boolean;            // true = an instant-replay clip (kind is "video"); false for screenshots and recordings
}

export interface Hotkey {
  ctrl: boolean; alt: boolean; shift: boolean; win: boolean;
  vk: number;               // Win32 virtual-key code of the main key
  label: string;            // display text made by the backend, e.g. "Win + Shift + S", "Ctrl + ]"
}

export type SnipMode = "rect" | "window" | "full" | "free";
export type Resolution = "native" | "2160p" | "1440p" | "1080p" | "720p" | "480p";
export type Quality = "low" | "medium" | "high" | "ultra";

export type HotkeyWhich = "snip" | "record" | "clip";
export type ReplayMode = "off" | "games" | "always";
export type AudioExportFormat = "m4a" | "wav";

export type ClipSource =
  | { kind: "auto" }
  | { kind: "display"; deviceName: string; label: string }
  | { kind: "window"; hwnd: number; title: string; process: string };

export interface CaptureDisplay {
  deviceName: string; label: string; width: number; height: number; x: number; y: number; primary: boolean; thumb: string | null;
}
export interface CaptureWindow {
  hwnd: number; title: string; process: string; appName: string; width: number; height: number; minimized: boolean; fullscreen: boolean; thumb: string | null; icon: string | null;
}
export interface CaptureSources { displays: CaptureDisplay[]; windows: CaptureWindow[]; }

export interface AudioPick {
  enabled: boolean;
  deviceId: string | null;   // null = Windows default
  volume: number;            // 0..200 (percent, default 100)
  mono: boolean;             // mix stereo down to mono, default false
  noiseGateDb: number | null; // -60..-10 dBFS, or null when off
  highPass: boolean;         // 80 Hz rumble/low-cut filter, default false
  bassDb: number;            // -12..12 dB low-shelf, default 0
  trebleDb: number;          // -12..12 dB high-shelf, default 0
  limiter: boolean;          // soft peak limiter, default false
}

export interface Settings {
  hotkeys: {
    snip: Hotkey;            // default Win + Shift + S
    record: Hotkey;          // default Ctrl + ]
    clip: Hotkey;            // default Alt + F10: saves the last `clips.seconds` of instant replay (inactive / not intercepted when `clips.mode === "off"`)
    printScreen: boolean;    // effective only when replaceWindowsSnip is enabled
  };
  capture: {
    copyToClipboard: boolean;  // default true
    showToast: boolean;        // the little "copied" card after a snip, default true
    defaultMode: SnipMode;     // overlay starts in this mode, default "rect"
  };
  record: {
    fps: number;               // one of 24, 30, 60, 120, 144, 240; default 60
    resolution: Resolution;    // default "native" (never upscales)
    quality: Quality;          // bitrate preset, default "high"
    codec: "h264" | "hevc";    // default "h264"
    target: "monitor" | "region";  // what the record hotkey records: the monitor under the mouse, or ask for a region
    cursor: boolean;           // draw the mouse cursor, default true
    systemAudio: AudioPick;  // null deviceId = Windows default output
    mic: AudioPick;          // off by default, null deviceId = Windows default input
    mixedTrack: boolean;       // also write a first track with PC + mic mixed (plays right everywhere), default true
    showControls: boolean;     // the small floating timer/stop bar while recording (never in the video), default true
  };
  clips: {
    // Clips share recording audio. Changing clip picture settings restarts the replay buffer.
    mode: ReplayMode;          // "off" (default), "games" or "always"
    fps: number;               // one of 24, 30, 60, 120, 144, 240. Default 60
    resolution: Resolution;    // default "native" (never upscales)
    quality: Quality;          // bitrate preset, default "high"
    codec: "h264" | "hevc";    // default "h264"
    cursor: boolean;           // draw the mouse cursor, default true
    seconds: number;           // clip length: one of 15, 30, 60, 120, 300; default 30
    sound: boolean;            // a short sound when a clip is saved (works inside fullscreen games), default true
    source: ClipSource;        // what instant replay captures: auto (default), a specific display, or a specific window
  };
  performance: {
    gameMode: boolean;         // while a fullscreen game is in front: hide the recording bar and pop-ups (they make
                               // Windows compose over the game, which adds lag); a short sound confirms instead.
                               // default true
    gpuPriority: boolean;      // give Snip's (small) GPU work priority over the game, so recordings stay smooth
                               // when a game uses all of the GPU. default true
  };
  folders: {
    recordings: string;        // where recordings are written, default %USERPROFILE%\Videos\Snip
    clips: string;             // where clips are written, default %USERPROFILE%\Videos\Snip\Clips
    saveImages: string;        // default target of "Save" for screenshots, default %USERPROFILE%\Pictures\Screenshots
    saveVideos: string;        // default target of "Save" for recordings and clips, default %USERPROFILE%\Videos
  };
  general: {
    startWithWindows: boolean;   // default true
    replaceWindowsSnip: boolean; // opt in to replacing Windows Snipping Tool
    privacySetupDone: boolean;   // microphone and instant replay stay off pending setup
  };
}

export interface AudioDevice { id: string; name: string; isDefault: boolean }
export interface AudioDevices { outputs: AudioDevice[]; inputs: AudioDevice[] }

export interface RecordingState {
  active: boolean;
  startedMs: number | null;  // unix ms when recording began
  elapsedMs: number;         // 0 when idle
  micMuted: boolean;
  path: string | null;       // file being written
}

export interface ReplayState {
  mode: ReplayMode;
  running: boolean;          // live or retained replay is available
  frozen: boolean;           // paused after focus loss, no new frames or audio
  seconds: number;           // clip length (settings.clips.seconds)
  bufferedMs: number;        // how much a clip saved now would hold (grows to seconds*1000), 0 when not running
  saving: boolean;           // a clip is being written
  monitor: string | null;    // active target label, e.g. "Display 1 · 1920×1080" or "Roblox · 1720×1080", null when not running
  sourceKind: "auto" | "display" | "window";
  waiting: string | null;    // friendly status when waiting for a pinned window, e.g. "Waiting for Roblox"
}

export interface SystemStatus {
  version: string;
  capturesDir: string;              // where recent screenshots live
}

export interface DefaultSnipStatus {
  applied: boolean;                 // Snip's HKCU replacement registration is active for this exe
  registeredExe: string | null;
  currentExe: string;
  screenclipDefault: boolean;       // Windows' effective ms-screenclip: handler is Snip
  screenclipHandler: string;
  screensketchDefault: boolean;     // Windows' effective ms-screensketch: handler is Snip
  screensketchHandler: string;
  appPathRegistered: boolean;       // App Paths\SnippingTool.exe points to Snip
  windowsPrintScreenDisabled: boolean; // PrintScreenKeyForSnippingEnabled == 0
  snippingToolInstalled: boolean;
  hasBackup: boolean;
}
```

## Commands

| name | args | returns | notes |
|---|---|---|---|
| `editor_image` | `{ id: string }` | binary PNG | Original screenshot pixels |
| `save_edited_image` | raw PNG bytes | `Capture` | Add a new screenshot with a new thumbnail |
| `trim_capture` | `{ id: string, startMs: number, endMs: number, tracks: number[] \| null }` | `Capture` | New H.264 MP4 from a half-open range, null keeps all tracks |
| `list_captures` | – | `Capture[]` | newest first, images and videos together |
| `delete_captures` | `{ ids: string[] }` | `number` | moved to the Recycle Bin; returns how many |
| `delete_all_captures` | `{ kind: CaptureKind \| null }` | `number` | null = everything |
| `save_captures` | `{ ids: string[], folder: string \| null }` | `string[]` | copies files; folder null = `settings.folders.saveImages`/`saveVideos` by kind; returns the new paths; name clashes get " (2)" |
| `copy_capture` | `{ id: string }` | `void` | image → bitmap, PNG, saved file, and full path as text in one clipboard update. Video → file |
| `open_capture` | `{ id: string }` | `void` | opens in the default app |
| `reveal_capture` | `{ id: string }` | `void` | Explorer with the file selected |
| `get_settings` | – | `Settings` | |
| `set_settings` | `{ settings: Settings }` | `Settings` | validates + applies at once (hotkeys, autostart…); returns the stored value (labels recomputed) |
| `list_audio_devices` | – | `AudioDevices` | |
| `start_audio_monitor` | – | `void` | starts live WASAPI level metering (emits `audio-levels`) while Settings → Audio is open |
| `stop_audio_monitor` | – | `void` | stops live level metering |
| `prepare_video_tracks` | `{ id: string }` | `string[]` | extracts each audio track of a video into cached `.m4a` files for live per-track preview |
| `export_capture_video` | `{ id: string, tracks: number[], folder: string \| null }` | `string` | losslessly remuxes a video keeping only the 0-based `tracks` (empty = silent) |
| `export_capture_audio` | `{ id: string, tracks: number[], format: "m4a" \| "wav", folder: string \| null }` | `string[]` | exports each selected track as `.m4a` (lossless AAC) or `.wav` (16-bit PCM) |
| `copy_capture_with_tracks` | `{ id: string, tracks: number[] }` | `void` | remuxes with selected tracks into cache and places the file on the clipboard |
| `apply_capture_tracks` | `{ id: string, tracks: number[] }` | `Capture` | losslessly rewrites the recording in place to keep only the selected tracks |
| `capture_hotkey` | `{ which: HotkeyWhich }` | `void` | arms the native hook (and re-installs it): the next key combo pressed while a Snip window is in front is reported by the `hotkey-captured` event and swallowed; Esc cancels; a key that would take typing (no Ctrl/Alt/Win, not F1–F24, Pause, PrtScn, Scroll Lock or a media key) is refused with `rejected` and listening goes on. Does NOT save — the UI then calls `set_settings`. A key that still reaches the page while listening means the hook missed it: the UI takes it from the page (`keyCode` = vk). |
| `set_settings` (hotkeys) | | | when a change gives an action another action's keys, that other action gets the changed one's old keys (swap), so no two share one |
| `cancel_hotkey_capture` | – | `void` | |
| `start_snip` | `{ mode: SnipMode \| null }` | `void` | hides the main window, opens the overlay |
| `start_recording` | `{ region: boolean }` | `void` | region=false: monitor under the mouse at once; true: overlay in record mode to pick an area |
| `stop_recording` | – | `void` | the file then appears through `captures-changed` |
| `get_recording_state` | – | `RecordingState` | |
| `set_mic_muted` | `{ muted: boolean }` | `void` | while recording |
| `get_status` | – | `SystemStatus` | |
| `get_default_snip_status` | – | `DefaultSnipStatus` | live status of Windows Snipping Tool replacement |
| `apply_default_snip` | – | `DefaultSnipStatus` | backs up prior HKCU state and registers Snip to replace Windows Snipping Tool |
| `restore_default_snip` | – | `DefaultSnipStatus` | restores backed-up Windows Snipping Tool defaults |
| `open_default_apps` | – | `void` | opens Windows Settings → Default apps on Snip's page |
| `remove_windows_snipping_tool` | – | `DefaultSnipStatus` | removes `Microsoft.ScreenSketch` for the current user (no admin) |
| `get_replay_state` | – | `ReplayState` | |
| `list_capture_sources` | – | `CaptureSources` | connected displays and open capturable windows with live PNG thumbnails and window icons |
| `save_clip` | – | `void` | saves the last `clips.seconds` now (same as the clip key); the clip then appears through `captures-changed`. Rejects with a message when instant replay isn't running |
| `open_external` | `{ target: string }` | `void` | URL or folder path, opened by the shell |
| `check_update` | – | `string \| null` | newer stable version from the public `yeridq/snip` releases, without Git credentials |
| `install_update` | `{ version: string }` | `void` | checks the size and SHA-256 digest of `snip.exe` before replacing the executable and restarting Snip |

Folder pickers: use `open({ directory: true, defaultPath })` from `@tauri-apps/plugin-dialog` in the UI.
Window chrome: the window is frameless; use `getCurrentWindow()` from `@tauri-apps/api/window`
(`minimize`, `toggleMaximize`, `close`) and `data-tauri-drag-region` on the title bar.
Media: show files with `convertFileSrc(path)` from `@tauri-apps/api/core` (asset protocol is enabled for the capture
and recording folders).

## Events (backend → UI, `listen(name, cb)` from `@tauri-apps/api/event`)

| name | payload | when |
|---|---|---|
| `captures-changed` | `null` | a capture was added, deleted, saved — refetch `list_captures` |
| `recording-state` | `RecordingState` | start, stop, mute change, and once a second while recording |
| `hotkey-captured` | `{ which: HotkeyWhich, hotkey: Hotkey \| null, rejected: string \| null }` | after `capture_hotkey`; hotkey null = cancelled, unless `rejected` (the label of a refused key, e.g. "Shift + S": still listening) |
| `replay-state` | `ReplayState` | instant replay started/stopped, a clip started/finished saving, and once a second while running |
| `settings-changed` | `Settings` | settings changed from elsewhere (tray) |
| `focus-capture` | `{ id: string }` | the window was opened from a toast: scroll to and open that capture |
| `audio-levels` | `{ system: AudioLevel \| null, mic: AudioLevel \| null }` | ~20 Hz while `start_audio_monitor` is active |
