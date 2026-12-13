//! Settings: one JSON file in %LOCALAPPDATA%\Snip. Shapes follow docs/CONTRACT.md (camelCase).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use snip_native::hook;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
    #[serde(default)]
    pub label: String,
}

impl Hotkey {
    pub fn native(&self) -> hook::Hotkey {
        hook::Hotkey::new(self.ctrl, self.alt, self.shift, self.win, self.vk)
    }
    pub fn from_native(h: hook::Hotkey) -> Self {
        Hotkey { ctrl: h.ctrl, alt: h.alt, shift: h.shift, win: h.win, vk: h.vk, label: h.label() }
    }
    fn relabel(&mut self) {
        self.label = self.native().label();
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hotkeys {
    pub snip: Hotkey,
    pub record: Hotkey,
    pub clip: Hotkey,
    pub print_screen: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SnipMode {
    Rect,
    Window,
    Full,
    Free,
}

impl SnipMode {
    pub fn native(self) -> snip_native::Mode {
        match self {
            SnipMode::Rect => snip_native::Mode::Rect,
            SnipMode::Window => snip_native::Mode::Window,
            SnipMode::Full => snip_native::Mode::Full,
            SnipMode::Free => snip_native::Mode::Free,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capture {
    pub copy_to_clipboard: bool,
    pub show_toast: bool,
    pub default_mode: SnipMode,
}

fn default_volume() -> u32 {
    100
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AudioPick {
    pub enabled: bool,
    pub device_id: Option<String>,
    /// Gain in percent: 0..=200 (100 = 0 dB).
    #[serde(default = "default_volume")]
    pub volume: u32,
    /// Mix stereo down to mono.
    #[serde(default)]
    pub mono: bool,
    /// Noise gate open threshold in dBFS (-60..=-10), or None when off.
    #[serde(default)]
    pub noise_gate_db: Option<i32>,
    /// 80 Hz high-pass rumble/plosive filter.
    #[serde(default)]
    pub high_pass: bool,
    /// Low-shelf bass adjustment in dB (-12..=12).
    #[serde(default)]
    pub bass_db: i32,
    /// High-shelf treble adjustment in dB (-12..=12).
    #[serde(default)]
    pub treble_db: i32,
    /// Soft peak limiter.
    #[serde(default)]
    pub limiter: bool,
}

impl AudioPick {
    pub fn default_on() -> Self {
        Self {
            enabled: true,
            device_id: None,
            volume: 100,
            mono: false,
            noise_gate_db: None,
            high_pass: false,
            bass_db: 0,
            treble_db: 0,
            limiter: false,
        }
    }

    pub fn normalize(&mut self) {
        if self.device_id.as_deref().map(str::is_empty).unwrap_or(false) {
            self.device_id = None;
        }
        self.volume = self.volume.min(200);
        if let Some(db) = self.noise_gate_db.as_mut() {
            *db = (*db).clamp(-60, -10);
        }
        self.bass_db = self.bass_db.clamp(-12, 12);
        self.treble_db = self.treble_db.clamp(-12, 12);
    }

    pub fn fx(&self) -> snip_record::AudioFx {
        snip_record::AudioFx {
            volume: self.volume.min(200) as f32 / 100.0,
            mono: self.mono,
            noise_gate_db: self.noise_gate_db.map(|db| db.clamp(-60, -10) as f32),
            high_pass: self.high_pass,
            bass_db: self.bass_db.clamp(-12, 12) as f32,
            treble_db: self.treble_db.clamp(-12, 12) as f32,
            limiter: self.limiter,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Picture {
    pub fps: u32,
    pub resolution: String,
    pub quality: String,
    pub codec: String,
    pub cursor: bool,
}

impl Default for Picture {
    fn default() -> Self {
        Self {
            fps: 60,
            resolution: "native".into(),
            quality: "high".into(),
            codec: "h264".into(),
            cursor: true,
        }
    }
}

impl Picture {
    fn normalize(&mut self) {
        if !FPS_CHOICES.contains(&self.fps) {
            self.fps = *FPS_CHOICES.iter().min_by_key(|f| (**f as i64 - self.fps as i64).abs()).unwrap_or(&60);
        }
        if !RESOLUTIONS.contains(&self.resolution.as_str()) {
            self.resolution = "native".into();
        }
        if !QUALITIES.contains(&self.quality.as_str()) {
            self.quality = "high".into();
        }
        if self.codec != "h264" && self.codec != "hevc" {
            self.codec = "h264".into();
        }
    }

    pub fn max_height(&self) -> Option<u32> {
        match self.resolution.as_str() {
            "2160p" => Some(2160),
            "1440p" => Some(1440),
            "1080p" => Some(1080),
            "720p" => Some(720),
            "480p" => Some(480),
            _ => None,
        }
    }

    /// Bits per pixel at 60 fps for the quality preset (1080p60: ~7 / 11 / 16 / 24 Mbps).
    pub fn bits_per_pixel(&self) -> f64 {
        match self.quality.as_str() {
            "low" => 0.056,
            "medium" => 0.088,
            "ultra" => 0.19,
            _ => 0.13,
        }
    }

    pub fn video_codec(&self) -> snip_record::Codec {
        if self.codec == "hevc" { snip_record::Codec::Hevc } else { snip_record::Codec::H264 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    #[serde(flatten)]
    pub picture: Picture,
    pub target: String,
    pub system_audio: AudioPick,
    pub mic: AudioPick,
    pub mixed_track: bool,
    pub show_controls: bool,
}

/// What instant replay captures: auto (fullscreen game or primary display), a specific full display, or a window.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ClipSource {
    #[default]
    Auto,
    Display {
        #[serde(rename = "deviceName")]
        device_name: String,
        #[serde(default)]
        label: String,
    },
    Window {
        hwnd: isize,
        #[serde(default)]
        title: String,
        #[serde(default)]
        process: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clips {
    #[serde(flatten)]
    pub picture: Picture,
    /// "off", "games" (only while a fullscreen app is in front) or "always".
    pub mode: String,
    pub seconds: u32,
    pub sound: bool,
    #[serde(default)]
    pub source: ClipSource,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Performance {
    pub game_mode: bool,
    pub gpu_priority: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folders {
    pub recordings: String,
    pub clips: String,
    pub save_images: String,
    pub save_videos: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct General {
    pub start_with_windows: bool,
    #[serde(default)]
    pub notifications_muted: bool,
    /// Replace Windows' default Snipping Tool (Win + Shift + S, Win + Shift + R, Print Screen,
    /// ms-screenclip:, ms-screensketch:, SnippingTool.exe). Per-user HKCU, reversible.
    #[serde(default)]
    pub replace_windows_snip: bool,
    #[serde(default)]
    pub privacy_setup_done: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub hotkeys: Hotkeys,
    pub capture: Capture,
    pub record: Record,
    pub clips: Clips,
    pub performance: Performance,
    pub folders: Folders,
    pub general: General,
}

pub const FPS_CHOICES: [u32; 6] = [24, 30, 60, 120, 144, 240];
const RESOLUTIONS: [&str; 6] = ["native", "2160p", "1440p", "1080p", "720p", "480p"];
const QUALITIES: [&str; 4] = ["low", "medium", "high", "ultra"];
pub const CLIP_SECONDS: [u32; 5] = [15, 30, 60, 120, 300];
const REPLAY_MODES: [&str; 3] = ["off", "games", "always"];

impl Settings {
    pub fn defaults(videos: &Path, pictures: &Path) -> Settings {
        let mut s = Settings {
            hotkeys: Hotkeys {
                // Win + Shift + S, like Snipping Tool; Ctrl + ] to record.
                snip: Hotkey { ctrl: false, alt: false, shift: true, win: true, vk: 'S' as u32, label: String::new() },
                record: Hotkey { ctrl: true, alt: false, shift: false, win: false, vk: 0xDD, label: String::new() },
                // Alt + F10: the usual "save the replay" key of clipping apps.
                clip: Hotkey { ctrl: false, alt: true, shift: false, win: false, vk: 0x79, label: String::new() },
                print_screen: true,
            },
            capture: Capture { copy_to_clipboard: true, show_toast: true, default_mode: SnipMode::Rect },
            record: Record {
                picture: Picture::default(),
                target: "monitor".into(),
                system_audio: AudioPick::default_on(),
                mic: AudioPick { enabled: false, ..AudioPick::default_on() },
                mixed_track: true,
                show_controls: true,
            },
            clips: Clips {
                picture: Picture::default(),
                mode: "off".into(),
                seconds: 30,
                sound: true,
                source: ClipSource::Auto,
            },
            performance: Performance { game_mode: true, gpu_priority: true },
            folders: Folders {
                recordings: videos.join("Snip").to_string_lossy().into_owned(),
                clips: videos.join("Snip").join("Clips").to_string_lossy().into_owned(),
                save_images: pictures.join("Screenshots").to_string_lossy().into_owned(),
                save_videos: videos.to_string_lossy().into_owned(),
            },
            general: General { start_with_windows: true, notifications_muted: false, replace_windows_snip: false, privacy_setup_done: false },
        };
        s.normalize();
        s
    }

    /// Keeps values inside what the app supports and refreshes the hotkey labels.
    pub fn normalize(&mut self) {
        self.hotkeys.snip.relabel();
        self.hotkeys.record.relabel();
        self.hotkeys.clip.relabel();
        if !REPLAY_MODES.contains(&self.clips.mode.as_str()) {
            self.clips.mode = "off".into();
        }
        if !CLIP_SECONDS.contains(&self.clips.seconds) {
            self.clips.seconds =
                *CLIP_SECONDS.iter().min_by_key(|s| (**s as i64 - self.clips.seconds as i64).abs()).unwrap_or(&30);
        }
        self.record.picture.normalize();
        self.clips.picture.normalize();
        if self.record.target != "monitor" && self.record.target != "region" {
            self.record.target = "monitor".into();
        }
        self.record.system_audio.normalize();
        self.record.mic.normalize();
    }

    /// Two actions can't share a shortcut (only one of them would ever run). When a change gives an action the keys
    /// of another, that other one takes over the changed action's old keys: a swap, so both keep working.
    pub fn swap_clashing_hotkeys(&mut self, before: &Settings) {
        for changed in 0..3 {
            if self.hotkey(changed).native() == before.hotkey(changed).native() {
                continue;
            }
            for other in (0..3).filter(|&o| o != changed) {
                let keys = self.hotkey(other).native();
                if keys == self.hotkey(changed).native() && keys == before.hotkey(other).native() {
                    *self.hotkey_mut(other) = before.hotkey(changed).clone();
                }
            }
        }
    }

    /// The shortcuts in a fixed order: screenshot, record, save clip.
    fn hotkey(&self, i: usize) -> &Hotkey {
        match i {
            0 => &self.hotkeys.snip,
            1 => &self.hotkeys.record,
            _ => &self.hotkeys.clip,
        }
    }

    fn hotkey_mut(&mut self, i: usize) -> &mut Hotkey {
        match i {
            0 => &mut self.hotkeys.snip,
            1 => &mut self.hotkeys.record,
            _ => &mut self.hotkeys.clip,
        }
    }

    pub fn load(file: &Path, videos: &Path, pictures: &Path) -> Settings {
        let defaults = Settings::defaults(videos, pictures);
        let Ok(text) = std::fs::read_to_string(file) else { return defaults };
        // Unknown or missing fields fall back to the defaults one section at a time. (Notepad may add a BOM.)
        let Ok(raw) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')) else { return defaults };
        let mut merged = serde_json::to_value(&defaults).unwrap_or_default();
        // Older versions shared these options. Explicit clip settings take precedence in the merge.
        // Start replay at native 60 fps even if manual recordings use a much higher frame rate.
        for key in ["quality", "codec", "cursor"] {
            if let Some(value) = raw["record"].get(key) {
                merged["clips"][key] = value.clone();
            }
        }
        merge(&mut merged, raw);
        let mut s: Settings = serde_json::from_value(merged).unwrap_or(defaults);
        // Older builds enabled both implicitly. Require a choice before recording in the background.
        if !s.general.privacy_setup_done {
            s.record.mic.enabled = false;
            s.clips.mode = "off".into();
        }
        s.normalize();
        s
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, file)
    }

    pub fn recordings_dir(&self) -> PathBuf {
        PathBuf::from(&self.folders.recordings)
    }

    pub fn clips_dir(&self) -> PathBuf {
        PathBuf::from(&self.folders.clips)
    }
}

/// Overlays `src` onto `dst` (objects key by key), so a settings file from an older version keeps working.
fn merge(dst: &mut serde_json::Value, src: serde_json::Value) {
    match (dst, src) {
        (serde_json::Value::Object(d), serde_json::Value::Object(s)) => {
            for (k, v) in s {
                match d.get_mut(&k) {
                    Some(slot) => merge(slot, v),
                    None => {
                        d.insert(k, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_have_the_snipping_tool_keys() {
        let s = Settings::defaults(Path::new("C:/V"), Path::new("C:/P"));
        assert!(s.hotkeys.snip.win && s.hotkeys.snip.shift && s.hotkeys.snip.vk == 'S' as u32);
        assert!(s.hotkeys.record.ctrl && s.hotkeys.record.vk == 0xDD);
        assert!(s.hotkeys.clip.alt && s.hotkeys.clip.vk == 0x79);
        assert_eq!(s.hotkeys.snip.label, "Win + Shift + S");
        assert_eq!(s.hotkeys.clip.label, "Alt + F10");
        assert_eq!(s.clips.mode, "off");
        assert!(!s.general.privacy_setup_done && !s.general.replace_windows_snip && !s.record.mic.enabled);
        assert_eq!(s.clips.seconds, 30);
        assert_eq!(s.clips.source, ClipSource::Auto);
        assert!(s.performance.game_mode && s.performance.gpu_priority);
        assert_eq!(s.folders.save_images, Path::new("C:/P").join("Screenshots").to_string_lossy());
    }

    #[test]
    fn older_implicit_capture_requires_consent_once() {
        let f = std::env::temp_dir().join(format!("snip-consent-{}.json", std::process::id()));
        let load = || Settings::load(&f, Path::new("V"), Path::new("P"));
        std::fs::write(&f, r#"{"record":{"mic":{"enabled":true}},"clips":{"mode":"always"}}"#).unwrap();
        let mut s = load();
        assert!(!s.record.mic.enabled && !s.general.privacy_setup_done);
        assert_eq!(s.clips.mode, "off");
        s.general.privacy_setup_done = true;
        s.record.mic.enabled = true;
        s.clips.mode = "games".into();
        s.save(&f).unwrap();
        assert!(load().record.mic.enabled);
        assert_eq!(load().clips.mode, "games");
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn partial_files_keep_defaults_and_bad_values_are_fixed() {
        let dir = std::env::temp_dir().join(format!("snip-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        // an older file: no clips/performance sections, no clip key
        std::fs::write(
            &f,
            r#"{"record":{"fps":59,"codec":"av9"},"capture":{"showToast":false},"hotkeys":{"printScreen":false},"clips":{"seconds":45,"mode":"sometimes"}}"#,
        )
        .unwrap();
        let s = Settings::load(&f, Path::new("C:/V"), Path::new("C:/P"));
        assert_eq!(s.record.picture.fps, 60);
        assert_eq!(s.record.picture.codec, "h264");
        assert!(!s.capture.show_toast);
        assert!(!s.general.notifications_muted);
        let mut muted = s.clone();
        muted.general.notifications_muted = true;
        muted.save(&f).unwrap();
        assert!(Settings::load(&f, Path::new("C:/V"), Path::new("C:/P")).general.notifications_muted);
        assert!(s.capture.copy_to_clipboard);
        assert!(!s.hotkeys.print_screen);
        assert_eq!(s.hotkeys.clip.label, "Alt + F10");
        assert_eq!(s.clips.seconds, 30);
        assert_eq!(s.clips.mode, "off");
        assert!(s.performance.game_mode);
        assert!(s.folders.clips.ends_with("Clips"));
        assert_eq!(s.record.system_audio.volume, 100);
        assert_eq!(s.record.mic.volume, 100);
        assert!(!s.record.mic.mono && !s.record.mic.limiter && s.record.mic.noise_gate_db.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn audio_edit_fields_clamp_and_convert() {
        let mut a = AudioPick {
            enabled: true,
            device_id: Some(String::new()),
            volume: 999,
            mono: true,
            noise_gate_db: Some(-99),
            high_pass: true,
            bass_db: 50,
            treble_db: -50,
            limiter: true,
        };
        a.normalize();
        assert!(a.device_id.is_none());
        assert_eq!(a.volume, 200);
        assert_eq!(a.noise_gate_db, Some(-60));
        assert_eq!(a.bass_db, 12);
        assert_eq!(a.treble_db, -12);
        let fx = a.fx();
        assert!((fx.volume - 2.0).abs() < 1e-5);
        assert_eq!(fx.noise_gate_db, Some(-60.0));
        assert!(fx.mono && fx.high_pass && fx.limiter);
    }

    #[test]
    fn taking_another_actions_keys_swaps_them() {
        let before = Settings::defaults(Path::new("C:/V"), Path::new("C:/P"));
        let key = |vk| Hotkey { ctrl: true, alt: false, shift: false, win: false, vk, label: String::new() };
        // Save clip takes Ctrl + ] from Record: Record gets Alt + F10.
        let mut s = before.clone();
        s.hotkeys.clip = key(0xDD);
        s.swap_clashing_hotkeys(&before);
        s.normalize();
        assert_eq!(s.hotkeys.clip.label, "Ctrl + ]");
        assert_eq!(s.hotkeys.record.label, "Alt + F10");
        // then Record goes to Ctrl + [: nothing else moves
        let before = s.clone();
        s.hotkeys.record = key(0xDB);
        s.swap_clashing_hotkeys(&before);
        assert_eq!(s.hotkeys.record.vk, 0xDB);
        assert_eq!(s.hotkeys.clip.vk, 0xDD);
        assert_eq!(s.hotkeys.snip.vk, 'S' as u32);
    }

    #[test]
    fn clip_picture_migrates_then_saves_independently() {
        let file = std::env::temp_dir().join(format!("snip-picture-{}.json", std::process::id()));
        let load = || Settings::load(&file, Path::new("C:/V"), Path::new("C:/P"));
        std::fs::write(
            &file,
            r#"{"record":{"fps":240,"quality":"ultra","codec":"hevc","cursor":false},"clips":{"mode":"off","seconds":60}}"#,
        )
        .unwrap();
        let mut s = load();
        assert_eq!(s.record.picture.fps, 240);
        assert_eq!(s.clips.picture.fps, 60);
        assert_eq!(s.clips.picture.max_height(), None);
        assert_eq!(s.clips.picture.quality, "ultra");
        assert_eq!(s.clips.picture.codec, "hevc");
        assert!(!s.clips.picture.cursor);
        assert_eq!(s.clips.mode, "off");
        assert_eq!(s.clips.seconds, 60);

        s.clips.picture = Picture { fps: 144, resolution: "1080p".into(), ..Picture::default() };
        s.save(&file).unwrap();
        let saved = load();
        assert_eq!(saved.clips.picture, s.clips.picture);
        assert_eq!(saved.record.picture, s.record.picture);

        std::fs::write(&file, r#"{"clips":{"fps":61,"resolution":"bad","quality":"bad","codec":"bad"}}"#).unwrap();
        assert_eq!(load().clips.picture, Picture::default());
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn clip_source_round_trips_and_defaults_on_old_files() {
        let dir = std::env::temp_dir().join(format!("snip-clip-source-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        let mut s = Settings::defaults(Path::new("C:/V"), Path::new("C:/P"));
        s.clips.source = ClipSource::Window {
            hwnd: 4242,
            title: "Roblox".into(),
            process: "RobloxPlayerBeta.exe".into(),
        };
        s.save(&f).unwrap();
        let loaded = Settings::load(&f, Path::new("C:/V"), Path::new("C:/P"));
        assert_eq!(loaded.clips.source, s.clips.source);

        s.clips.source = ClipSource::Display {
            device_name: r"\\.\DISPLAY2".into(),
            label: "Display 2".into(),
        };
        s.save(&f).unwrap();
        let loaded2 = Settings::load(&f, Path::new("C:/V"), Path::new("C:/P"));
        assert_eq!(loaded2.clips.source, s.clips.source);

        // Old settings file with no clips.source falls back cleanly to Auto.
        std::fs::write(&f, r#"{"clips":{"mode":"always","seconds":60,"sound":true}}"#).unwrap();
        let loaded3 = Settings::load(&f, Path::new("C:/V"), Path::new("C:/P"));
        assert_eq!(loaded3.clips.source, ClipSource::Auto);
        let _ = std::fs::remove_dir_all(dir);
    }
}
