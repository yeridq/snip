/* Typed wrappers over the Tauri commands and events (docs/CONTRACT.md).
 *
 * Inside Tauri every call goes to the Rust side. In a plain browser (vite dev, screenshots) the same calls go to an
 * in-memory mock backend, loaded on demand so the real app never parses it. */

import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open as openDialog } from "@tauri-apps/plugin-dialog";

import type {
  AudioDevices,
  AudioExportFormat,
  Capture,
  CaptureKind,
  CaptureSources,
  DefaultSnipStatus,
  EventMap,
  EventName,
  HotkeyWhich,
  RecordingState,
  ReplayState,
  Settings,
  SnipMode,
  SystemStatus,
} from "./types";

// Production builds use only the native bridge. Test fixtures are built separately.
export const IS_TAURI = (import.meta.env.PROD && import.meta.env.MODE !== "test") || "__TAURI_INTERNALS__" in window;

type MockModule = typeof import("./mock");
let mockModule: Promise<MockModule> | null = null;
const mock = () => (mockModule ??= import("./mock"));

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (IS_TAURI) return invoke<T>(cmd, args);
  const m = await mock();
  return (await m.invoke(cmd, args)) as T;
}

export const api = {
  checkUpdate: () => call<string | null>("check_update"),
  installUpdate: (version: string) => call<void>("install_update", { version }),
  uninstallSnip: () => call<void>("uninstall_snip"),
  editorImage: async (capture: Capture) => {
    if (IS_TAURI) {
      const png = await invoke<ArrayBuffer>("editor_image", { id: capture.id });
      return createImageBitmap(new Blob([png], { type: "image/png" }));
    }
    // Browser fixtures are SVG. Chromium only rasterizes them through an image element.
    const image = new Image();
    image.src = capture.path;
    await image.decode();
    return createImageBitmap(image);
  },
  saveEditedImage: async (id: string, canvas: HTMLCanvasElement) => {
    const blob = await new Promise<Blob>((resolve, reject) =>
      canvas.toBlob((b) => b ? resolve(b) : reject(new Error("Could not encode this image")), "image/png"),
    );
    if (IS_TAURI) return invoke<Capture>("save_edited_image", await blob.arrayBuffer());
    return call<Capture>("save_edited_image", {
      id, path: URL.createObjectURL(blob), bytes: blob.size, width: canvas.width, height: canvas.height,
    });
  },
  trimCapture: (id: string, startMs: number, endMs: number, tracks: number[] | null) =>
    call<Capture>("trim_capture", { id, startMs, endMs, tracks }),
  listCaptures: () => call<Capture[]>("list_captures"),
  deleteCaptures: (ids: string[]) => call<number>("delete_captures", { ids }),
  deleteAllCaptures: (kind: CaptureKind | null) => call<number>("delete_all_captures", { kind }),
  saveCaptures: (ids: string[], folder: string | null) => call<string[]>("save_captures", { ids, folder }),
  copyCapture: (id: string) => call<void>("copy_capture", { id }),
  openCapture: (id: string) => call<void>("open_capture", { id }),
  revealCapture: (id: string) => call<void>("reveal_capture", { id }),
  getSettings: () => call<Settings>("get_settings"),
  setSettings: (settings: Settings) => call<Settings>("set_settings", { settings }),
  listAudioDevices: () => call<AudioDevices>("list_audio_devices"),
  startAudioMonitor: () => call<void>("start_audio_monitor"),
  stopAudioMonitor: () => call<void>("stop_audio_monitor"),
  prepareVideoTracks: (id: string) => call<string[]>("prepare_video_tracks", { id }),
  exportCaptureVideo: (id: string, tracks: number[], folder: string | null) =>
    call<string>("export_capture_video", { id, tracks, folder }),
  exportCaptureAudio: (id: string, tracks: number[], format: AudioExportFormat, folder: string | null) =>
    call<string[]>("export_capture_audio", { id, tracks, format, folder }),
  copyCaptureWithTracks: (id: string, tracks: number[]) => call<void>("copy_capture_with_tracks", { id, tracks }),
  applyCaptureTracks: (id: string, tracks: number[]) => call<Capture>("apply_capture_tracks", { id, tracks }),
  captureHotkey: (which: HotkeyWhich) => call<void>("capture_hotkey", { which }),
  cancelHotkeyCapture: () => call<void>("cancel_hotkey_capture"),
  startSnip: (mode: SnipMode | null) => call<void>("start_snip", { mode }),
  startRecording: (region: boolean) => call<void>("start_recording", { region }),
  stopRecording: () => call<void>("stop_recording"),
  getRecordingState: () => call<RecordingState>("get_recording_state"),
  setMicMuted: (muted: boolean) => call<void>("set_mic_muted", { muted }),
  getStatus: () => call<SystemStatus>("get_status"),
  getDefaultSnipStatus: () => call<DefaultSnipStatus>("get_default_snip_status"),
  applyDefaultSnip: () => call<DefaultSnipStatus>("apply_default_snip"),
  restoreDefaultSnip: () => call<DefaultSnipStatus>("restore_default_snip"),
  openDefaultApps: () => call<void>("open_default_apps"),
  removeWindowsSnippingTool: () => call<DefaultSnipStatus>("remove_windows_snipping_tool"),
  getReplayState: () => call<ReplayState>("get_replay_state"),
  /** saves the last `clips.seconds` now (same as the clip key); rejects with a message when replay isn't running */
  saveClip: () => call<void>("save_clip"),
  /** lists connected displays and open capturable windows with live preview thumbnails */
  listCaptureSources: () => call<CaptureSources>("list_capture_sources"),
  openExternal: (target: string) => call<void>("open_external", { target }),
};

/** Subscribes to a backend event; returns a plain unsubscribe that is safe to call before the listener is in place. */
export function on<K extends EventName>(name: K, cb: (payload: EventMap[K]) => void): () => void {
  let off: (() => void) | null = null;
  let dead = false;
  const ready: Promise<() => void> = IS_TAURI
    ? listen<EventMap[K]>(name, (e) => cb(e.payload))
    : mock().then((m) => m.listen(name, cb));
  ready.then(
    (u) => {
      if (dead) u();
      else off = u;
    },
    () => {},
  );
  return () => {
    dead = true;
    off?.();
    off = null;
  };
}

/** A capture's file as something an <img>/<video> can load: the asset protocol inside Tauri; the mock hands out
 * data:/blob: URLs already, which pass through untouched. */
export function fileSrc(path: string): string {
  if (/^(data|blob|https?|asset):/i.test(path)) return path;
  return IS_TAURI ? convertFileSrc(path) : path;
}

/** The system folder picker. Resolves to null when cancelled. */
export async function pickFolder(defaultPath?: string): Promise<string | null> {
  if (!IS_TAURI) return (await mock()).pickFolder(defaultPath);
  const picked = await openDialog({ directory: true, multiple: false, defaultPath });
  return typeof picked === "string" ? picked : null;
}

/** The frameless window's own buttons. */
export const appWindow = {
  minimize: () => IS_TAURI && getCurrentWindow().minimize().catch(() => {}),
  close: () => IS_TAURI && getCurrentWindow().close().catch(() => {}),
};
