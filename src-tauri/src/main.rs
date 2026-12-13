// Snip: a Snipping Tool replacement that lives in the tray. See ../docs/CONTRACT.md for the UI contract.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod default_snip;
mod library;
mod settings;
mod system;
mod uninstall;
mod update;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::json;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, Wry};

use library::{Capture, Kind, Library};
use settings::{ClipSource, Settings, SnipMode};
use snip_native::screen::{self, Monitor};
use snip_native::sound::{self, Cue};
use snip_native::{hook, NativeUi, RecbarSpec, SnipRequest, Thumb, ToastSpec, UiEvent};
use snip_record::{AudioInput, Area, ClipResult, Poster, RecordResult, ReplayConfig, Session, SessionConfig};

pub const HK_SNIP: u32 = 1;
pub const HK_RECORD: u32 = 2;
pub const HK_PRINT: u32 = 3;
pub const HK_CLIP: u32 = 4;
pub const HK_WIN_RECORD: u32 = 5;
const HK_WIN_SNIP: u32 = 6;

pub(crate) enum Ev {
    Hotkey(u32),
    Captured(Option<hook::Hotkey>),
    /// While recording a new shortcut: a key that would take typing (no Ctrl, Alt or Win). Still listening.
    CaptureRejected(hook::Hotkey),
    Ui(UiEvent),
    Tick,
    Snip { mode: Option<SnipMode>, hide_window: bool },
    Record { region: bool },
    RecordStarted {
        result: Result<Source, String>,
        path: PathBuf,
        monitor: isize,
        area: Option<Area>,
        mic: bool,
        show_controls: bool,
        game_mode: bool,
    },
    Stop,
    RecordStopped { started_ms: u64, result: Result<RecordResult, String> },
    Mic(Option<bool>),
    Open { focus: Option<String> },
    /// Save the last seconds of instant replay.
    Clip,
    ClipDone(Result<ClipResult, String>),
    /// Settings changed: start, stop or restart instant replay as needed.
    ReplayCheck,
    ReplayStarted { session: Result<Session, String>, target: ReplayTarget, label: String, seconds: u32, profile: String },
    /// Tray: instant replay on/off.
    ReplayToggle,
    /// Install a verified update on the same queue as recording and clip actions.
    InstallUpdate(tempfile::TempPath, Sender<Result<(), String>>),
    Uninstall(Sender<Result<(), String>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplayTarget {
    Monitor(isize),
    Window(isize),
}

/// Where a recording is being written: its own session, or the instant-replay session (no extra cost).
pub(crate) enum Source {
    Own(Session),
    Replay(Arc<Session>),
}

impl Source {
    fn session(&self) -> &Session {
        match self {
            Source::Own(s) => s,
            Source::Replay(s) => s,
        }
    }
}

struct Active {
    source: Source,
    started_ms: u64,
    mic: bool,
}

struct Replay {
    session: Arc<Session>,
    target: ReplayTarget,
    seconds: u32,
    label: String,
    /// The settings it was started with (see `replay_profile`).
    profile: String,
}

/// The settings that restart replay. Display mode changes are handled by the capture session.
fn replay_profile(s: &Settings) -> String {
    let r = &s.record;
    serde_json::to_string(&(
        &s.clips.picture,
        &s.clips.source,
        &s.clips.mode,
        r.system_audio.enabled,
        &r.system_audio.device_id,
        r.mic.enabled,
        &r.mic.device_id,
        r.mixed_track,
    ))
    .unwrap_or_default()
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RecordingState {
    pub active: bool,
    pub started_ms: Option<u64>,
    pub elapsed_ms: u64,
    pub mic_muted: bool,
    pub path: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ReplayState {
    pub mode: String,
    pub running: bool,
    pub frozen: bool,
    pub seconds: u32,
    pub buffered_ms: u64,
    pub saving: bool,
    pub monitor: Option<String>,
    /// What kind of target is configured ("auto", "display", or "window").
    pub source_kind: String,
    /// Friendly status when instant replay is armed and waiting for a pinned window (e.g. "Waiting for Roblox").
    pub waiting: Option<String>,
}

pub struct App {
    pub handle: AppHandle,
    pub dirs: system::Dirs,
    pub settings: Mutex<Settings>,
    pub library: Mutex<Library>,
    pub native: NativeUi,
    tx: Mutex<Sender<Ev>>,
    recording: Mutex<Option<Active>>,
    recording_starting: AtomicBool,
    recording_stopping: AtomicBool,
    replay: Mutex<Option<Replay>>,
    replay_starting: AtomicBool,
    replay_saving: AtomicBool,
    /// Debounce rapid settings changes (e.g. dragging Clip Length slider) before restarting instant replay.
    replay_pending_cfg: Mutex<Option<(String, u32)>>,
    replay_debounce_until: Mutex<Option<Instant>>,
    replay_debounce_armed: AtomicBool,
    /// Don't retry a failing instant replay before this.
    replay_retry_at: Mutex<Option<Instant>>,
    replay_waiting: Mutex<Option<String>>,
    /// Retain the last playable buffer after foreground capture stops.
    frozen_since: Mutex<Option<Instant>>,
    /// The mode the tray's "Instant replay" switch turns back on.
    last_replay_mode: Mutex<String>,
    pub capture_which: Mutex<Option<String>>,
    restore_window: AtomicBool,
    pub audio_monitor: Mutex<Option<snip_record::AudioMonitor>>,
    tray_snip: Mutex<Option<MenuItem<Wry>>>,
    tray_record: Mutex<Option<MenuItem<Wry>>>,
    tray_clip: Mutex<Option<MenuItem<Wry>>>,
    tray_replay: Mutex<Option<CheckMenuItem<Wry>>>,
}

impl App {
    pub(crate) fn send(&self, e: Ev) {
        let _ = self.tx.lock().send(e);
    }

    fn require_idle(&self, action: &str) -> Result<(), String> {
        if self.recording.lock().is_some()
            || self.recording_starting.load(Ordering::Acquire)
            || self.recording_stopping.load(Ordering::Acquire)
            || self.replay_saving.load(Ordering::Acquire)
            || self.restore_window.load(Ordering::Acquire)
        {
            return Err(format!("Finish recording or saving your capture before {action}."));
        }
        Ok(())
    }

    pub fn settings_file(&self) -> PathBuf {
        self.dirs.data.join("settings.json")
    }

    pub fn recording_state(&self) -> RecordingState {
        match self.recording.lock().as_ref() {
            Some(a) => {
                let s = a.source.session();
                let (path, elapsed) = s.recording().unwrap_or_default();
                RecordingState {
                    active: true,
                    started_ms: Some(a.started_ms),
                    elapsed_ms: elapsed.as_millis() as u64,
                    mic_muted: s.mic_muted(),
                    path: Some(path.to_string_lossy().into_owned()),
                }
            }
            None => RecordingState { active: false, started_ms: None, elapsed_ms: 0, mic_muted: false, path: None },
        }
    }

    pub fn replay_state(&self) -> ReplayState {
        let s = self.settings.lock().clone();
        let g = self.replay.lock();
        let source_kind = match s.clips.source {
            ClipSource::Auto => "auto",
            ClipSource::Display { .. } => "display",
            ClipSource::Window { .. } => "window",
        }
        .to_string();
        let running = g.is_some();
        let waiting = if running || s.clips.mode == "off" { None } else { self.replay_waiting.lock().clone() };
        ReplayState {
            mode: s.clips.mode.clone(),
            running,
            frozen: g.as_ref().is_some_and(|r| r.session.frozen()),
            seconds: s.clips.seconds,
            buffered_ms: g.as_ref().map(|r| r.session.buffered_ms()).unwrap_or(0),
            saving: self.replay_saving.load(Ordering::Relaxed),
            monitor: g.as_ref().map(|r| r.label.clone()),
            source_kind,
            waiting,
        }
    }

    pub fn replay_running(&self) -> bool {
        self.replay.lock().is_some()
    }

    pub fn clear_replay_backoff(&self) {
        *self.replay_retry_at.lock() = None;
    }

    pub fn replay_unavailable_reason(&self) -> String {
        let s = self.settings.lock().clone();
        if s.clips.mode == "off" {
            return "Instant replay is off. Turn it on in Settings › Clips.".into();
        }
        if let Some(w) = self.replay_waiting.lock().clone() {
            return format!("{w} to open or unminimize.");
        }
        match s.clips.mode.as_str() {
            "games" => "Instant replay runs while a game is fullscreen. Choose “Always” in Settings › Clips to clip anything.".into(),
            _ => "Instant replay is starting. Try again in a moment.".into(),
        }
    }

    pub fn apply_hotkeys(&self, s: &Settings) {
        hook::set_hotkeys(build_hotkeys(s));
        self.refresh_tray();
    }

    /// Folders the window may show files from.
    pub fn allow_folders(&self, s: &Settings) {
        let scope = self.handle.asset_protocol_scope();
        for d in [&s.folders.recordings, &s.folders.clips, &s.folders.save_images, &s.folders.save_videos] {
            let _ = std::fs::create_dir_all(d);
            let _ = scope.allow_directory(d, true);
        }
        let _ = scope.allow_directory(&self.dirs.data, true);
    }

    fn refresh_tray(&self) {
        let s = self.settings.lock().clone();
        let recording = self.recording.lock().is_some();
        let replay_label = self.replay.lock().as_ref().map(|r| {
            if r.session.frozen() { "paused · last clip available".to_string() } else { format!("clipping {}", r.label) }
        });
        let replay = replay_label.is_some();
        if let Some(item) = self.tray_snip.lock().as_ref() {
            let _ = item.set_text(tray_snip_label(&s));
        }
        if let Some(item) = self.tray_record.lock().as_ref() {
            let label = if recording { "Stop recording" } else { "Record screen" };
            let _ = item.set_text(format!("{label}\t{}", s.hotkeys.record.label));
        }
        if let Some(item) = self.tray_clip.lock().as_ref() {
            let text = if s.clips.mode == "off" {
                "Save clip (off)".to_string()
            } else {
                format!("Save clip ({} s)\t{}", s.clips.seconds, s.hotkeys.clip.label)
            };
            let _ = item.set_text(text);
            let _ = item.set_enabled(replay);
        }
        if let Some(item) = self.tray_replay.lock().as_ref() {
            let _ = item.set_checked(s.clips.mode != "off");
        }
        if let Some(tray) = self.handle.tray_by_id("snip") {
            let icon = if recording { TRAY_REC } else { TRAY };
            if let Ok(img) = Image::from_bytes(icon) {
                let _ = tray.set_icon(Some(img));
            }
            let tip = match (recording, replay_label) {
                (true, _) => "Snip · recording".to_string(),
                (false, Some(lbl)) => format!("Snip · {lbl} ({} s)", s.clips.seconds),
                _ => "Snip".to_string(),
            };
            let _ = tray.set_tooltip(Some(tip));
        }
    }

    fn emit_recording(&self) {
        let _ = self.handle.emit("recording-state", self.recording_state());
    }

    fn emit_replay(&self) {
        let _ = self.handle.emit("replay-state", self.replay_state());
    }

    fn add_capture(&self, capture: Capture) {
        self.library.lock().add(capture);
        self.captures_changed();
    }

    fn captures_changed(&self) {
        let _ = self.handle.emit("captures-changed", ());
    }

    /// A fullscreen game is in front and game mode is on: draw nothing over it.
    fn in_game(&self) -> bool {
        self.settings.lock().performance.game_mode && screen::fullscreen_app().is_some()
    }

    fn show_notification(&self, spec: ToastSpec) {
        if !self.settings.lock().general.notifications_muted {
            self.native.toast(spec);
        }
    }

    /// Gives the pages Snip isn't using back to Windows, unless something is recording or a game is in front
    /// (the next keys and frames would have to wait for them to come back).
    fn trim(&self) {
        if self.recording.lock().is_none()
            && !self.recording_starting.load(Ordering::Acquire)
            && !self.recording_stopping.load(Ordering::Acquire)
            && !self.replay_running()
            && !self.replay_starting.load(Ordering::Acquire)
            && !self.replay_saving.load(Ordering::Acquire)
            && screen::fullscreen_app().is_none()
        {
            system::trim_memory();
        }
    }

    pub fn monitor_config(s: &Settings) -> snip_record::MonitorConfig {
        snip_record::MonitorConfig {
            system: snip_record::MonitorSource {
                enabled: s.record.system_audio.enabled,
                device: s.record.system_audio.device_id.clone(),
                fx: s.record.system_audio.fx(),
            },
            mic: snip_record::MonitorSource {
                enabled: s.record.mic.enabled,
                device: s.record.mic.device_id.clone(),
                fx: s.record.mic.fx(),
            },
        }
    }

    /// Pushes updated per-source audio edits to any running recording or instant-replay session live.
    pub fn sync_live_audio_fx(&self, s: &Settings) {
        let sys = s.record.system_audio.fx();
        let mic = s.record.mic.fx();
        if let Some(a) = self.recording.lock().as_ref() {
            a.source.session().set_audio_fx(sys, mic);
        }
        if let Some(r) = self.replay.lock().as_ref() {
            r.session.set_audio_fx(sys, mic);
        }
    }

    pub fn sync_audio_monitor(&self, s: &Settings) {
        if let Some(m) = self.audio_monitor.lock().as_ref() {
            m.update(Self::monitor_config(s));
        }
    }

    pub fn stop_audio_monitor(&self) {
        if let Some(m) = self.audio_monitor.lock().take() {
            m.stop();
        }
    }
}

const TRAY: &[u8] = include_bytes!("../icons/tray.png");
const TRAY_REC: &[u8] = include_bytes!("../icons/tray-rec.png");

// ── the gallery window ─────────────────────────────────────────────────────────────────────────────────────

fn open_main(app: &Arc<App>, focus: Option<String>) {
    if let Some(w) = app.handle.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if let Some(id) = focus {
            let _ = w.emit("focus-capture", json!({ "id": id }));
        }
        return;
    }
    // Recording and tray actions can recreate the webview many times in one process.
    static FIRST_WINDOW: AtomicBool = AtomicBool::new(true);
    let first = FIRST_WINDOW.swap(false, Ordering::Relaxed);
    // The page also reads ?focus=<id> on load, so the capture opens even before the page listens for events.
    let url = match &focus {
        Some(id) => {
            let enc: String = id
                .bytes()
                .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
                .collect();
            format!("index.html?focus={enc}")
        }
        None if first && !app.settings.lock().general.privacy_setup_done => "index.html?intro".to_string(),
        None => "index.html".to_string(),
    };
    let pending = Arc::new(Mutex::new(focus));
    let built = WebviewWindowBuilder::new(&app.handle, "main", WebviewUrl::App(url.into()))
        .title("Snip")
        .inner_size(1080.0, 720.0)
        .min_inner_size(720.0, 480.0)
        .decorations(false)
        .shadow(true)
        .center()
        .background_color(tauri::window::Color(0, 0, 0, 255))
        .on_page_load(move |w, p| {
            if p.event() == PageLoadEvent::Finished {
                if let Some(id) = pending.lock().take() {
                    let w = w.clone();
                    std::thread::spawn(move || {
                        // give React a moment to subscribe
                        std::thread::sleep(Duration::from_millis(500));
                        let _ = w.emit("focus-capture", json!({ "id": id }));
                    });
                }
            }
        })
        .build();
    match built {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => log::error!("window: {e}"),
    }
}

/// The gallery is a whole web browser (a few hundred MB): close it while recording instead of keeping it
/// minimized, so a game gets that memory. The toast after the recording opens it again.
fn close_gallery(app: &Arc<App>) {
    if let Some(w) = app.handle.get_webview_window("main") {
        let _ = w.destroy();
    }
    app.restore_window.store(false, Ordering::Relaxed);
}

// ── captures ───────────────────────────────────────────────────────────────────────────────────────────────

fn premultiplied_rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for p in rgba.chunks_exact(4) {
        out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
    }
    out
}

fn bgra_to_straight(thumb: &Thumb) -> Vec<u8> {
    let mut out = Vec::with_capacity(thumb.bgra.len());
    for p in thumb.bgra.chunks_exact(4) {
        let a = p[3] as u32;
        let un = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a / 2) / a).min(255) as u8 };
        out.extend_from_slice(&[un(p[0]), un(p[1]), un(p[2]), p[3]]);
    }
    out
}

fn save_snip(
    app: &Arc<App>,
    png: Vec<u8>,
    width: u32,
    height: u32,
    thumb: Thumb,
    monitor: isize,
    clipboard_bgra: Option<Vec<u8>>,
) {
    let s = app.settings.lock().clone();
    let base = app.library.lock().new_id(&format!("Snip {}", library::stamp()));
    let path = library::unique(&app.dirs.screenshots, &base, "png");
    let id = path.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or(base);
    let saved = std::fs::write(&path, &png);
    let copied = clipboard_bgra.is_some_and(|bgra| {
        let owner = Some(windows::Win32::Foundation::HWND(app.native.hwnd() as *mut _));
        let saved_path = saved.is_ok().then_some(path.as_path());
        match snip_native::clipboard::set_image(owner, &bgra, width, height, Some(&png), saved_path) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("clipboard: {e}");
                false
            }
        }
    });
    if let Err(e) = saved {
        log::error!("save snip: {e}");
        return;
    }
    let thumb_path = app.dirs.thumbs.join(format!("{id}.png"));
    let thumb_ok = snip_native::image::encode_png(&bgra_to_straight(&thumb), thumb.width, thumb.height, true)
        .ok()
        .and_then(|b| std::fs::write(&thumb_path, b).ok())
        .is_some();
    let cap = Capture {
        id: id.clone(),
        kind: Kind::Image,
        path: path.to_string_lossy().into_owned(),
        thumb: thumb_ok.then(|| thumb_path.to_string_lossy().into_owned()),
        created_ms: library::now_ms(),
        width,
        height,
        bytes: png.len() as u64,
        duration_ms: None,
        fps: None,
        audio_tracks: None,
        saved_to: Vec::new(),
        clip: false,
    };
    app.add_capture(cap);
    if s.capture.show_toast {
        app.show_notification(ToastSpec {
            id,
            title: if copied { "Copied to clipboard".into() } else { "Snip saved".into() },
            subtitle: format!("Screenshot · {width} × {height}"),
            thumb: Some(thumb),
            video: false,
            monitor: Some(monitor),
        });
    }
}

/// The poster as the gallery's thumbnail file and the toast's picture.
fn poster_files(app: &App, id: &str, poster: &Option<Poster>) -> (Option<String>, Option<Thumb>) {
    let Some(p) = poster else { return (None, None) };
    let bgra = premultiplied_rgba_to_bgra(&p.rgba);
    let thumb_path = app.dirs.thumbs.join(format!("{id}.png"));
    let file = snip_native::image::encode_png(&bgra, p.width, p.height, false)
        .ok()
        .and_then(|b| std::fs::write(&thumb_path, b).ok())
        .map(|_| thumb_path.to_string_lossy().into_owned());
    (file, Some(Thumb { width: p.width, height: p.height, bgra }))
}

fn tracks_text(n: usize) -> String {
    match n {
        0 => "no audio".to_string(),
        1 => "1 track".to_string(),
        n => format!("{n} tracks"),
    }
}

// ── sessions ───────────────────────────────────────────────────────────────────────────────────────────────

fn monitor_by_handle(h: isize) -> Option<Monitor> {
    screen::monitors().into_iter().find(|m| m.handle == h)
}

fn monitor_by_device(device_name: &str) -> Option<Monitor> {
    screen::monitors().into_iter().find(|m| m.device_name().eq_ignore_ascii_case(device_name))
}

fn primary_monitor() -> Option<Monitor> {
    let all = screen::monitors();
    all.iter().find(|m| m.primary).copied().or_else(|| all.first().copied())
}

/// "Display 1 · 1920×1080" (primary first).
fn monitor_label(m: &Monitor) -> String {
    let mut all = screen::monitors();
    all.sort_by_key(|x| (!x.primary, x.rect.x, x.rect.y));
    let n = all.iter().position(|x| x.handle == m.handle).map(|i| i + 1).unwrap_or(1);
    format!("Display {n} · {}×{}", m.rect.w, m.rect.h)
}

/// The capture/encode settings for a monitor, area, or specific window.
fn session_config(
    s: &Settings,
    mon: &Monitor,
    window: Option<(isize, u32, u32)>,
    area: Option<Area>,
    replay: Option<ReplayConfig>,
) -> SessionConfig {
    let (w, h) = if let Some((_, ww, wh)) = window {
        (ww.max(16), wh.max(16))
    } else {
        area.map(|a| (a.width, a.height)).unwrap_or((mon.rect.w.max(16) as u32, mon.rect.h.max(16) as u32))
    };
    let picture = if replay.is_some() { &s.clips.picture } else { &s.record.picture };
    let fps = picture.fps;
    let max_height = picture.max_height();
    let out = snip_record::output_size(w, h, max_height);
    SessionConfig {
        monitor: mon.handle,
        window: window.map(|(hwnd, _, _)| hwnd),
        area: if window.is_some() { None } else { area },
        fps,
        max_height,
        bitrate: snip_record::bitrate_for(out.0, out.1, fps, picture.bits_per_pixel()),
        codec: picture.video_codec(),
        cursor: picture.cursor,
        system_audio: s.record.system_audio.enabled.then(|| AudioInput {
            device: s.record.system_audio.device_id.clone(),
            fx: s.record.system_audio.fx(),
        }),
        mic: s.record.mic.enabled.then(|| AudioInput {
            device: s.record.mic.device_id.clone(),
            fx: s.record.mic.fx(),
        }),
        mixed_track: s.record.mixed_track,
        gpu_priority: replay.is_none() && s.performance.gpu_priority,
        replay,
    }
}

fn replay_dir(app: &App) -> PathBuf {
    app.dirs.data.join("Replay")
}

// ── recording ──────────────────────────────────────────────────────────────────────────────────────────────

fn activate_recording(
    app: &Arc<App>,
    source: Source,
    path: PathBuf,
    monitor: isize,
    area: Option<Area>,
    mic: bool,
    show_controls: bool,
    game_mode: bool,
) {
    let shared = matches!(source, Source::Replay(_));
    log::info!(
        "recording to {} with {}{}",
        path.display(),
        source.session().encoder(),
        if shared { " (from the instant replay session)" } else { "" }
    );
    *app.recording.lock() = Some(Active { source, started_ms: library::now_ms(), mic });
    if app.in_game() {
        sound::play(Cue::Start);
    }
    if show_controls {
        app.native.recbar_show(RecbarSpec {
            monitor,
            area: area.map(|a| (a.x, a.y, a.width, a.height)),
            mic,
            mic_muted: false,
            game_mode,
        });
    }
    app.refresh_tray();
    app.emit_recording();
}

fn start_recording(app: &Arc<App>, monitor: Option<isize>, area: Option<(i32, i32, u32, u32)>) {
    if app.recording.lock().is_some()
        || app.recording_starting.load(Ordering::Acquire)
        || app.recording_stopping.load(Ordering::Acquire)
    {
        return;
    }
    let s = app.settings.lock().clone();
    let Some(mon) = (match monitor {
        Some(h) => monitor_by_handle(h),
        None => screen::monitor_at_cursor(),
    }) else {
        return;
    };
    let area = area.map(|(x, y, w, h)| Area { x, y, width: w, height: h });
    let dir = s.recordings_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = library::unique(&dir, &format!("Snip {}", library::stamp()), "mp4");
    let cfg = session_config(&s, &mon, None, area, None);

    // Instant replay already captures this monitor the same way: record from it (nothing more to capture).
    let shared = app
        .replay
        .lock()
        .as_ref()
        .filter(|r| {
            s.clips.mode == "always" && area.is_none()
                && r.target == ReplayTarget::Monitor(mon.handle)
                && r.profile == replay_profile(&s)
                && s.clips.picture == s.record.picture
                && r.session.key().bitrate == cfg.bitrate
                && r.session.failure().is_none()
        })
        .map(|r| r.session.clone());
    if let Some(session) = shared {
        match session.start_recording(path.clone()) {
            Ok(()) => activate_recording(
                app,
                Source::Replay(session),
                path,
                mon.handle,
                area,
                s.record.mic.enabled,
                s.record.show_controls,
                s.performance.game_mode,
            ),
            Err(e) => log::error!("start recording: {e}"),
        }
        return;
    }

    // Starting a standalone session sets up capture + NVENC + audio: run off the app thread so hotkeys/tray stay responsive.
    if app.recording_starting.swap(true, Ordering::AcqRel) {
        return;
    }
    let tx = app.tx.lock().clone();
    let mon_handle = mon.handle;
    let mic = s.record.mic.enabled;
    let show_controls = s.record.show_controls;
    let game_mode = s.performance.game_mode;
    let spawned = std::thread::Builder::new().name("snip-record-start".into()).spawn(move || {
        let result = Session::start(cfg)
            .and_then(|session| session.start_recording(path.clone()).map(|_| session))
            .map(Source::Own)
            .map_err(|e| e.to_string());
        let _ = tx.send(Ev::RecordStarted { result, path, monitor: mon_handle, area, mic, show_controls, game_mode });
    });
    if let Err(e) = spawned {
        app.recording_starting.store(false, Ordering::Release);
        log::error!("start recording: {e}");
    }
}

fn record_started(
    app: &Arc<App>,
    result: Result<Source, String>,
    path: PathBuf,
    monitor: isize,
    area: Option<Area>,
    mic: bool,
    show_controls: bool,
    game_mode: bool,
) {
    app.recording_starting.store(false, Ordering::Release);
    match result {
        Ok(source) => {
            if app.recording.lock().is_some() {
                std::thread::spawn(move || {
                    let _ = stop_source(source);
                });
                return;
            }
            activate_recording(app, source, path, monitor, area, mic, show_controls, game_mode);
        }
        Err(e) => log::error!("start recording: {e}"),
    }
}

fn stop_source(source: Source) -> Result<RecordResult, String> {
    match source {
        Source::Replay(session) => session.stop_recording().map_err(|e| e.to_string()),
        Source::Own(session) => match session.stop() {
            Ok(Some(r)) => Ok(r),
            Ok(None) => Err("No video was captured. Start a new recording and try again.".into()),
            Err(e) => Err(e.to_string()),
        },
    }
}

fn finish_recording(app: &Arc<App>, started_ms: u64, result: Result<RecordResult, String>) {
    match result {
        Ok(r) => {
            let id = r.path.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            let (thumb, toast_thumb) = poster_files(app, &id, &r.poster);
            let bytes = std::fs::metadata(&r.path).map(|m| m.len()).unwrap_or(r.bytes);
            let secs = r.duration_ms / 1000;
            log::info!("recorded {} ms, {} frames, {} dropped", r.duration_ms, r.frames, r.dropped);
            app.library.lock().add(Capture {
                id: id.clone(),
                kind: Kind::Video,
                path: r.path.to_string_lossy().into_owned(),
                thumb,
                created_ms: started_ms,
                width: r.width,
                height: r.height,
                bytes,
                duration_ms: Some(r.duration_ms),
                fps: Some(r.fps),
                audio_tracks: Some(r.audio_tracks.clone()),
                saved_to: Vec::new(),
                clip: false,
            });
            app.captures_changed();
            if app.in_game() {
                sound::play(Cue::Stop);
            } else {
                app.show_notification(ToastSpec {
                    id,
                    title: "Recording saved".into(),
                    subtitle: format!(
                        "{}:{:02} · {}×{} · {} fps · {}",
                        secs / 60,
                        secs % 60,
                        r.width,
                        r.height,
                        r.fps,
                        tracks_text(r.audio_tracks.len())
                    ),
                    thumb: toast_thumb,
                    video: true,
                    monitor: None,
                });
            }
        }
        Err(e) => log::error!("finish recording: {e}"),
    }
    app.trim();
}

fn stop_recording(app: &Arc<App>) {
    let Some(active) = app.recording.lock().take() else { return };
    app.native.recbar_hide();
    app.refresh_tray();
    app.emit_recording();
    let started_ms = active.started_ms;
    let source = active.source;
    app.recording_stopping.store(true, Ordering::Release);
    let tx = app.tx.lock().clone();
    let spawned = std::thread::Builder::new().name("snip-record-stop".into()).spawn(move || {
        let result = stop_source(source);
        let _ = tx.send(Ev::RecordStopped { started_ms, result });
    });
    if let Err(e) = spawned {
        app.recording_stopping.store(false, Ordering::Release);
        log::error!("stop recording: {e}");
    }
}

fn record_stopped(app: &Arc<App>, started_ms: u64, result: Result<RecordResult, String>) {
    app.recording_stopping.store(false, Ordering::Release);
    finish_recording(app, started_ms, result);
}

fn stop_recording_sync(app: &Arc<App>) {
    let Some(active) = app.recording.lock().take() else { return };
    app.native.recbar_hide();
    app.refresh_tray();
    app.emit_recording();
    let result = stop_source(active.source);
    finish_recording(app, active.started_ms, result);
}

fn set_mic(app: &Arc<App>, muted: Option<bool>) {
    let state = {
        let g = app.recording.lock();
        let Some(a) = g.as_ref() else { return };
        if !a.mic {
            return;
        }
        let s = a.source.session();
        let m = muted.unwrap_or(!s.mic_muted());
        s.set_mic_muted(m);
        m
    };
    app.native.recbar_mic(state);
    app.emit_recording();
}

// ── instant replay ─────────────────────────────────────────────────────────────────────────────────────────

/// How long "games" mode keeps the buffer after the game left the screen (alt-tab, a menu, the game closed).
const GAMES_GRACE: Duration = Duration::from_secs(90);
/// Wait this long after the last settings tweak (e.g. dragging Clip Length slider) before restarting instant replay.
const REPLAY_DEBOUNCE: Duration = Duration::from_millis(450);

fn arm_replay_debounce(app: &Arc<App>) {
    if app.replay_debounce_armed.swap(true, Ordering::AcqRel) {
        return;
    }
    let app_c = app.clone();
    let spawned = std::thread::Builder::new().name("snip-replay-debounce".into()).spawn(move || {
        loop {
            let target = *app_c.replay_debounce_until.lock();
            match target {
                Some(until) => {
                    let now = Instant::now();
                    if now < until {
                        std::thread::sleep(until - now);
                        continue;
                    }
                }
                None => break,
            }
            break;
        }
        app_c.replay_debounce_armed.store(false, Ordering::Release);
        app_c.send(Ev::ReplayCheck);
    });
    if spawned.is_err() {
        app.replay_debounce_armed.store(false, Ordering::Release);
    }
}

struct WantedReplay {
    target: ReplayTarget,
    mon: Monitor,
    window: Option<(isize, u32, u32)>,
    label: String,
}

fn monitor_for_rect(rect: screen::Rect) -> Option<Monitor> {
    let cx = rect.x + rect.w / 2;
    let cy = rect.y + rect.h / 2;
    screen::monitors()
        .into_iter()
        .find(|m| m.rect.contains(cx, cy))
        .or_else(primary_monitor)
}

fn resolve_wanted_replay(
    s: &Settings,
    current_target: Option<ReplayTarget>,
    fullscreen: Option<screen::Fullscreen>,
) -> (Option<WantedReplay>, Option<String>) {
    if s.clips.mode == "off" {
        return (None, None);
    }
    match &s.clips.source {
        ClipSource::Auto => {
            let wanted_handle = match s.clips.mode.as_str() {
                "always" => match current_target {
                    Some(ReplayTarget::Monitor(h)) if monitor_by_handle(h).is_some() => Some(h),
                    _ => primary_monitor().map(|m| m.handle),
                },
                "games" => fullscreen.map(|f| f.monitor),
                _ => None,
            };
            let wanted = wanted_handle.and_then(monitor_by_handle).map(|mon| WantedReplay {
                target: ReplayTarget::Monitor(mon.handle),
                label: monitor_label(&mon),
                mon,
                window: None,
            });
            (wanted, None)
        }
        ClipSource::Display { device_name, .. } => {
            let Some(mon) = monitor_by_device(device_name) else {
                return (None, Some("Waiting for the selected display".into()));
            };
            if s.clips.mode == "games" && fullscreen.map(|f| f.monitor) != Some(mon.handle) {
                return (None, None);
            }
            let wanted = Some(WantedReplay {
                target: ReplayTarget::Monitor(mon.handle),
                label: monitor_label(&mon),
                mon,
                window: None,
            });
            (wanted, None)
        }
        ClipSource::Window { hwnd, title, process } => {
            if let Some(w) = screen::resolve_window(*hwnd, process, title) {
                if s.clips.mode == "games" && fullscreen.map(|f| f.hwnd) != Some(*hwnd) {
                    return (None, Some("Waiting for the selected window to go fullscreen".into()));
                }
                if let Some(mon) = monitor_for_rect(w.rect) {
                    let ww = w.rect.w.max(16) as u32;
                    let wh = w.rect.h.max(16) as u32;
                    return (
                        Some(WantedReplay {
                            target: ReplayTarget::Window(w.hwnd),
                            mon,
                            window: Some((w.hwnd, ww, wh)),
                            label: format!("{} · {}×{}", w.app_name, w.rect.w, w.rect.h),
                        }),
                        None,
                    );
                }
            }
            let name = screen::friendly_app_name(process, title);
            let label = if name.is_empty() { "window".to_string() } else { name };
            (None, Some(format!("Waiting for {label}")))
        }
    }
}

/// Starts, stops or moves instant replay to match the settings and what is on screen. Runs every second.
fn replay_check(app: &Arc<App>) {
    let s = app.settings.lock().clone();
    let fullscreen = screen::fullscreen_app();
    let prof = replay_profile(&s);
    let current = app.replay.lock().as_ref().map(|r| {
        let closed = r.session.target_closed()
            || matches!(r.target, ReplayTarget::Window(h) if !screen::window_ready(h));
        (r.target, r.profile.clone(), r.seconds, r.session.failure(), closed, r.session.refresh_guard())
    });
    // A recording can keep its old session after the configured replay source changes.
    let attached = app.recording.lock().as_ref().is_some_and(|a| {
        matches!(&a.source, Source::Replay(session) if app.replay.lock().as_ref().is_some_and(|r| Arc::ptr_eq(session, &r.session)))
    });

    let (wanted, waiting_msg) = resolve_wanted_replay(&s, current.as_ref().map(|c| c.0), fullscreen);
    let waiting_changed = {
        let mut slot = app.replay_waiting.lock();
        if *slot != waiting_msg {
            *slot = waiting_msg;
            true
        } else {
            false
        }
    };

    if let Some((cur_target, p, seconds, failure, closed, frozen)) = &current {
        let healthy = failure.is_none() && !*closed && !*frozen;
        // No new frames or audio enter the ring while frozen. Re-entry starts a fresh timeline.
        if *frozen && s.clips.mode == "games" && wanted.is_none() && !*closed
            && *p == prof && s.clips.seconds == *seconds && failure.is_none() {
            let mut since = app.frozen_since.lock();
            let first = since.is_none();
            let retain = since.get_or_insert_with(Instant::now).elapsed() < GAMES_GRACE;
            drop(since);
            if first { app.refresh_tray(); }
            if retain { return; }
        }
        *app.frozen_since.lock() = None;
        let keep = match &wanted {
            Some(w) => w.target == *cur_target && *p == prof && s.clips.seconds == *seconds && healthy,
            None => false,
        };
        if attached && !keep {
            // The manual recording owns its session until Stop. Never offer its old source as a clip.
            app.replay.lock().take();
            app.refresh_tray();
            app.emit_replay();
            return;
        }
        if keep {
            *app.replay_pending_cfg.lock() = None;
            *app.replay_debounce_until.lock() = None;
            if waiting_changed {
                app.emit_replay();
            }
            return;
        }
        // Only debounce when keeping the same target and tweaking fps/quality/clip-length; target switches happen at once.
        let settings_only_change = wanted.as_ref().map(|w| w.target == *cur_target).unwrap_or(false) && healthy;
        if settings_only_change {
            let desired = (prof.clone(), s.clips.seconds);
            let mut pending = app.replay_pending_cfg.lock();
            if pending.as_ref() != Some(&desired) {
                *pending = Some(desired);
                *app.replay_debounce_until.lock() = Some(Instant::now() + REPLAY_DEBOUNCE);
                drop(pending);
                arm_replay_debounce(app);
                return;
            }
            drop(pending);
            if app.replay_debounce_until.lock().map(|u| Instant::now() < u).unwrap_or(false) {
                arm_replay_debounce(app);
                return;
            }
        }
        *app.replay_pending_cfg.lock() = None;
        *app.replay_debounce_until.lock() = None;
        if let Some(f) = failure {
            log::warn!("instant replay stopped: {f}");
            *app.replay_retry_at.lock() = Some(Instant::now() + Duration::from_secs(5));
        } else if *closed {
            log::info!("instant replay target window closed or minimized");
        }
        stop_replay(app);
    } else {
        *app.replay_pending_cfg.lock() = None;
        *app.replay_debounce_until.lock() = None;
        if waiting_changed {
            app.emit_replay();
        }
    }
    let Some(wanted) = wanted else { return };
    if app.replay_starting.load(Ordering::Acquire) {
        return;
    }
    if app.replay_retry_at.lock().map(|t| Instant::now() < t).unwrap_or(false) {
        return;
    }
    app.replay_starting.store(true, Ordering::Release);
    let cfg = session_config(
        &s,
        &wanted.mon,
        wanted.window,
        None,
        Some(ReplayConfig { seconds: s.clips.seconds, dir: replay_dir(app) }),
    );
    let target = wanted.target;
    let label = wanted.label;
    let seconds = s.clips.seconds;
    let guard: Option<Box<dyn Fn() -> bool + Send + Sync>> = if s.clips.mode == "games" {
        Some(Box::new(move || fullscreen.is_some_and(screen::still_fullscreen)))
    } else if let ReplayTarget::Window(hwnd) = target {
        Some(Box::new(move || screen::window_ready(hwnd)))
    } else {
        None
    };
    let tx = app.tx.lock().clone();
    // Starting takes a moment (more while a game loads): not on the app's thread.
    if let Err(e) = std::thread::Builder::new()
        .name("snip-replay-start".into())
        .spawn(move || {
            let session = Session::start_guarded(cfg, guard).map_err(|e| e.to_string());
            let _ = tx.send(Ev::ReplayStarted { session, target, label, seconds, profile: prof });
        })
    {
        app.replay_starting.store(false, Ordering::Release);
        log::error!("replay start thread: {e}");
    }
}

fn stop_replay(app: &Arc<App>) {
    let Some(r) = app.replay.lock().take() else { return };
    // A clip being saved holds the session a moment longer; stopping joins a few threads: not on this thread.
    std::thread::spawn(move || {
        let _ = r.session.stop();
        drop(r);
    });
    log::info!("instant replay off");
    app.refresh_tray();
    app.emit_replay();
}

fn target_matches_source(target: ReplayTarget, source: &ClipSource) -> bool {
    match (target, source) {
        (ReplayTarget::Monitor(_), ClipSource::Auto) => true,
        (ReplayTarget::Monitor(h), ClipSource::Display { device_name, .. }) => {
            monitor_by_device(device_name).map(|m| m.handle) == Some(h)
        }
        (ReplayTarget::Window(h), ClipSource::Window { hwnd, title, process }) => {
            h == *hwnd && screen::resolve_window(*hwnd, process, title).is_some()
        }
        _ => false,
    }
}

fn replay_started(
    app: &Arc<App>,
    session: Result<Session, String>,
    target: ReplayTarget,
    label: String,
    seconds: u32,
    prof: String,
) {
    app.replay_starting.store(false, Ordering::Release);
    match session {
        Ok(session) => {
            let s = app.settings.lock().clone();
            let stale = s.clips.mode == "off"
                || replay_profile(&s) != prof
                || s.clips.seconds != seconds
                || !target_matches_source(target, &s.clips.source);
            if stale {
                std::thread::spawn(move || {
                    let _ = session.stop();
                });
            } else {
                let (width, height) = session.size();
                log::info!(
                    "instant replay on: {label}, {seconds} s, {width}x{height} at {} fps, {}",
                    session.fps(),
                    session.encoder()
                );
                *app.replay.lock() = Some(Replay { session: Arc::new(session), target, seconds, label, profile: prof });
                *app.replay_retry_at.lock() = None;
                *app.replay_waiting.lock() = None;
            }
        }
        Err(e) => {
            log::warn!("instant replay couldn't start: {e}");
            *app.replay_retry_at.lock() = Some(Instant::now() + Duration::from_secs(15));
        }
    }
    app.refresh_tray();
    app.emit_replay();
    // Settings may have changed while it started.
    replay_check(app);
}

fn save_clip(app: &Arc<App>) {
    let s = app.settings.lock().clone();
    let session = app.replay.lock().as_ref().map(|r| r.session.clone());
    let Some(session) = session else { return };
    if app.replay_saving.swap(true, Ordering::AcqRel) {
        return; // one at a time
    }
    app.emit_replay();
    let dir = s.clips_dir();
    let _ = std::fs::create_dir_all(&dir);
    let base = app.library.lock().new_id(&format!("Clip {}", library::stamp()));
    let path = library::unique(&dir, &base, "mp4");
    let seconds = s.clips.seconds;
    let tx = app.tx.lock().clone();
    if let Err(e) = std::thread::Builder::new()
        .name("snip-save-clip".into())
        .spawn(move || {
            let r = session.save_clip(seconds, path).map_err(|e| e.to_string());
            let _ = tx.send(Ev::ClipDone(r));
        })
    {
        app.replay_saving.store(false, Ordering::Release);
        app.emit_replay();
        log::error!("save clip: {e}");
    }
}

fn clip_done(app: &Arc<App>, r: Result<ClipResult, String>) {
    app.replay_saving.store(false, Ordering::Release);
    app.emit_replay();
    let s = app.settings.lock().clone();
    match r {
        Ok(c) => {
            let id = c.path.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            let (thumb, toast_thumb) = poster_files(app, &id, &c.poster);
            log::info!("clip saved: {} ({} ms, {} frames)", c.path.display(), c.duration_ms, c.frames);
            app.add_capture(Capture {
                id: id.clone(),
                kind: Kind::Video,
                path: c.path.to_string_lossy().into_owned(),
                thumb,
                created_ms: library::now_ms(),
                width: c.width,
                height: c.height,
                bytes: c.bytes,
                duration_ms: Some(c.duration_ms),
                fps: Some(c.fps),
                audio_tracks: Some(c.audio_tracks.clone()),
                saved_to: Vec::new(),
                clip: true,
            });
            if s.clips.sound {
                sound::play(Cue::Clip);
            }
            if !app.in_game() {
                let secs = (c.duration_ms + 500) / 1000;
                app.show_notification(ToastSpec {
                    id,
                    title: "Clip saved".into(),
                    subtitle: format!("Last {secs} s · {}×{} · {}", c.width, c.height, tracks_text(c.audio_tracks.len())),
                    thumb: toast_thumb,
                    video: true,
                    monitor: None,
                });
            }
        }
        Err(e) => log::error!("save clip: {e}"),
    }
}

fn toggle_replay(app: &Arc<App>) {
    let mut s = app.settings.lock().clone();
    if !s.general.privacy_setup_done {
        app.send(Ev::Open { focus: None });
        return;
    }
    if s.clips.mode == "off" {
        s.clips.mode = app.last_replay_mode.lock().clone();
    } else {
        *app.last_replay_mode.lock() = s.clips.mode.clone();
        s.clips.mode = "off".into();
    }
    s.normalize();
    *app.settings.lock() = s.clone();
    if let Err(e) = s.save(&app.settings_file()) {
        log::warn!("settings: {e}");
    }
    let _ = app.handle.emit("settings-changed", &s);
    app.apply_hotkeys(&s);
    replay_check(app);
    app.emit_replay();
}

// ── hotkeys & launch argument parsing ──────────────────────────────────────────────────────────────────────

/// Builds the active global hotkey table for the keyboard hook.
/// When clipping (`clips.mode`) is `"off"`, `HK_CLIP` is omitted so the keybind is not intercepted at all.
/// When `general.replace_windows_snip` is enabled, Windows 11 Snipping Tool's `Win + Shift + R` recording
/// shortcut is also claimed unless already used by a configured shortcut.
pub(crate) fn build_hotkeys(s: &Settings) -> Vec<(u32, hook::Hotkey)> {
    let mut list = vec![
        (HK_SNIP, s.hotkeys.snip.native()),
        (HK_RECORD, s.hotkeys.record.native()),
    ];
    if s.clips.mode != "off" {
        list.push((HK_CLIP, s.hotkeys.clip.native()));
    }
    let win_snip = hook::Hotkey::new(false, false, true, true, 'S' as u32);
    if s.general.replace_windows_snip && s.hotkeys.snip.native() != win_snip {
        // Keep the Windows shortcut active alongside a custom Snip shortcut.
        list.retain(|(_, hotkey)| *hotkey != win_snip);
        list.push((HK_WIN_SNIP, win_snip));
    }
    if s.general.replace_windows_snip && s.hotkeys.print_screen {
        let prt = hook::Hotkey::new(false, false, false, false, 0x2C);
        if !list.iter().any(|(_, h)| *h == prt) {
            list.push((HK_PRINT, prt));
        }
    }
    if s.general.replace_windows_snip {
        let win_rec = hook::Hotkey::new(false, false, true, true, 'R' as u32);
        if !list.iter().any(|(_, h)| *h == win_rec) {
            list.push((HK_WIN_RECORD, win_rec));
        }
    }
    if !s.general.replace_windows_snip {
        let reserved = [
            win_snip,
            hook::Hotkey::new(false, false, true, true, 'R' as u32),
            hook::Hotkey::new(false, false, false, false, 0x2C),
        ];
        list.retain(|(_, hotkey)| !reserved.contains(hotkey));
    }
    list
}

fn tray_snip_label(s: &Settings) -> String {
    if build_hotkeys(s).iter().any(|(id, _)| *id == HK_SNIP) {
        format!("Snip\t{}", s.hotkeys.snip.label)
    } else {
        "Snip".into()
    }
}

// ── the event loop of the app (one thread) ─────────────────────────────────────────────────────────────────

fn worker(app: Arc<App>, rx: Receiver<Ev>) {
    let mut ticks = 0u64;
    for ev in rx {
        match ev {
            Ev::Hotkey(HK_SNIP | HK_WIN_SNIP | HK_PRINT) => app.send(Ev::Snip { mode: None, hide_window: false }),
            Ev::Hotkey(HK_RECORD) => {
                if app.recording.lock().is_some() {
                    stop_recording(&app);
                } else if !app.recording_starting.load(Ordering::Acquire) && !app.recording_stopping.load(Ordering::Acquire) {
                    let region = app.settings.lock().record.target == "region";
                    app.send(Ev::Record { region });
                }
            }
            Ev::Hotkey(HK_WIN_RECORD) => {
                if app.recording.lock().is_some() {
                    stop_recording(&app);
                } else if !app.recording_starting.load(Ordering::Acquire) && !app.recording_stopping.load(Ordering::Acquire) {
                    app.send(Ev::Record { region: true });
                }
            }
            Ev::Hotkey(HK_CLIP) => {
                if app.settings.lock().clips.mode != "off" {
                    save_clip(&app);
                }
            }
            Ev::Clip => save_clip(&app),
            Ev::Uninstall(reply) => {
                let result = app.require_idle("uninstalling").and_then(|_| uninstall::start());
                let started = result.is_ok();
                let _ = reply.send(result);
                if started {
                    quit(&app);
                    break;
                }
            }
            Ev::InstallUpdate(file, reply) => match update::apply(&app, file) {
                Ok(()) => {
                    let _ = reply.send(Ok(()));
                    quit(&app);
                    break;
                }
                Err(error) => { let _ = reply.send(Err(error)); }
            },
            Ev::Hotkey(_) => {}
            Ev::ClipDone(r) => clip_done(&app, r),
            Ev::ReplayCheck => {
                replay_check(&app);
                app.emit_replay();
            }
            Ev::ReplayStarted { session, target, label, seconds, profile } => {
                replay_started(&app, session, target, label, seconds, profile)
            }
            Ev::ReplayToggle => toggle_replay(&app),
            Ev::Captured(h) => {
                let which = app.capture_which.lock().take().unwrap_or_else(|| "snip".into());
                let _ = app.handle.emit(
                    "hotkey-captured",
                    json!({ "which": which, "hotkey": h.map(settings::Hotkey::from_native), "rejected": null }),
                );
            }
            Ev::CaptureRejected(h) => {
                let which = app.capture_which.lock().clone().unwrap_or_else(|| "snip".into());
                let _ = app.handle.emit("hotkey-captured", json!({ "which": which, "hotkey": null, "rejected": h.label() }));
            }
            Ev::Snip { mode, hide_window } => {
                let s = app.settings.lock().clone();
                if hide_window {
                    if let Some(w) = app.handle.get_webview_window("main") {
                        if w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false) {
                            let _ = w.hide();
                            app.restore_window.store(true, Ordering::Relaxed);
                            std::thread::sleep(Duration::from_millis(220));
                        }
                    }
                }
                app.native.snip(SnipRequest {
                    mode: mode.unwrap_or(s.capture.default_mode).native(),
                    record: false,
                    copy: s.capture.copy_to_clipboard,
                });
            }
            Ev::Record { region } => {
                if app.recording.lock().is_some()
                    || app.recording_starting.load(Ordering::Acquire)
                    || app.recording_stopping.load(Ordering::Acquire)
                {
                    continue;
                }
                if region {
                    if let Some(w) = app.handle.get_webview_window("main") {
                        if w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false) {
                            let _ = w.hide();
                            app.restore_window.store(true, Ordering::Relaxed);
                            std::thread::sleep(Duration::from_millis(220));
                        }
                    }
                    app.native.snip(SnipRequest {
                        mode: snip_native::Mode::Rect,
                        record: true,
                        copy: app.settings.lock().capture.copy_to_clipboard,
                    });
                } else {
                    close_gallery(&app);
                    start_recording(&app, None, None);
                }
            }
            Ev::RecordStarted { result, path, monitor, area, mic, show_controls, game_mode } => {
                record_started(&app, result, path, monitor, area, mic, show_controls, game_mode);
            }
            Ev::Stop => stop_recording(&app),
            Ev::RecordStopped { started_ms, result } => {
                record_stopped(&app, started_ms, result);
            }
            Ev::Mic(m) => set_mic(&app, m),
            Ev::Open { focus } => open_main(&app, focus),
            Ev::Tick => {
                ticks += 1;
                let failure = app.recording.lock().as_ref().and_then(|a| a.source.session().recording_failure());
                if let Some(f) = failure {
                    log::warn!("recording stopped: {f}");
                    stop_recording(&app);
                } else if app.recording.lock().is_some() {
                    app.emit_recording();
                }
                replay_check(&app);
                if app.replay_running() {
                    app.emit_replay();
                }
                // Once a minute: memory back to Windows when nothing runs.
                if ticks % 60 == 0 {
                    app.trim();
                }
            }
            Ev::Ui(u) => match u {
                UiEvent::Snipped { png, width, height, thumb, monitor, clipboard_bgra } => {
                    save_snip(&app, png, width, height, thumb, monitor, clipboard_bgra);
                    restore(&app);
                }
                UiEvent::RecordArea { monitor, x, y, width, height } => {
                    close_gallery(&app);
                    start_recording(&app, Some(monitor), Some((x, y, width, height)));
                }
                UiEvent::Cancelled { .. } => restore(&app),
                UiEvent::ToastClicked { id } => {
                    if !id.is_empty() {
                        open_main(&app, Some(id));
                    }
                }
                UiEvent::RecbarStop => stop_recording(&app),
                UiEvent::RecbarMic => set_mic(&app, None),
                UiEvent::Failed(e) => {
                    log::error!("capture: {e}");
                    restore(&app);
                }
            },
        }
    }
}

fn restore(app: &Arc<App>) {
    if app.restore_window.swap(false, Ordering::Relaxed) {
        if let Some(w) = app.handle.get_webview_window("main") {
            let _ = w.show();
            let _ = w.set_focus();
        }
    }
}

fn quit(app: &Arc<App>) {
    // The installer's clean way out: a running recording (or in-flight stop/clip) finishes first.
    app.stop_audio_monitor();
    stop_recording_sync(app);
    let wait = Instant::now();
    while (app.recording_stopping.load(Ordering::Acquire) || app.replay_saving.load(Ordering::Acquire))
        && wait.elapsed() < Duration::from_secs(10)
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Some(r) = app.replay.lock().take() {
        let _ = r.session.stop();
    }
    hook::stop();
    app.handle.exit(0);
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LaunchAction {
    Quit,
    Snip(Option<SnipMode>),
    RecordToggle,
    RecordAreaOrStop,
    Clip,
    Open,
    None,
}

fn parse_clip_mode(lower_uri: &str) -> Option<SnipMode> {
    if lower_uri.contains("clippingmode=window") || lower_uri.contains("?window") || lower_uri.contains("&window") {
        Some(SnipMode::Window)
    } else if lower_uri.contains("clippingmode=freeform")
        || lower_uri.contains("?freeform")
        || lower_uri.contains("&freeform")
    {
        Some(SnipMode::Free)
    } else if lower_uri.contains("clippingmode=fullscreen")
        || lower_uri.contains("?fullscreen")
        || lower_uri.contains("&fullscreen")
    {
        Some(SnipMode::Full)
    } else if lower_uri.contains("clippingmode=rectangle")
        || lower_uri.contains("?rectangle")
        || lower_uri.contains("&rectangle")
    {
        Some(SnipMode::Rect)
    } else {
        None
    }
}

pub(crate) fn parse_launch_action(args: &[String], first: bool) -> LaunchAction {
    if args.iter().any(|a| a == "--quit") {
        return LaunchAction::Quit;
    }
    for a in args {
        let lower = a.to_ascii_lowercase();
        if lower.starts_with("ms-screenclip:") {
            if lower.contains("/video")
                || lower.contains("clippingmode=video")
                || lower.starts_with("ms-screenclip:record")
            {
                return LaunchAction::RecordAreaOrStop;
            }
            return LaunchAction::Snip(parse_clip_mode(&lower));
        }
        if lower.starts_with("ms-screensketch:") {
            if lower.contains("/video") || lower.contains("clippingmode=video") {
                return LaunchAction::RecordAreaOrStop;
            }
            if lower.contains("clippingmode=") || lower.contains("/capture") {
                return LaunchAction::Snip(parse_clip_mode(&lower));
            }
            return LaunchAction::Open;
        }
    }
    if args.iter().any(|a| a == "--snip") {
        return LaunchAction::Snip(None);
    }
    if args.iter().any(|a| a == "--record") {
        return LaunchAction::RecordToggle;
    }
    if args.iter().any(|a| a == "--clip") {
        return LaunchAction::Clip;
    }
    let background = args.iter().any(|a| a == "--background");
    if !background || !first {
        LaunchAction::Open
    } else {
        LaunchAction::None
    }
}

fn handle_args(app: &Arc<App>, args: &[String], first: bool) {
    match parse_launch_action(args, first) {
        LaunchAction::Quit => quit(app),
        LaunchAction::Snip(mode) => app.send(Ev::Snip { mode, hide_window: false }),
        LaunchAction::RecordToggle => app.send(Ev::Hotkey(HK_RECORD)),
        LaunchAction::RecordAreaOrStop => app.send(Ev::Hotkey(HK_WIN_RECORD)),
        LaunchAction::Clip => app.send(Ev::Clip),
        LaunchAction::Open => app.send(Ev::Open { focus: None }),
        LaunchAction::None => {}
    }
}

fn build_tray(app: &AppHandle, state: &Arc<App>) -> tauri::Result<()> {
    let s = state.settings.lock().clone();
    let snip_i = MenuItem::with_id(app, "snip", tray_snip_label(&s), true, None::<&str>)?;
    let rec_i = MenuItem::with_id(app, "record", format!("Record screen\t{}", s.hotkeys.record.label), true, None::<&str>)?;
    let area_i = MenuItem::with_id(app, "record-area", "Record an area", true, None::<&str>)?;
    let clip_text = if s.clips.mode == "off" {
        "Save clip (off)".to_string()
    } else {
        format!("Save clip ({} s)\t{}", s.clips.seconds, s.hotkeys.clip.label)
    };
    let clip_i = MenuItem::with_id(app, "clip", clip_text, false, None::<&str>)?;
    let replay_i = CheckMenuItem::with_id(app, "replay", "Instant replay", true, s.clips.mode != "off", None::<&str>)?;
    let open_i = MenuItem::with_id(app, "open", "Open Snip", true, None::<&str>)?;
    let quit_i = MenuItem::with_id(app, "quit", "Quit Snip", true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let sep3 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&snip_i, &rec_i, &area_i, &sep1, &clip_i, &replay_i, &sep2, &open_i, &sep3, &quit_i])?;
    *state.tray_snip.lock() = Some(snip_i);
    *state.tray_record.lock() = Some(rec_i);
    *state.tray_clip.lock() = Some(clip_i);
    *state.tray_replay.lock() = Some(replay_i);
    let s1 = state.clone();
    let s2 = state.clone();
    TrayIconBuilder::with_id("snip")
        .icon(Image::from_bytes(TRAY)?)
        .tooltip("Snip")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |_app, e| match e.id().as_ref() {
            "snip" => s1.send(Ev::Snip { mode: None, hide_window: true }),
            "record" => s1.send(Ev::Hotkey(HK_RECORD)),
            "record-area" => s1.send(Ev::Record { region: true }),
            "clip" => s1.send(Ev::Clip),
            "replay" => s1.send(Ev::ReplayToggle),
            "open" => s1.send(Ev::Open { focus: None }),
            "quit" => quit(&s1),
            _ => {}
        })
        .on_tray_icon_event(move |_tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                s2.send(Ev::Open { focus: None });
            }
        })
        .build(app)?;
    Ok(())
}

fn main() {
    update::finish_restart();
    let dirs = system::Dirs::find();
    // The uninstaller has already closed the tray process. Do not start hooks or re-apply settings.
    if std::env::args().nth(1).as_deref() == Some("--restore-windows") {
        if default_snip::restore().is_err() {
            std::process::exit(1);
        }
        system::set_autostart(false);
        let file = dirs.data.join("settings.json");
        if file.is_file() {
            let mut settings = Settings::load(&file, &dirs.videos, &dirs.pictures);
            settings.general.replace_windows_snip = false;
            settings.general.privacy_setup_done = false;
            settings.record.mic.enabled = false;
            settings.clips.mode = "off".into();
            if settings.save(&file).is_err() { std::process::exit(1); }
        }
        return;
    }
    #[cfg(debug_assertions)]
    system::init_log(&dirs.data);
    log::info!("Snip {} starting", env!("CARGO_PKG_VERSION"));

    let app_state: Arc<Mutex<Option<Arc<App>>>> = Arc::new(Mutex::new(None));
    let for_instance = app_state.clone();
    let dirs_cell = Mutex::new(Some(dirs));

    let result = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(move |_app, args, _cwd| {
            if let Some(a) = for_instance.lock().as_ref() {
                handle_args(a, &args, false);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            update::check_update,
            update::install_update,
            uninstall::uninstall_snip,
            commands::list_captures,
            commands::delete_captures,
            commands::delete_all_captures,
            commands::save_captures,
            commands::copy_capture,
            commands::editor_image,
            commands::save_edited_image,
            commands::trim_capture,
            commands::open_capture,
            commands::reveal_capture,
            commands::get_settings,
            commands::set_settings,
            commands::list_audio_devices,
            commands::start_audio_monitor,
            commands::stop_audio_monitor,
            commands::prepare_video_tracks,
            commands::export_capture_video,
            commands::export_capture_audio,
            commands::copy_capture_with_tracks,
            commands::apply_capture_tracks,
            commands::capture_hotkey,
            commands::cancel_hotkey_capture,
            commands::start_snip,
            commands::start_recording,
            commands::stop_recording,
            commands::get_recording_state,
            commands::set_mic_muted,
            commands::get_status,
            commands::get_default_snip_status,
            commands::apply_default_snip,
            commands::restore_default_snip,
            commands::open_default_apps,
            commands::remove_windows_snipping_tool,
            commands::get_replay_state,
            commands::list_capture_sources,
            commands::save_clip,
            commands::open_external,
        ])
        .setup(move |tauri_app| {
            let handle = tauri_app.handle().clone();
            let dirs = dirs_cell.lock().take().expect("setup runs once");
            let settings = Settings::load(&dirs.data.join("settings.json"), &dirs.videos, &dirs.pictures);
            let library = Library::load(dirs.data.join("library.json"), &dirs.screenshots);
            let (tx, rx) = channel::<Ev>();

            let ui_tx = Mutex::new(tx.clone());
            let native = NativeUi::start(move |e| {
                let _ = ui_tx.lock().send(Ev::Ui(e));
            })
            .map_err(|e| format!("native UI: {e}"))?;

            snip_record::clean_replay_dir(&dirs.data.join("Replay"));
            let app = Arc::new(App {
                handle: handle.clone(),
                dirs,
                settings: Mutex::new(settings.clone()),
                library: Mutex::new(library),
                native,
                tx: Mutex::new(tx.clone()),
                recording: Mutex::new(None),
                recording_starting: AtomicBool::new(false),
                recording_stopping: AtomicBool::new(false),
                replay: Mutex::new(None),
                replay_starting: AtomicBool::new(false),
                replay_saving: AtomicBool::new(false),
                replay_pending_cfg: Mutex::new(None),
                replay_debounce_until: Mutex::new(None),
                replay_debounce_armed: AtomicBool::new(false),
                replay_retry_at: Mutex::new(None),
                replay_waiting: Mutex::new(None),
                frozen_since: Mutex::new(None),
                last_replay_mode: Mutex::new(if settings.clips.mode == "off" { "games".into() } else { settings.clips.mode.clone() }),
                capture_which: Mutex::new(None),
                restore_window: AtomicBool::new(false),
                audio_monitor: Mutex::new(None),
                tray_snip: Mutex::new(None),
                tray_record: Mutex::new(None),
                tray_clip: Mutex::new(None),
                tray_replay: Mutex::new(None),
            });
            *app_state.lock() = Some(app.clone());
            tauri_app.manage(app.clone());

            // Hotkeys: the hook thread only forwards.
            let hook_tx = Mutex::new(tx.clone());
            if let Err(e) = hook::start(move |e| {
                let ev = match e {
                    hook::HookEvent::Hotkey(id) => Ev::Hotkey(id),
                    hook::HookEvent::Captured(h) => Ev::Captured(h),
                    hook::HookEvent::Rejected(h) => Ev::CaptureRejected(h),
                };
                let _ = hook_tx.lock().send(ev);
            }) {
                log::error!("{e}");
            }
            build_tray(&handle, &app)?;
            app.apply_hotkeys(&settings);
            app.allow_folders(&settings);
            system::set_autostart(settings.general.start_with_windows);
            if settings.general.replace_windows_snip {
                if let Err(e) = default_snip::apply() {
                    log::warn!("default snip registration: {e}");
                }
            }
            if let Err(e) = settings.save(&app.settings_file()) {
                log::warn!("settings: {e}");
            }

            {
                let app = app.clone();
                std::thread::Builder::new().name("snip-app".into()).spawn(move || worker(app, rx))?;
            }
            {
                // Load the GPU encoder now, so the record key starts recording at once; the clock starts after.
                let app = app.clone();
                let codec = settings.record.picture.video_codec();
                let tick = Mutex::new(tx.clone());
                std::thread::Builder::new().name("snip-warmup".into()).spawn(move || {
                    match snip_record::warm_up(codec) {
                        Ok(name) => log::info!("encoder: {name}"),
                        Err(e) => log::warn!("encoder warm-up: {e}"),
                    }
                    if app.settings.lock().clips.mode == "off" {
                        app.trim();
                    }
                    loop {
                        if tick.lock().send(Ev::Tick).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_secs(1));
                    }
                })?;
            }
            let args: Vec<String> = std::env::args().skip(1).collect();
            if !app.settings.lock().general.privacy_setup_done && parse_launch_action(&args, true) != LaunchAction::Quit {
                app.send(Ev::Open { focus: None });
            } else {
                handle_args(&app, &args, true);
            }
            Ok(())
        })
        .build(tauri::generate_context!());

    match result {
        Ok(app) => app.run(|app, ev| match ev {
            tauri::RunEvent::ExitRequested { api, code, .. } => {
                // Closing the window leaves Snip in the tray; only Quit exits.
                if code.is_none() {
                    api.prevent_exit();
                }
            }
            tauri::RunEvent::WindowEvent { label, event: tauri::WindowEvent::Destroyed, .. } if label == "main" => {
                // The window's web view is gone: stop any live meter and give its memory back.
                let state = app.try_state::<Arc<App>>().map(|s| s.inner().clone());
                if let Some(a) = &state {
                    a.stop_audio_monitor();
                }
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(1500));
                    if let Some(a) = state {
                        a.trim();
                    }
                });
            }
            _ => {}
        }),
        Err(e) => log::error!("start: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn default_settings() -> Settings {
        Settings::defaults(Path::new("C:/V"), Path::new("C:/P"))
    }

    #[test]
    fn replay_uses_its_own_picture_for_monitors_and_windows() {
        let mut s = default_settings();
        let rect = screen::Rect { x: 0, y: 0, w: 1920, h: 1080 };
        let monitor = Monitor { handle: 1, rect, work: rect, scale: 1.0, primary: true, device: [0; 32] };
        let replay = |s: &Settings, window| {
            session_config(s, &monitor, window, None, Some(ReplayConfig { seconds: 60, dir: PathBuf::new() }))
        };

        let clip = replay(&s, None);
        assert_eq!((clip.fps, clip.max_height, clip.gpu_priority), (60, None, false));
        assert_eq!(clip.key(), session_config(&s, &monitor, None, None, None).key());

        let profile = replay_profile(&s);
        s.record.picture.fps = 240;
        s.record.picture.quality = "low".into();
        assert_eq!(replay_profile(&s), profile);
        assert_eq!(replay(&s, None).key(), clip.key());
        let recording = session_config(&s, &monitor, None, None, None);
        assert_eq!((recording.fps, recording.max_height, recording.gpu_priority), (240, None, true));

        s.clips.picture.quality = "ultra".into();
        assert_ne!(replay_profile(&s), profile);
        assert!(replay(&s, None).bitrate > clip.bitrate);
        s.clips.picture.fps = 120;
        s.clips.picture.resolution = "1080p".into();
        s.clips.picture.codec = "hevc".into();
        s.clips.picture.cursor = false;
        let window = replay(&s, Some((2, 2560, 1440)));
        assert_eq!((window.fps, window.max_height), (120, Some(1080)));
        assert_eq!(window.bitrate, snip_record::bitrate_for(1920, 1080, 120, 0.19));
        assert_eq!(window.codec, snip_record::Codec::Hevc);
        assert!(!window.cursor);
        assert_eq!(session_config(&s, &monitor, None, None, None).key(), recording.key());

        s.clips.picture.resolution = "480p".into();
        s.clips.picture.fps = 24;
        let small = replay(&s, None);
        assert_eq!((small.fps, small.max_height), (24, Some(480)));
    }

    #[test]
    fn clip_hotkey_is_disabled_when_clipping_is_off() {
        let mut s = default_settings();
        s.general.replace_windows_snip = true;
        s.clips.mode = "off".into();
        let list = build_hotkeys(&s);
        assert!(list.iter().any(|(id, _)| *id == HK_SNIP));
        assert!(list.iter().any(|(id, _)| *id == HK_RECORD));
        assert!(!list.iter().any(|(id, _)| *id == HK_CLIP), "HK_CLIP must not be registered when clips.mode == off");
        assert!(!list.iter().any(|(_, h)| *h == s.hotkeys.clip.native()));

        for mode in ["games", "always"] {
            s.clips.mode = mode.into();
            let list = build_hotkeys(&s);
            assert!(list.iter().any(|(id, h)| *id == HK_CLIP && *h == s.hotkeys.clip.native()));
        }
    }

    #[test]
    fn disabling_integration_returns_system_shortcuts_and_keeps_custom_keys() {
        let mut s = default_settings();
        s.general.replace_windows_snip = true;
        assert!(build_hotkeys(&s).iter().any(|(id, _)| *id == HK_PRINT));
        s.general.replace_windows_snip = false;
        assert_eq!(build_hotkeys(&s), vec![(HK_RECORD, s.hotkeys.record.native())]);
        s.hotkeys.snip.vk = 'A' as u32;
        s.hotkeys.record.vk = 0x2c;
        s.hotkeys.record.ctrl = false;
        assert_eq!(build_hotkeys(&s), vec![(HK_SNIP, s.hotkeys.snip.native())]);
    }

    #[test]
    fn games_never_arms_a_monitor_without_focus() {
        let mut s = default_settings();
        s.clips.mode = "games".into();
        assert!(resolve_wanted_replay(&s, Some(ReplayTarget::Monitor(99)), None).0.is_none());
    }

    #[test]
    fn replacement_keeps_win_shift_s_when_the_snip_shortcut_changes() {
        let mut s = default_settings();
        let win_s = s.hotkeys.snip.native();
        s.hotkeys.snip = settings::Hotkey::from_native(hook::Hotkey::new(true, false, false, false, 'G' as u32));
        s.hotkeys.record = settings::Hotkey::from_native(win_s);

        assert!(!build_hotkeys(&s).iter().any(|(_, h)| *h == win_s));

        s.general.replace_windows_snip = true;
        let list = build_hotkeys(&s);
        assert!(list.contains(&(HK_SNIP, s.hotkeys.snip.native())));
        assert_eq!(list.into_iter().filter(|(_, h)| *h == win_s).collect::<Vec<_>>(), vec![(HK_WIN_SNIP, win_s)]);
    }

    #[test]
    fn win_shift_r_is_registered_only_when_replacing_windows_snip_and_no_clash() {
        let mut s = default_settings();
        let win_r = hook::Hotkey::new(false, false, true, true, 'R' as u32);
        s.general.replace_windows_snip = true;
        assert!(build_hotkeys(&s).iter().any(|(id, h)| *id == HK_WIN_RECORD && *h == win_r));

        s.general.replace_windows_snip = false;
        assert!(!build_hotkeys(&s).iter().any(|(id, _)| *id == HK_WIN_RECORD));

        // If the user explicitly binds Record to Win + Shift + R, HK_RECORD owns it without duplication.
        s.general.replace_windows_snip = true;
        s.hotkeys.record = settings::Hotkey::from_native(win_r);
        let list = build_hotkeys(&s);
        assert!(list.iter().any(|(id, h)| *id == HK_RECORD && *h == win_r));
        assert!(!list.iter().any(|(id, _)| *id == HK_WIN_RECORD));
    }

    #[test]
    fn parse_launch_action_handles_screenclip_and_screensketch_uris() {
        let parse = |args: &[&str], first: bool| {
            let v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            parse_launch_action(&v, first)
        };
        assert_eq!(parse(&["ms-screenclip:"], true), LaunchAction::Snip(None));
        assert_eq!(parse(&["ms-screenclip://?source=HotKey"], false), LaunchAction::Snip(None));
        assert_eq!(parse(&["ms-screenclip://capture/image?window"], false), LaunchAction::Snip(Some(SnipMode::Window)));
        assert_eq!(parse(&["ms-screenclip://capture/image?freeform"], false), LaunchAction::Snip(Some(SnipMode::Free)));
        assert_eq!(parse(&["ms-screenclip://capture/image?rectangle"], false), LaunchAction::Snip(Some(SnipMode::Rect)));
        assert_eq!(parse(&["ms-screenclip:?clippingMode=Fullscreen"], false), LaunchAction::Snip(Some(SnipMode::Full)));
        assert_eq!(parse(&["ms-screenclip://capture/video"], false), LaunchAction::RecordAreaOrStop);
        assert_eq!(parse(&["ms-screenclip:?clippingMode=Video"], false), LaunchAction::RecordAreaOrStop);
        assert_eq!(parse(&["ms-screenclip:record"], false), LaunchAction::RecordAreaOrStop);
        assert_eq!(parse(&["ms-screensketch:"], false), LaunchAction::Open);
        assert_eq!(parse(&["ms-screensketch://capture/video"], false), LaunchAction::RecordAreaOrStop);
        assert_eq!(parse(&["ms-screensketch:?clippingMode=Window"], false), LaunchAction::Snip(Some(SnipMode::Window)));
        assert_eq!(parse(&["--background"], true), LaunchAction::None);
        assert_eq!(parse(&["--background"], false), LaunchAction::Open);
        assert_eq!(parse(&["--quit"], false), LaunchAction::Quit);
    }
}
