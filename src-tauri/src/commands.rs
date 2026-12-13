//! The commands the gallery window calls (docs/CONTRACT.md). Heavy ones are async so they never block the
//! window's event loop.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use tauri::{Emitter, State};

use crate::library::{self, Capture, Kind};
use crate::settings::{Settings, SnipMode};
use crate::{App, Ev, RecordingState, ReplayState};

type St<'a> = State<'a, Arc<App>>;

#[tauri::command]
pub async fn list_captures(app: St<'_>) -> Result<Vec<Capture>, String> {
    Ok(app.library.lock().items.clone())
}

fn recycle_captures(app: &App, selected: impl Fn(&Capture) -> bool) -> usize {
    let paths: Vec<_> = app.library.lock().items.iter().filter(|c| selected(c)).map(|c| c.path.clone()).collect();
    if paths.is_empty() {
        return 0;
    }
    // The shell can decline a batch or recycle only part of it. Never fall back to permanent deletion.
    crate::system::recycle(&paths);
    let gone = app.library.lock().remove_recycled(&paths);
    for c in &gone {
        if let Some(t) = &c.thumb {
            let _ = std::fs::remove_file(t);
        }
        let _ = std::fs::remove_dir_all(track_cache_dir(app, &c.id));
    }
    if !gone.is_empty() {
        let _ = app.handle.emit("captures-changed", ());
    }
    gone.len()
}

#[tauri::command]
pub async fn delete_captures(app: St<'_>, ids: Vec<String>) -> Result<usize, String> {
    let ids: std::collections::HashSet<_> = ids.into_iter().collect();
    Ok(recycle_captures(&app, |c| ids.contains(&c.id)))
}

#[tauri::command]
pub async fn delete_all_captures(app: St<'_>, kind: Option<Kind>) -> Result<usize, String> {
    Ok(recycle_captures(&app, |c| kind.is_none_or(|k| c.kind == k)))
}

#[tauri::command]
pub async fn save_captures(app: St<'_>, ids: Vec<String>, folder: Option<String>) -> Result<Vec<String>, String> {
    let s = app.settings.lock().clone();
    let mut out = Vec::new();
    for id in ids {
        let Some(c) = app.library.lock().get(&id).cloned() else {
            continue;
        };
        let dir = PathBuf::from(folder.clone().unwrap_or_else(|| match c.kind {
            Kind::Image => s.folders.save_images.clone(),
            Kind::Video => s.folders.save_videos.clone(),
        }));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let src = Path::new(&c.path);
        let stem = src.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| c.id.clone());
        let ext = src.extension().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| "png".into());
        if src.parent() == Some(dir.as_path()) {
            // Already there (a recording saved into its own folder).
            out.push(c.path.clone());
            app.library.lock().mark_saved(&c.id, c.path.clone());
            continue;
        }
        let dst = library::unique(&dir, &stem, &ext);
        // A hard link is instant and takes no space when both are on the same drive; copy otherwise.
        if std::fs::hard_link(src, &dst).is_err() {
            std::fs::copy(src, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        }
        let d = dst.to_string_lossy().into_owned();
        app.library.lock().mark_saved(&c.id, d.clone());
        out.push(d);
    }
    let _ = app.handle.emit("captures-changed", ());
    Ok(out)
}

fn decode_png(path: &str) -> Result<(Vec<u8>, u32, u32), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    decode_image(std::io::BufReader::new(file))
}

fn decode_image(input: impl std::io::BufRead + std::io::Seek) -> Result<(Vec<u8>, u32, u32), String> {
    let mut dec = png::Decoder::new(input);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; reader.output_buffer_size().ok_or("image too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width, info.height);
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    match info.color_type {
        png::ColorType::Rgba => {
            for p in buf[..info.buffer_size()].chunks_exact(4) {
                bgra.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        png::ColorType::Rgb => {
            for p in buf[..info.buffer_size()].chunks_exact(3) {
                bgra.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for p in buf[..info.buffer_size()].chunks_exact(2) {
                bgra.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
        }
        _ => {
            for &g in &buf[..info.buffer_size()] {
                bgra.extend_from_slice(&[g, g, g, 255]);
            }
        }
    }
    Ok((bgra, w, h))
}

fn save_edit_png(screenshots: &Path, thumbs: &Path, png: &[u8]) -> Result<Capture, String> {
    let (pixels, width, height) = decode_image(std::io::Cursor::new(png))?;
    let path = library::unique(screenshots, &format!("Edited {}", library::stamp()), "png");
    let id = path.file_stem().unwrap().to_string_lossy().into_owned();
    let thumb_path = thumbs.join(format!("{id}.png"));
    let thumb = snip_native::image::thumbnail(&pixels, width, height, 480, 320);
    let bytes = snip_native::image::encode_png(&crate::bgra_to_straight(&thumb), thumb.width, thumb.height, true)?;
    let mut file = std::fs::File::create_new(&path).map_err(|e| e.to_string())?;
    if let Err(e) = std::io::Write::write_all(&mut file, png) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(e.to_string());
    }
    Ok(Capture {
        id, kind: Kind::Image, width, height,
        path: path.to_string_lossy().into_owned(),
        thumb: std::fs::write(&thumb_path, bytes).ok().map(|_| thumb_path.to_string_lossy().into_owned()),
        created_ms: library::now_ms(), bytes: png.len() as u64,
        duration_ms: None, fps: None, audio_tracks: None, saved_to: vec![], clip: false,
    })
}

#[cfg(test)]
#[test]
fn edited_png_creates_unique_files_and_matching_thumbnails() {
    let root = std::env::temp_dir().join(format!("snip-edits-{}-{}", std::process::id(), library::now_ms()));
    let thumbs = root.join("thumbs");
    std::fs::create_dir_all(&thumbs).unwrap();
    let pixels = [0, 0, 0, 255, 31, 151, 17, 255];
    let png = snip_native::image::encode_png(&pixels, 2, 1, true).unwrap();
    assert!(save_edit_png(&root, &thumbs, b"bad data").is_err());
    let a = save_edit_png(&root, &thumbs, &png).unwrap();
    let b = save_edit_png(&root, &thumbs, &png).unwrap();
    assert_ne!(a.path, b.path);
    assert_eq!((a.width, a.height), (2, 1));
    assert_eq!(decode_png(&a.path).unwrap().0, pixels);
    assert_eq!(decode_png(&a.thumb.unwrap()).unwrap().0, pixels);
    std::fs::remove_dir_all(root).unwrap();
}

#[tauri::command]
pub async fn editor_image(app: St<'_>, id: String) -> Result<tauri::ipc::Response, String> {
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    if c.kind != Kind::Image { return Err("Select a screenshot".into()); }
    std::fs::read(c.path).map(tauri::ipc::Response::new).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_edited_image(app: St<'_>, request: tauri::ipc::Request<'_>) -> Result<Capture, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("Expected a PNG".into()) };
    let (screenshots, thumbs) = (app.dirs.screenshots.clone(), app.dirs.thumbs.clone());
    let png = bytes.clone();
    let capture = tauri::async_runtime::spawn_blocking(move || save_edit_png(&screenshots, &thumbs, &png))
        .await.map_err(|e| e.to_string())??;
    app.library.lock().add(capture.clone());
    app.captures_changed();
    Ok(capture)
}

#[tauri::command]
pub async fn trim_capture(
    app: St<'_>, id: String, start_ms: u64, end_ms: u64, tracks: Option<Vec<usize>>,
) -> Result<Capture, String> {
    let mut c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    if c.kind != Kind::Video || start_ms >= end_ms || end_ms - start_ms < 100
        || c.duration_ms.is_some_and(|d| end_ms > d + 1000) {
        return Err("Choose at least 0.1 seconds within the video".into());
    }
    let s = app.settings.lock().clone();
    let dir = if c.clip { s.clips_dir() } else { s.recordings_dir() };
    let src = PathBuf::from(&c.path);
    let prefix = if c.clip { "Trimmed clip" } else { "Trimmed recording" };
    let base = app.library.lock().new_id(&format!("{prefix} {}", library::stamp()));
    let path = library::unique(&dir, &base, "mp4");
    let dst = path.clone();
    let selected = tracks.clone();
    let stats = tauri::async_runtime::spawn_blocking(move || snip_record::trim_mp4(&src, &dst, start_ms, end_ms, selected.as_deref()))
        .await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    c.id = path.file_stem().unwrap().to_string_lossy().into_owned();
    c.path = path.to_string_lossy().into_owned();
    c.created_ms = library::now_ms();
    c.duration_ms = Some(end_ms - start_ms);
    c.bytes = stats.bytes;
    c.saved_to.clear();
    c.thumb = None; // Never carry a frame from outside the selection into the new item.
    let indices = tracks.unwrap_or_else(|| (0..stats.audio_tracks).collect());
    c.audio_tracks = Some(track_labels_for(&c, &indices));
    app.library.lock().add(c.clone());
    app.captures_changed();
    Ok(c)
}

#[tauri::command]
pub async fn copy_capture(app: St<'_>, id: String) -> Result<(), String> {
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    let owner = Some(windows::Win32::Foundation::HWND(app.native.hwnd() as *mut _));
    match c.kind {
        Kind::Image => {
            let png = std::fs::read(&c.path).map_err(|e| e.to_string())?;
            let (bgra, w, h) = decode_png(&c.path)?;
            snip_native::clipboard::set_image(owner, &bgra, w, h, Some(&png), Some(Path::new(&c.path)))
        }
        Kind::Video => snip_native::clipboard::set_files(owner, &[c.path]),
    }
}

#[tauri::command]
pub async fn open_capture(app: St<'_>, id: String) -> Result<(), String> {
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    crate::system::open(&c.path);
    Ok(())
}

#[tauri::command]
pub async fn reveal_capture(app: St<'_>, id: String) -> Result<(), String> {
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    crate::system::reveal(&c.path);
    Ok(())
}

#[tauri::command]
pub async fn get_settings(app: St<'_>) -> Result<Settings, String> {
    Ok(app.settings.lock().clone())
}

#[tauri::command]
pub async fn set_settings(app: St<'_>, settings: Settings) -> Result<Settings, String> {
    let mut s = settings;
    let before = app.settings.lock().clone();
    s.swap_clashing_hotkeys(&before);
    s.normalize();
    if !s.general.privacy_setup_done && (s.record.mic.enabled || s.clips.mode != "off") {
        return Err("Finish privacy setup first".into());
    }
    if before.general.replace_windows_snip != s.general.replace_windows_snip {
        if s.general.replace_windows_snip {
            crate::default_snip::apply()?;
        } else {
            crate::default_snip::restore()?;
        }
    }
    if let Err(e) = s.save(&app.settings_file()) {
        if before.general.replace_windows_snip != s.general.replace_windows_snip {
            let _ = if before.general.replace_windows_snip { crate::default_snip::apply() } else { crate::default_snip::restore() };
        }
        return Err(e.to_string());
    }
    *app.settings.lock() = s.clone();
    app.apply_hotkeys(&s);
    app.refresh_tray();
    app.allow_folders(&s);
    if before.general.start_with_windows != s.general.start_with_windows {
        crate::system::set_autostart(s.general.start_with_windows);
    }
    // Push live audio FX to any running recording/replay and to the Settings meter without restarting sessions.
    app.sync_live_audio_fx(&s);
    app.sync_audio_monitor(&s);
    if before.clips.source != s.clips.source
        || before.clips.mode != s.clips.mode
        || before.clips.picture != s.clips.picture
    {
        app.clear_replay_backoff();
    }
    // Instant replay follows the new settings (on/off, source, length, video and audio device/tracks).
    app.send(Ev::ReplayCheck);
    let _ = app.handle.emit("settings-changed", &s);
    Ok(s)
}

#[tauri::command]
pub async fn get_replay_state(app: St<'_>) -> Result<ReplayState, String> {
    Ok(app.replay_state())
}

#[tauri::command]
pub async fn save_clip(app: St<'_>) -> Result<(), String> {
    if !app.replay_running() {
        return Err(app.replay_unavailable_reason());
    }
    app.send(Ev::Clip);
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    id: String,
    name: String,
    is_default: bool,
}

#[derive(Serialize)]
pub struct Devices {
    outputs: Vec<Device>,
    inputs: Vec<Device>,
}

#[tauri::command]
pub async fn list_audio_devices() -> Result<Devices, String> {
    let conv = |v: Vec<snip_record::AudioDevice>| v.into_iter().map(|d| Device { id: d.id, name: d.name, is_default: d.is_default }).collect();
    Ok(Devices {
        outputs: conv(snip_record::audio_outputs().unwrap_or_default()),
        inputs: conv(snip_record::audio_inputs().unwrap_or_default()),
    })
}

#[tauri::command]
pub async fn capture_hotkey(app: St<'_>, which: String) -> Result<(), String> {
    *app.capture_which.lock() = Some(which);
    snip_native::hook::begin_capture();
    Ok(())
}

#[tauri::command]
pub async fn cancel_hotkey_capture(app: St<'_>) -> Result<(), String> {
    *app.capture_which.lock() = None;
    snip_native::hook::cancel_capture();
    Ok(())
}

#[tauri::command]
pub async fn start_snip(app: St<'_>, mode: Option<SnipMode>) -> Result<(), String> {
    app.send(Ev::Snip { mode, hide_window: true });
    Ok(())
}

#[tauri::command]
pub async fn start_recording(app: St<'_>, region: bool) -> Result<(), String> {
    app.send(Ev::Record { region });
    Ok(())
}

#[tauri::command]
pub async fn stop_recording(app: St<'_>) -> Result<(), String> {
    app.send(Ev::Stop);
    Ok(())
}

#[tauri::command]
pub async fn get_recording_state(app: St<'_>) -> Result<RecordingState, String> {
    Ok(app.recording_state())
}

#[tauri::command]
pub async fn set_mic_muted(app: St<'_>, muted: bool) -> Result<(), String> {
    app.send(Ev::Mic(Some(muted)));
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemStatus {
    version: String,
    captures_dir: String,
}

#[tauri::command]
pub async fn get_status(app: St<'_>) -> Result<SystemStatus, String> {
    Ok(SystemStatus {
        version: env!("CARGO_PKG_VERSION").to_string(),
        captures_dir: app.dirs.screenshots.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
pub async fn get_default_snip_status() -> Result<crate::default_snip::DefaultSnipStatus, String> {
    tauri::async_runtime::spawn_blocking(crate::default_snip::status)
        .await
        .map_err(|e| format!("could not check default snip status: {e}"))
}

fn persist_replacement(app: &App, s: &Settings) -> Result<(), String> {
    *app.settings.lock() = s.clone();
    app.apply_hotkeys(s);
    app.refresh_tray();
    let _ = app.handle.emit("settings-changed", s);
    s.save(&app.settings_file()).map_err(|e| format!("Changed shortcuts for this session only. Could not save settings: {e}"))
}

#[tauri::command]
pub async fn apply_default_snip(app: St<'_>) -> Result<crate::default_snip::DefaultSnipStatus, String> {
    let st = tauri::async_runtime::spawn_blocking(crate::default_snip::apply)
        .await
        .map_err(|e| format!("could not replace Windows Snipping Tool: {e}"))??;
    let mut s = app.settings.lock().clone();
    if !s.general.replace_windows_snip {
        s.general.replace_windows_snip = true;
        persist_replacement(&app, &s)?;
    }
    Ok(st)
}

#[tauri::command]
pub async fn restore_default_snip(app: St<'_>) -> Result<crate::default_snip::DefaultSnipStatus, String> {
    let st = tauri::async_runtime::spawn_blocking(crate::default_snip::restore)
        .await
        .map_err(|e| format!("could not restore Windows Snipping Tool defaults: {e}"))??;
    let mut s = app.settings.lock().clone();
    if s.general.replace_windows_snip {
        s.general.replace_windows_snip = false;
        persist_replacement(&app, &s)?;
    }
    Ok(st)
}

#[tauri::command]
pub async fn open_default_apps() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(crate::default_snip::open_default_apps)
        .await
        .map_err(|e| format!("could not open Default Apps: {e}"))?
}

#[tauri::command]
pub async fn remove_windows_snipping_tool() -> Result<crate::default_snip::DefaultSnipStatus, String> {
    tauri::async_runtime::spawn_blocking(crate::default_snip::remove_windows_snipping_tool)
        .await
        .map_err(|e| format!("could not remove Windows Snipping Tool: {e}"))?
}

#[tauri::command]
pub async fn open_external(target: String) -> Result<(), String> {
    let t = target.trim();
    let ok = t.starts_with("https://") || t.starts_with("ms-windows-store://") || t.starts_with("ms-settings:") || Path::new(t).is_dir();
    if !ok {
        return Err("only web links and folders can be opened".into());
    }
    crate::system::open(t);
    Ok(())
}

// ── live audio level monitor (Settings → Audio) ────────────────────────────────────────────────────────────

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct AudioLevelPayload {
    raw_db: f32,
    peak_db: f32,
    clipping: bool,
    gated: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct AudioLevelsPayload {
    system: Option<AudioLevelPayload>,
    mic: Option<AudioLevelPayload>,
}

fn map_level(l: Option<snip_record::AudioLevel>) -> Option<AudioLevelPayload> {
    l.map(|x| AudioLevelPayload {
        raw_db: x.raw_db,
        peak_db: x.peak_db,
        clipping: x.clipping,
        gated: x.gated,
    })
}

#[tauri::command]
pub async fn start_audio_monitor(app: St<'_>) -> Result<(), String> {
    let s = app.settings.lock().clone();
    let cfg = App::monitor_config(&s);
    let mut slot = app.audio_monitor.lock();
    if let Some(m) = slot.as_ref() {
        m.update(cfg);
        return Ok(());
    }
    let handle = app.handle.clone();
    *slot = Some(snip_record::AudioMonitor::start(cfg, move |levels| {
        let _ = handle.emit(
            "audio-levels",
            AudioLevelsPayload {
                system: map_level(levels.system),
                mic: map_level(levels.mic),
            },
        );
    }));
    Ok(())
}

#[tauri::command]
pub async fn stop_audio_monitor(app: St<'_>) -> Result<(), String> {
    app.stop_audio_monitor();
    Ok(())
}

// ── multi-track video preview, remux & audio export ────────────────────────────────────────────────────────

fn safe_name(s: &str) -> String {
    s.chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() { '_' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

fn track_cache_root(app: &App) -> PathBuf {
    app.dirs.data.join("Cache").join("tracks")
}

fn track_cache_dir(app: &App, id: &str) -> PathBuf {
    track_cache_root(app).join(safe_name(id))
}

fn clipboard_cache_root(app: &App) -> PathBuf {
    app.dirs.data.join("Cache").join("clipboard")
}

fn file_signature(path: &Path) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Some(format!("{}:{mtime}", m.len()))
}

/// Keeps at most `keep` newest entries in a cache folder.
fn prune_cache(dir: &Path, keep: usize, dirs_only: bool) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if dirs_only && !p.is_dir() {
                return None;
            }
            if !dirs_only && !p.is_file() {
                return None;
            }
            let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            Some((t, p))
        })
        .collect();
    if items.len() <= keep {
        return;
    }
    items.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in items.into_iter().skip(keep) {
        if dirs_only {
            let _ = std::fs::remove_dir_all(p);
        } else {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn track_labels_for(c: &Capture, indices: &[usize]) -> Vec<String> {
    let known = c.audio_tracks.as_deref().unwrap_or(&[]);
    indices
        .iter()
        .map(|&i| known.get(i).cloned().unwrap_or_else(|| format!("Track {}", i + 1)))
        .collect()
}

fn is_all_tracks_in_order(total: usize, chosen: &[usize]) -> bool {
    chosen.len() == total && chosen.iter().enumerate().all(|(i, &idx)| idx == i)
}

fn track_suffix(c: &Capture, indices: &[usize]) -> String {
    if indices.is_empty() {
        return " (no audio)".into();
    }
    let labels = track_labels_for(c, indices);
    format!(" ({})", safe_name(&labels.join(", ")))
}

#[tauri::command]
pub async fn prepare_video_tracks(app: St<'_>, id: String) -> Result<Vec<String>, String> {
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    if c.kind != Kind::Video {
        return Err("not a video".into());
    }
    let src = PathBuf::from(&c.path);
    let cache_dir = track_cache_dir(&app, &c.id);
    let root = track_cache_root(&app);
    let expected = c.audio_tracks.as_ref().map(|t| t.len()).unwrap_or(0);

    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<String>, String> {
        let sig = file_signature(&src).ok_or_else(|| "the video file is missing".to_string())?;
        let meta_file = cache_dir.join(".meta");
        if let Ok(stored) = std::fs::read_to_string(&meta_file) {
            let mut parts = stored.trim().split('|');
            if parts.next() == Some(sig.as_str()) {
                if let Some(n) = parts.next().and_then(|s| s.parse::<usize>().ok()) {
                    let cached: Vec<PathBuf> = (0..n).map(|i| cache_dir.join(format!("track_{i}.m4a"))).collect();
                    if (expected == 0 || n == expected) && cached.iter().all(|p| p.exists()) {
                        return Ok(cached.into_iter().map(|p| p.to_string_lossy().into_owned()).collect());
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&cache_dir);
        let paths = snip_record::extract_all_audio_m4a(&src, &cache_dir).map_err(|e| e.to_string())?;
        let _ = std::fs::write(&meta_file, format!("{sig}|{}", paths.len()));
        prune_cache(&root, 8, true);
        Ok(paths.into_iter().map(|p| p.to_string_lossy().into_owned()).collect())
    })
    .await
    .map_err(|e| format!("track preparation failed: {e}"))?
}

#[tauri::command]
pub async fn export_capture_video(
    app: St<'_>,
    id: String,
    tracks: Vec<usize>,
    folder: Option<String>,
) -> Result<String, String> {
    let s = app.settings.lock().clone();
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    if c.kind != Kind::Video {
        return Err("not a video".into());
    }
    let dir = PathBuf::from(folder.unwrap_or_else(|| s.folders.save_videos.clone()));
    let src = PathBuf::from(&c.path);
    let stem = src.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| c.id.clone());
    let total = c.audio_tracks.as_ref().map(|t| t.len()).unwrap_or(0);
    let full = total > 0 && is_all_tracks_in_order(total, &tracks);
    let base = if full { stem } else { format!("{stem}{}", track_suffix(&c, &tracks)) };

    let dst_path = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let dst = library::unique(&dir, &base, "mp4");
        if full {
            if src.parent() == Some(dir.as_path()) && src == dst {
                return Ok(src.to_string_lossy().into_owned());
            }
            if std::fs::hard_link(&src, &dst).is_err() {
                std::fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
            }
        } else {
            snip_record::remux_mp4(&src, &dst, &tracks).map_err(|e| e.to_string())?;
        }
        Ok(dst.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("export failed: {e}"))??;

    app.library.lock().mark_saved(&c.id, dst_path.clone());
    let _ = app.handle.emit("captures-changed", ());
    Ok(dst_path)
}

#[tauri::command]
pub async fn export_capture_audio(
    app: St<'_>,
    id: String,
    tracks: Vec<usize>,
    format: String,
    folder: Option<String>,
) -> Result<Vec<String>, String> {
    if tracks.is_empty() {
        return Err("Select at least one track to export.".into());
    }
    let ext = match format.to_ascii_lowercase().as_str() {
        "m4a" => "m4a",
        "wav" => "wav",
        other => return Err(format!("Unsupported audio format: {other}")),
    };
    let s = app.settings.lock().clone();
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    if c.kind != Kind::Video {
        return Err("not a video".into());
    }
    let dir = PathBuf::from(folder.unwrap_or_else(|| s.folders.save_videos.clone()));
    let src = PathBuf::from(&c.path);
    let stem = src.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| c.id.clone());
    let labels = track_labels_for(&c, &tracks);

    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<String>, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut out = Vec::with_capacity(tracks.len());
        for (idx, label) in tracks.into_iter().zip(labels.into_iter()) {
            let base = format!("{stem} - {}", safe_name(&label));
            let dst = library::unique(&dir, &base, ext);
            if ext == "m4a" {
                snip_record::extract_audio_m4a(&src, &dst, idx).map_err(|e| e.to_string())?;
            } else {
                snip_record::extract_audio_wav(&src, &dst, idx).map_err(|e| e.to_string())?;
            }
            out.push(dst.to_string_lossy().into_owned());
        }
        Ok(out)
    })
    .await
    .map_err(|e| format!("audio export failed: {e}"))?
}

#[tauri::command]
pub async fn copy_capture_with_tracks(app: St<'_>, id: String, tracks: Vec<usize>) -> Result<(), String> {
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    if c.kind != Kind::Video {
        return copy_capture(app, id).await;
    }
    let hwnd = app.native.hwnd();
    let total = c.audio_tracks.as_ref().map(|t| t.len()).unwrap_or(0);
    if total == 0 || is_all_tracks_in_order(total, &tracks) {
        return copy_capture(app, id).await;
    }
    let src = PathBuf::from(&c.path);
    let stem = src.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| c.id.clone());
    let base = format!("{stem}{}", track_suffix(&c, &tracks));
    let clip_dir = clipboard_cache_root(&app);

    let out_path = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        std::fs::create_dir_all(&clip_dir).map_err(|e| format!("{}: {e}", clip_dir.display()))?;
        let dst = library::unique(&clip_dir, &base, "mp4");
        snip_record::remux_mp4(&src, &dst, &tracks).map_err(|e| e.to_string())?;
        prune_cache(&clip_dir, 8, false);
        Ok(dst.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("copy failed: {e}"))??;

    let owner = Some(windows::Win32::Foundation::HWND(hwnd as *mut _));
    snip_native::clipboard::set_files(owner, &[out_path])
}

#[tauri::command]
pub async fn apply_capture_tracks(app: St<'_>, id: String, tracks: Vec<usize>) -> Result<Capture, String> {
    let c = app.library.lock().get(&id).cloned().ok_or("not found")?;
    if c.kind != Kind::Video {
        return Err("not a video".into());
    }
    let src = PathBuf::from(&c.path);
    let cache_dir = track_cache_dir(&app, &c.id);
    let kept_labels = track_labels_for(&c, &tracks);

    let stats = tauri::async_runtime::spawn_blocking(move || -> Result<snip_record::RemuxStats, String> {
        let st = snip_record::remux_mp4(&src, &src, &tracks).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_dir_all(&cache_dir);
        Ok(st)
    })
    .await
    .map_err(|e| format!("updating tracks failed: {e}"))??;

    let updated = app
        .library
        .lock()
        .update_video_tracks(&c.id, kept_labels, stats.bytes)
        .ok_or("capture was removed")?;
    let _ = app.handle.emit("captures-changed", ());
    Ok(updated)
}

// ── visual clip source picker (displays & open windows with live previews) ─────────────────────────────────

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureDisplay {
    pub device_name: String,
    pub label: String,
    pub width: i32,
    pub height: i32,
    pub x: i32,
    pub y: i32,
    pub primary: bool,
    pub thumb: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureWindow {
    pub hwnd: isize,
    pub title: String,
    pub process: String,
    pub app_name: String,
    pub width: i32,
    pub height: i32,
    pub minimized: bool,
    pub fullscreen: bool,
    pub thumb: Option<String>,
    pub icon: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSources {
    pub displays: Vec<CaptureDisplay>,
    pub windows: Vec<CaptureWindow>,
}

fn png_data_url(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(22 + bytes.len().div_ceil(3) * 4);
    out.push_str("data:image/png;base64,");
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

#[tauri::command]
pub async fn list_capture_sources() -> Result<CaptureSources, String> {
    tauri::async_runtime::spawn_blocking(move || -> CaptureSources {
        let screen = snip_native::screen::grab_screen().ok();
        let mut mons = snip_native::screen::monitors();
        mons.sort_by_key(|m| (!m.primary, m.rect.x, m.rect.y));
        let displays = mons
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let thumb = screen
                    .as_ref()
                    .and_then(|f| snip_native::screen::monitor_thumbnail(f, m, 360, 220))
                    .map(|b| png_data_url(&b));
                CaptureDisplay {
                    device_name: m.device_name(),
                    label: format!("Display {}", i + 1),
                    width: m.rect.w,
                    height: m.rect.h,
                    x: m.rect.x,
                    y: m.rect.y,
                    primary: m.primary,
                    thumb,
                }
            })
            .collect();

        let wins = snip_native::screen::capturable_windows();
        let windows = wins
            .into_iter()
            .take(24)
            .map(|w| {
                let thumb = if w.minimized {
                    None
                } else {
                    snip_native::screen::window_thumbnail(w.hwnd, screen.as_ref(), w.rect, 320, 200)
                        .map(|b| png_data_url(&b))
                };
                let icon = snip_native::screen::window_icon_png(w.hwnd, w.exe_path.as_deref()).map(|b| png_data_url(&b));
                CaptureWindow {
                    hwnd: w.hwnd,
                    title: w.title,
                    process: w.process,
                    app_name: w.app_name,
                    width: w.rect.w,
                    height: w.rect.h,
                    minimized: w.minimized,
                    fullscreen: w.fullscreen,
                    thumb,
                    icon,
                }
            })
            .collect();

        CaptureSources { displays, windows }
    })
    .await
    .map_err(|e| format!("could not list capture sources: {e}"))
}
