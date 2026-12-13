//! Snip's recorder: one monitor (or an area of it) at a steady frame rate, hardware-encoded on the GPU, with
//! PC audio and the microphone on separate tracks (plus an optional mixed track).
//!
//! A [`Session`] captures and encodes once; what it encodes can go to a recording file, to the instant-replay
//! buffer (the last N seconds, kept in a ring file on disk) or both at the same time, so a recording made while
//! instant replay runs costs nothing extra.
//!
//! Threads: the pacer wakes at exactly `fps`, takes the newest desktop picture (DXGI Desktop Duplication, the
//! mouse pointer drawn on it on the GPU), converts it to NV12 on the GPU and hands it to the encoder thread,
//! which drives the GPU's encoder; one thread per audio source; the mux thread AAC-encodes the audio, fills the
//! replay buffer and writes the file. The CPU never touches pixels. Windows.Graphics.Capture is only the
//! fallback where duplication can't run: while it captures, Windows draws the real pointer in software.

mod align;
mod audio;
mod capture;
mod devices;
mod dupl;
mod encoder;
mod fx;
mod gpu;
mod mux;
mod tracks;
mod util;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, GetCurrentThread, SetThreadPriority, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, THREAD_PRIORITY_ABOVE_NORMAL, TIMER_ALL_ACCESS,
};

pub use align::{Aligner, Mixer};
pub use audio::{AudioMonitor, MonitorConfig, MonitorLevels, MonitorSource};
pub use devices::{inputs as audio_inputs, outputs as audio_outputs, AudioDevice};
pub use encoder::Codec;
pub use fx::{AudioFx, AudioLevel, AudioProcessor, FLOOR_DB};
pub use gpu::Poster;
pub use mux::clean_replay_dir;
pub use tracks::{extract_all_audio_m4a, extract_audio_m4a, extract_audio_wav, probe_audio_tracks, remux_mp4, trim_mp4, RemuxStats};
pub use util::{Error, Result};

use audio::{Control, Hub, Routing, Source};
use encoder::{EncoderInfo, MfLife, VideoEncoder, VideoIn, VideoSetup, VideoThread};
use mux::{MuxMsg, MuxSetup};
use util::{now_100ns, ComGuard};

/// A rectangle in physical pixels, relative to the monitor's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioInput {
    /// Endpoint id, or None for the Windows default device.
    pub device: Option<String>,
    /// Live per-source audio edits (volume, EQ, noise gate, mono, limiter).
    pub fx: AudioFx,
}

#[derive(Clone, Debug)]
pub struct ReplayConfig {
    /// Keep this many seconds (clips can be up to this long).
    pub seconds: u32,
    /// Folder of the ring file.
    pub dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// HMONITOR of the monitor to record (used when `window` is None).
    pub monitor: isize,
    /// Optional HWND of a single top-level window to capture cleanly via Windows.Graphics.Capture.
    pub window: Option<isize>,
    /// Only this part of the monitor (None = all of it; ignored when `window` is Some).
    pub area: Option<Area>,
    pub fps: u32,
    /// Scale down so the video is at most this tall (None = native). Never scales up.
    pub max_height: Option<u32>,
    pub bitrate: u32,
    pub codec: Codec,
    pub cursor: bool,
    /// Record what the PC plays (loopback of this output device).
    pub system_audio: Option<AudioInput>,
    pub mic: Option<AudioInput>,
    /// Write a first track with PC audio and the mic mixed (only when both are on).
    pub mixed_track: bool,
    /// Instant replay: keep the last seconds for clips.
    pub replay: Option<ReplayConfig>,
    /// Let Snip's GPU work go before a game's (see `gpu::GpuBoost`).
    pub gpu_priority: bool,
}

/// What makes two sessions produce the same video: a recording can join a running instant-replay session when
/// its key is the same.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionKey {
    pub monitor: isize,
    pub window: Option<isize>,
    pub area: Option<Area>,
    pub fps: u32,
    pub max_height: Option<u32>,
    pub bitrate: u32,
    pub codec: Codec,
    pub cursor: bool,
    pub system_audio: Option<AudioInput>,
    pub mic: Option<AudioInput>,
    pub mixed_track: bool,
}

impl SessionConfig {
    pub fn key(&self) -> SessionKey {
        SessionKey {
            monitor: self.monitor,
            window: self.window,
            area: self.area,
            fps: self.fps,
            max_height: self.max_height,
            bitrate: self.bitrate,
            codec: self.codec,
            cursor: self.cursor,
            system_audio: self.system_audio.clone(),
            mic: self.mic.clone(),
            mixed_track: self.mixed_track,
        }
    }
}

#[derive(Debug)]
pub struct RecordResult {
    pub path: PathBuf,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub audio_tracks: Vec<String>,
    pub frames: u64,
    pub dropped: u64,
    pub bytes: u64,
    pub encoder: String,
    pub poster: Option<Poster>,
}

#[derive(Debug)]
pub struct ClipResult {
    pub path: PathBuf,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub audio_tracks: Vec<String>,
    pub frames: u64,
    pub bytes: u64,
    pub poster: Option<Poster>,
}

/// Call once when the app starts (any thread; it blocks for a second or two): creates the GPU device, keeps
/// Media Foundation loaded and loads the hardware encoder once, so pressing record later starts at once.
/// Returns a description of the encoder ("GPU · encoder").
pub fn warm_up(codec: Codec) -> Result<String> {
    use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_FULL, MF_VERSION};
    let _com = ComGuard::mta();
    static MF: std::sync::Once = std::sync::Once::new();
    MF.call_once(|| unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    });
    let gpu = gpu::shared_device()?;
    // One duplication of the primary monitor (and the pointer shaders): the first in a process loads a lot.
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
        let m = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        if let Err(e) = dupl::Duplication::start(&gpu, m, true) {
            log::warn!("desktop duplication: {e}");
        }
    }
    let info = encoder::probe(&gpu, codec)?;
    Ok(describe(&gpu.adapter, &info))
}

fn describe(adapter: &str, info: &EncoderInfo) -> String {
    if info.hardware {
        format!("{adapter} · {}", info.name)
    } else {
        format!("{} (software)", info.name)
    }
}

/// Bitrate for a quality preset, scaled by pixels and (sub-linearly) by frame rate.
pub fn bitrate_for(width: u32, height: u32, fps: u32, bits_per_pixel_at_60: f64) -> u32 {
    let px = width as f64 * height as f64;
    let rate = 60.0 * (fps as f64 / 60.0).powf(0.6);
    (px * rate * bits_per_pixel_at_60).clamp(1_500_000.0, 150_000_000.0) as u32
}

/// The size the video will have: the area rounded to even numbers (NV12), scaled to `max_height`.
pub fn output_size(w: u32, h: u32, max_height: Option<u32>) -> (u32, u32) {
    let (mut ow, mut oh) = (w as f64, h as f64);
    if let Some(m) = max_height {
        if (m as f64) < oh {
            ow = ow * m as f64 / oh;
            oh = m as f64;
        }
    }
    let even = |v: f64| ((v.round() as u32) & !1).max(2);
    (even(ow), even(oh))
}

/// Size of the replay ring file: the buffer's seconds (plus a margin for key frames and a clip being read
/// while recording goes on) at a little above the average bitrate.
pub fn replay_bytes(bitrate: u32, audio_tracks: usize, seconds: u32) -> u64 {
    let per_sec = (bitrate as f64 * 1.3 + audio_tracks as f64 * 192_000.0) / 8.0;
    (per_sec * (seconds as f64 + 8.0)) as u64 + 4 * 1024 * 1024
}

struct Shared {
    stop: AtomicBool,
    frozen: AtomicBool,
    allowed: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    frames: AtomicU64,
    dropped: AtomicU64,
    /// Why frames were dropped: [late (PC stalled), queue full, encoder busy].
    why: [AtomicU64; 3],
    error: Arc<Mutex<Option<String>>>,
    file_error: Arc<Mutex<Option<String>>>,
}

struct FileInfo {
    path: PathBuf,
    started: Instant,
    dropped_at_start: u64,
}

/// The threads of a running session (taken apart by `stop`).
struct Threads {
    capture: Option<capture::MonitorCapture>,
    pacer: Option<JoinHandle<()>>,
    audio: Vec<JoinHandle<()>>,
    encoder: Option<JoinHandle<()>>,
    /// Hangs up when the encoder thread ends (a driver that never finishes draining must not hang Snip).
    encoder_done: Option<std::sync::mpsc::Receiver<()>>,
    mux: Option<JoinHandle<Option<mux::FileStats>>>,
}

/// A running capture + encode. Shareable between threads (`Arc<Session>`): instant replay saves clips from
/// another thread while the app records on the same session.
pub struct Session {
    key: SessionKey,
    shared: Arc<Shared>,
    control: Arc<Control>,
    latest: Arc<capture::Latest>,
    threads: Mutex<Threads>,
    mux_tx: Mutex<Option<SyncSender<MuxMsg>>>,
    force_key: Arc<AtomicBool>,
    buffered: Arc<AtomicU64>,
    file: Mutex<Option<FileInfo>>,
    replay_seconds: Option<u32>,
    gpu: Arc<gpu::Gpu>,
    crop: RECT,
    /// The monitor's mode when the session started.
    mode: (u32, u32),
    size: (u32, u32),
    fps: u32,
    tracks: Vec<String>,
    encoder_name: String,
    _boost: gpu::GpuBoost,
}

/// What delivers the desktop.
enum Capture {
    /// DXGI Desktop Duplication, polled by the pacer.
    Dupl(dupl::Duplication),
    /// Windows.Graphics.Capture, where duplication can't run (it fills `latest` from its own callback).
    Wgc(capture::MonitorCapture),
}

impl Capture {
    fn size(&self) -> (u32, u32) {
        match self {
            Capture::Dupl(d) => d.size(),
            Capture::Wgc(c) => c.size,
        }
    }

    fn latest(&self) -> Arc<capture::Latest> {
        match self {
            Capture::Dupl(d) => d.latest.clone(),
            Capture::Wgc(c) => c.latest.clone(),
        }
    }
}

/// Desktop Duplication when it runs, else Windows.Graphics.Capture (a monitor on another GPU, a rotated one).
/// WGC makes Windows draw the real mouse pointer in software for as long as it captures (with or without the
/// pointer in the video): the pointer then moves only when the compositor gets a frame out and skips frames
/// whenever the GPU is busy. `SNIP_CAPTURE=wgc` forces it in debug builds.
fn open_capture(gpu: &Arc<gpu::Gpu>, monitor: HMONITOR, cursor: bool, fps: u32) -> Result<Capture> {
    if !cfg!(debug_assertions) || std::env::var("SNIP_CAPTURE").map(|v| v != "wgc").unwrap_or(true) {
        match dupl::Duplication::start(gpu, monitor, cursor) {
            Ok(d) => {
                log::info!("capture: desktop duplication {:?}", d.size());
                return Ok(Capture::Dupl(d));
            }
            Err(e) => log::warn!("desktop duplication couldn't start ({e}): using Windows.Graphics.Capture"),
        }
    }
    capture::MonitorCapture::start(gpu, monitor, cursor, fps).map(Capture::Wgc)
}

fn spawn<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> Result<JoinHandle<T>> {
    std::thread::Builder::new().name(name.into()).spawn(f).map_err(|e| Error(format!("{name} thread: {e}")))
}

impl Session {
    pub fn start(cfg: SessionConfig) -> Result<Session> {
        Self::start_guarded(cfg, None)
    }

    /// The predicate is checked before publishing each frame. Losing focus stops inputs
    /// permanently for this session, leaving only the existing ring available to save.
    pub fn start_guarded(cfg: SessionConfig, allowed: Option<Box<dyn Fn() -> bool + Send + Sync>>) -> Result<Session> {
        if allowed.as_ref().is_some_and(|check| !check()) {
            return Err("the capture source is no longer in front".into());
        }
        let t_start = Instant::now();
        let key = cfg.key();
        let fps = cfg.fps.clamp(1, 360);
        let background = cfg.replay.is_some();
        let capture_rate = if background || fps >= 120 { fps } else { fps * 2 };
        let monitor = HMONITOR(cfg.monitor as *mut _);
        let gpu = gpu::shared_device()?;
        let boost = gpu::GpuBoost::new(cfg.gpu_priority);
        util::trace("device", t_start);

        // The area, clipped to the monitor (or full window when capturing a single window), at least 16 px.
        let (mw, mh) = match cfg.window {
            Some(w) => capture::window_size(HWND(w as *mut _))?,
            None => capture::monitor_size(monitor)?,
        };
        let eff_area = if cfg.window.is_some() { None } else { cfg.area };
        let crop = match eff_area {
            Some(a) => {
                let l = a.x.clamp(0, mw as i32 - 1);
                let t = a.y.clamp(0, mh as i32 - 1);
                let r = (a.x + a.width as i32).clamp(l + 1, mw as i32);
                let b = (a.y + a.height as i32).clamp(t + 1, mh as i32);
                RECT { left: l, top: t, right: r, bottom: b }
            }
            None => RECT { left: 0, top: 0, right: mw as i32, bottom: mh as i32 },
        };
        let (cw, ch) = ((crop.right - crop.left) as u32, (crop.bottom - crop.top) as u32);
        if cw < 16 || ch < 16 {
            return Err("the area to record is too small".into());
        }
        let size = output_size(cw, ch, cfg.max_height);

        // 12 NV12 textures (~36 MB at 1080p) give high-FPS (120–240 fps) encoding enough cushion to absorb
        // brief GPU/NVENC spikes without dropping frames, while staying small next to a game.
        const SLOTS: usize = 12;
        let slots = gpu::Slots::new(SLOTS);
        let targets = gpu::targets(&gpu, size.0, size.1, SLOTS)?;

        // Audio tracks in file order.
        let both = cfg.system_audio.is_some() && cfg.mic.is_some();
        let mut tracks = Vec::new();
        let mut routing = Routing { system: None, mic: None, mixed: None };
        if both && cfg.mixed_track {
            routing.mixed = Some(tracks.len() as u32);
            tracks.push("PC + Mic".to_string());
        }
        if cfg.system_audio.is_some() {
            routing.system = Some(tracks.len() as u32);
            tracks.push("PC audio".to_string());
        }
        if cfg.mic.is_some() {
            routing.mic = Some(tracks.len() as u32);
            tracks.push("Mic".to_string());
        }

        let error = Arc::new(Mutex::new(None));
        let file_error = Arc::new(Mutex::new(None));
        let buffered = Arc::new(AtomicU64::new(0));
        let replay_seconds = cfg.replay.as_ref().map(|r| r.seconds.clamp(5, 3600));

        // The mux thread (AAC encoders, replay buffer).
        let (mux_tx, mux_rx) = sync_channel::<MuxMsg>(4096);
        let (mux_ready_tx, mux_ready_rx) = channel();
        let mux = {
            let setup = MuxSetup {
                audio_tracks: tracks.len() as u32,
                replay: cfg
                    .replay
                    .as_ref()
                    .map(|r| (r.dir.clone(), replay_bytes(cfg.bitrate, tracks.len(), replay_seconds.unwrap_or(30)))),
                error: error.clone(),
                file_error: file_error.clone(),
                buffered_ms: buffered.clone(),
                replay_seconds: replay_seconds.unwrap_or(0),
            };
            spawn("snip-mux", move || mux::run(setup, mux_rx, mux_ready_tx))?
        };

        // The video encoder sets up on its own thread while the capture starts here.
        let (vid_tx, vid_rx) = sync_channel::<VideoIn>(SLOTS);
        let vid_queued = Arc::new(AtomicUsize::new(0));
        let (enc_ready_tx, enc_ready_rx) = channel::<Result<EncoderInfo>>();
        let (enc_done_tx, enc_done_rx) = channel::<()>();
        let force_key = Arc::new(AtomicBool::new(false));
        let encoder = {
            let t = VideoThread {
                targets: targets.clone(),
                slots: slots.clone(),
                queued: vid_queued.clone(),
                out: mux_tx.clone(),
                force_key: force_key.clone(),
                error: error.clone(),
            };
            let gpu = gpu.clone();
            let setup = VideoSetup { width: size.0, height: size.1, fps, bitrate: cfg.bitrate, codec: cfg.codec };
            spawn("snip-encoder", move || {
                let _done = enc_done_tx;
                let _com = ComGuard::mta();
                if !background {
                    unsafe {
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                    }
                }
                let _mf = match MfLife::start() {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = enc_ready_tx.send(Err(e));
                        return;
                    }
                };
                match VideoEncoder::create(&gpu, &setup) {
                    Ok(enc) => {
                        let _ = enc_ready_tx.send(Ok(enc.info.clone()));
                        encoder::run_video(enc, vid_rx, t);
                    }
                    Err(e) => {
                        let _ = enc_ready_tx.send(Err(e));
                    }
                }
            })?
        };

        let started = match cfg.window {
            Some(w) => capture::MonitorCapture::start_window(&gpu, HWND(w as *mut _), cfg.cursor, capture_rate)
                .map(|c| {
                    log::info!("capture: window {:?}", c.size);
                    Capture::Wgc(c)
                }),
            None => open_capture(&gpu, monitor, cfg.cursor, capture_rate),
        }
        .and_then(|cap| {
            util::trace("capture started", t_start);
            if cfg.window.is_none() && cap.size() != (mw, mh) {
                return Err(Error("the monitor changed resolution while starting".into()));
            }
            let cap_crop = if cfg.window.is_some() {
                RECT { left: 0, top: 0, right: cap.size().0 as i32, bottom: cap.size().1 as i32 }
            } else {
                crop
            };
            let conv = gpu::Converter::new(&gpu, cap.size(), cap_crop, size, fps, &targets)?;
            Ok((cap, conv))
        });
        let enc_ready = enc_ready_rx.recv().unwrap_or_else(|_| Err("the encoder thread ended during setup".into()));
        let mux_ready = mux_ready_rx.recv().unwrap_or_else(|_| Err("the mux thread ended during setup".into()));
        util::trace("encoder ready", t_start);

        let tear_down = |vid_tx: SyncSender<VideoIn>, mux_tx: SyncSender<MuxMsg>, encoder: JoinHandle<()>, mux: JoinHandle<_>| {
            drop(vid_tx);
            let _ = encoder.join();
            let _ = mux_tx.send(MuxMsg::Finish);
            drop(mux_tx);
            let _ = mux.join();
        };
        let (cap, converter, info) = match (started, enc_ready, mux_ready) {
            (Ok((cap, conv)), Ok(info), Ok(())) => (cap, conv, info),
            (a, b, c) => {
                tear_down(vid_tx, mux_tx, encoder, mux);
                return Err(a.err().or(b.err()).or(c.err()).unwrap_or_else(|| "could not start".into()));
            }
        };

        // Wait for the first desktop frame: the video starts with a picture, not black. (Duplication has it.)
        let latest = cap.latest();
        let wait = Instant::now();
        while latest.seq.load(Ordering::Acquire) == 0 && wait.elapsed() < Duration::from_millis(1500) {
            std::thread::sleep(Duration::from_millis(2));
        }
        if latest.seq.load(Ordering::Acquire) == 0 {
            drop(cap);
            tear_down(vid_tx, mux_tx, encoder, mux);
            return Err("the screen capture delivered no picture".into());
        }
        util::trace("first frame", t_start);
        let (mut wgc, dupl) = match cap {
            Capture::Dupl(d) => (None, Some(d)),
            Capture::Wgc(c) => (Some(c), None),
        };

        let t0 = now_100ns();
        let control = Arc::new(Control {
            t0,
            stop_at: AtomicI64::new(0),
            mic_muted: AtomicBool::new(false),
            system_fx: Mutex::new(cfg.system_audio.as_ref().map(|a| a.fx).unwrap_or_default()),
            mic_fx: Mutex::new(cfg.mic.as_ref().map(|a| a.fx).unwrap_or_default()),
        });
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            frozen: AtomicBool::new(false),
            allowed,
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            why: [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)],
            error,
            file_error,
        });

        let hub = Hub::new(routing, mux_tx.clone());
        let mut audio = Vec::new();
        if let Some(a) = &cfg.system_audio {
            audio.push(audio::spawn_source(Source::System, a.device.clone(), hub.clone(), control.clone()));
        }
        if let Some(a) = &cfg.mic {
            audio.push(audio::spawn_source(Source::Mic, a.device.clone(), hub.clone(), control.clone()));
        }
        drop(hub);

        let pacer = {
            let guarded_capture = if shared.allowed.is_some() { wgc.take() } else { None };
            let p = Pacer {
                gpu: gpu.clone(),
                conv: converter,
                targets,
                slots,
                tx: vid_tx,
                queued: vid_queued,
                max_queued: if background { 1 } else { SLOTS },
                background,
                shared: shared.clone(),
                control: control.clone(),
                fps,
                latest: latest.clone(),
                dupl,
                area: eff_area.map(|_| crop),
                mode: (mw, mh),
            };
            spawn("snip-pacer", move || {
                pace(p);
                drop(guarded_capture);
            })?
        };

        Ok(Session {
            key,
            shared,
            control,
            latest,
            threads: Mutex::new(Threads {
                capture: wgc,
                pacer: Some(pacer),
                audio,
                encoder: Some(encoder),
                encoder_done: Some(enc_done_rx),
                mux: Some(mux),
            }),
            mux_tx: Mutex::new(Some(mux_tx)),
            force_key,
            buffered,
            file: Mutex::new(None),
            replay_seconds,
            gpu: gpu.clone(),
            crop,
            mode: (mw, mh),
            size,
            fps,
            tracks,
            encoder_name: describe(&gpu.adapter, &info),
            _boost: boost,
        })
    }

    pub fn key(&self) -> &SessionKey {
        &self.key
    }

    fn now(&self) -> i64 {
        (now_100ns() - self.control.t0).max(0)
    }

    fn send(&self, m: MuxMsg) -> Result<()> {
        let tx = self.mux_tx.lock().clone().ok_or("the recorder has stopped")?;
        tx.send(m).map_err(|_| "the recorder has stopped".into())
    }

    /// Starts writing `path` (at the next key frame, which is asked for right away).
    pub fn start_recording(&self, path: PathBuf) -> Result<()> {
        let mut f = self.file.lock();
        if f.is_some() {
            return Err("already recording".into());
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        self.force_key.store(true, Ordering::Release);
        self.send(MuxMsg::StartFile { path: path.clone(), from: self.now() })?;
        *f = Some(FileInfo { path, started: Instant::now(), dropped_at_start: self.shared.dropped.load(Ordering::Relaxed) });
        Ok(())
    }

    pub fn is_recording(&self) -> bool {
        self.file.lock().is_some()
    }

    /// The file being written and for how long.
    pub fn recording(&self) -> Option<(PathBuf, Duration)> {
        self.file.lock().as_ref().map(|f| (f.path.clone(), f.started.elapsed()))
    }

    /// Ends the recording (the session keeps running for instant replay). Blocks until the file is finished.
    pub fn stop_recording(&self) -> Result<RecordResult> {
        let info = self.file.lock().take().ok_or("not recording")?;
        let (tx, rx) = channel();
        self.send(MuxMsg::StopFile { at: self.now(), reply: tx })?;
        let stats = rx.recv_timeout(Duration::from_secs(20)).map_err(|_| Error("the recording didn't finish in time".into()))??;
        Ok(self.record_result(stats, info))
    }

    fn record_result(&self, stats: mux::FileStats, info: FileInfo) -> RecordResult {
        RecordResult {
            path: stats.path,
            duration_ms: (stats.duration / 10_000) as u64,
            width: self.size.0,
            height: self.size.1,
            fps: self.fps,
            audio_tracks: self.tracks.clone(),
            frames: stats.frames,
            dropped: self.shared.dropped.load(Ordering::Relaxed).saturating_sub(info.dropped_at_start),
            bytes: stats.bytes,
            encoder: self.encoder_name.clone(),
            poster: self.poster(),
        }
    }

    /// Saves the last `seconds` of instant replay as an MP4 (blocks until written; recording goes on).
    pub fn save_clip(&self, seconds: u32, path: PathBuf) -> Result<ClipResult> {
        if self.replay_seconds.is_none() {
            return Err("instant replay is off".into());
        }
        // Snapshot the replay buffer immediately at the moment the user pressed Clip, then grab the small
        // GPU-downscaled poster in parallel while `snip-clip` muxes the MP4 on a background thread.
        let (tx, rx) = channel();
        self.send(MuxMsg::SaveClip { seconds, path, reply: tx })?;
        // The latest GPU surface can include a window that appeared during Alt+Tab.
        let poster = if self.refresh_guard() { None } else { self.poster() };
        let poster = poster.filter(|_| !self.refresh_guard());
        let stats = rx.recv_timeout(Duration::from_secs(60)).map_err(|_| Error("the clip didn't finish in time".into()))??;
        Ok(ClipResult {
            path: stats.path,
            duration_ms: (stats.duration / 10_000) as u64,
            width: self.size.0,
            height: self.size.1,
            fps: self.fps,
            audio_tracks: self.tracks.clone(),
            frames: stats.frames,
            bytes: stats.bytes,
            poster,
        })
    }

    /// How much a clip saved now would hold (ms); 0 without instant replay.
    pub fn buffered_ms(&self) -> u64 {
        self.buffered.load(Ordering::Relaxed)
    }

    pub fn refresh_guard(&self) -> bool {
        self.shared.check_focus(&self.control, now_100ns())
    }

    pub fn frozen(&self) -> bool {
        self.shared.frozen.load(Ordering::Acquire)
    }

    pub fn replay_seconds(&self) -> Option<u32> {
        self.replay_seconds
    }

    /// The newest frame, small, for the gallery (downscaled on the GPU to 480 px wide).
    pub fn poster(&self) -> Option<Poster> {
        let read = {
            let held = self.latest.held.lock();
            let h = held.as_ref()?;
            let area = (self.key.window.is_none() && self.key.area.is_some()).then_some(self.crop);
            let src = source_rect(area, self.mode, h.size).ok()?;
            gpu::PosterRead::start(&self.gpu, &h.tex, src, 480).ok()?
        };
        read.finish(&self.gpu, 480).ok()
    }

    /// True if the captured target (e.g. a pinned window) was closed.
    pub fn target_closed(&self) -> bool {
        self.latest.closed.load(Ordering::Acquire)
    }

    pub fn set_mic_muted(&self, muted: bool) {
        self.control.mic_muted.store(muted, Ordering::Relaxed);
    }

    pub fn mic_muted(&self) -> bool {
        self.control.mic_muted.load(Ordering::Relaxed)
    }

    /// Updates live per-source audio edits without restarting capture or clearing the replay buffer.
    pub fn set_audio_fx(&self, system: AudioFx, mic: AudioFx) {
        *self.control.system_fx.lock() = system;
        *self.control.mic_fx.lock() = mic;
    }

    /// A fatal session error (the file is still finished cleanly on stop).
    pub fn failure(&self) -> Option<String> {
        if let Some(e) = self.shared.error.lock().clone() {
            return Some(e);
        }
        self.latest.resized.load(Ordering::Acquire).then(|| "the display changed resolution".to_string())
    }

    /// A failure on the active recording file (e.g. disk full on the recordings drive) or a fatal session error.
    pub fn recording_failure(&self) -> Option<String> {
        if let Some(e) = self.shared.file_error.lock().clone() {
            return Some(e);
        }
        self.failure()
    }

    pub fn encoder(&self) -> &str {
        &self.encoder_name
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    pub fn tracks(&self) -> &[String] {
        &self.tracks
    }

    pub fn frames(&self) -> (u64, u64) {
        (self.shared.frames.load(Ordering::Relaxed), self.shared.dropped.load(Ordering::Relaxed))
    }

    /// Stops everything; a recording still running is finished and returned. Later calls do nothing.
    pub fn stop(&self) -> Result<Option<RecordResult>> {
        let info = self.file.lock().take();
        // The poster before the capture goes away.
        let poster = if info.is_some() { self.poster() } else { None };
        let stats = self.shutdown();
        let why: Vec<u64> = self.shared.why.iter().map(|w| w.load(Ordering::Relaxed)).collect();
        log::info!(
            "session ended: {} frames, dropped late/queue/encoder = {why:?}",
            self.shared.frames.load(Ordering::Relaxed)
        );
        if cfg!(debug_assertions) && std::env::var_os("SNIP_TRACE").is_some() {
            eprintln!("[snip-record] frames {} dropped late/queue/encoder = {why:?}", self.shared.frames.load(Ordering::Relaxed));
        }
        match (info, stats) {
            (Some(info), Some(stats)) => {
                let mut r = self.record_result(stats, info);
                r.poster = poster;
                Ok(Some(r))
            }
            (Some(_), None) => Err(self.recording_failure().unwrap_or_else(|| "the recording couldn't be finished".into()).into()),
            _ => Ok(None),
        }
    }

    fn shutdown(&self) -> Option<mux::FileStats> {
        let mut th = self.threads.lock();
        if th.pacer.is_none() && th.mux.is_none() {
            return None;
        }
        let _ = self.control.stop_at.compare_exchange(0, now_100ns(), Ordering::AcqRel, Ordering::Relaxed);
        self.shared.stop.store(true, Ordering::Release);
        if let Some(p) = th.pacer.take() {
            let _ = p.join(); // it tells the encoder to drain
        }
        for a in th.audio.drain(..) {
            let _ = a.join();
        }
        if let Some(e) = th.encoder.take() {
            let hung = th
                .encoder_done
                .take()
                .map(|d| matches!(d.recv_timeout(Duration::from_secs(5)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)))
                .unwrap_or(false);
            if hung {
                log::error!("the video encoder did not finish draining; leaving it behind");
            } else {
                let _ = e.join();
            }
        }
        if let Some(tx) = self.mux_tx.lock().take() {
            let _ = tx.send(MuxMsg::Finish);
        }
        let stats = th.mux.take().and_then(|m| m.join().ok()).flatten();
        th.capture.take();
        stats
    }

    /// Still capturing (not stopped)?
    pub fn running(&self) -> bool {
        self.threads.lock().pacer.is_some()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Timer(HANDLE);

impl Timer {
    fn new() -> Option<Self> {
        unsafe {
            CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
                .ok()
                .map(Timer)
        }
    }
    /// Sleeps for `d` (100 ns units) with sub-millisecond precision.
    fn sleep(&self, d: i64) {
        if d <= 0 {
            return;
        }
        unsafe {
            let due = -d;
            if SetWaitableTimer(self.0, &due, 0, None, None, false).is_ok() && WaitForSingleObject(self.0, 1000) == WAIT_OBJECT_0 {
                return;
            }
        }
        std::thread::sleep(Duration::from_nanos(d as u64 * 100));
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Frame `k` of the recording is due at `t0 + k / fps` (exact, no drift).
fn tick(k: u64, fps: u32) -> i64 {
    (k as i128 * 10_000_000 / fps as i128) as i64
}

struct Pacer {
    gpu: Arc<gpu::Gpu>,
    conv: gpu::Converter,
    targets: Vec<ID3D11Texture2D>,
    slots: Arc<gpu::Slots>,
    tx: SyncSender<VideoIn>,
    queued: Arc<AtomicUsize>,
    max_queued: usize,
    background: bool,
    shared: Arc<Shared>,
    control: Arc<Control>,
    fps: u32,
    latest: Arc<capture::Latest>,
    /// Desktop Duplication, polled here before each frame (None: Windows.Graphics.Capture fills `latest`).
    dupl: Option<dupl::Duplication>,
    /// The recorded area of the monitor (None = all of it, whatever its mode) and the mode it belongs to.
    area: Option<RECT>,
    mode: (u32, u32),
}

/// The part of a captured picture that goes into the video.
fn source_rect(area: Option<RECT>, mode: (u32, u32), size: (u32, u32)) -> Result<RECT> {
    match area {
        None => Ok(RECT { left: 0, top: 0, right: size.0 as i32, bottom: size.1 as i32 }),
        Some(a) if size == mode => Ok(a),
        Some(_) => Err("the display changed resolution".into()),
    }
}

fn freeze_input(frozen: &AtomicBool, stop_at: &AtomicI64, due: i64, allowed: impl FnOnce() -> bool) -> bool {
    if frozen.load(Ordering::Acquire) { return true; }
    if allowed() { return false; }
    let _ = stop_at.compare_exchange(0, due, Ordering::AcqRel, Ordering::Relaxed);
    frozen.store(true, Ordering::Release);
    true
}

impl Shared {
    fn check_focus(&self, control: &Control, due: i64) -> bool {
        self.allowed.as_ref().is_some_and(|check| freeze_input(&self.frozen, &control.stop_at, due, check))
    }
}

fn pace(mut p: Pacer) {
    let _com = ComGuard::mta();
    if !p.background {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
    }
    let timer = Timer::new();
    let t0 = p.control.t0;
    let fps = p.fps;
    let mut k: u64 = 0;
    // The last picture converted and where: a desktop that didn't change is sent again without re-converting.
    let mut last: Option<(u64, usize)> = None;
    loop {
        let due = t0 + tick(k, fps);
        let now = now_100ns();
        if due > now {
            match &timer {
                Some(t) => t.sleep(due - now),
                None => std::thread::sleep(Duration::from_nanos((due - now) as u64 * 100)),
            }
        }
        let stop_at = p.control.stop_at.load(Ordering::Acquire);
        if p.shared.stop.load(Ordering::Acquire) && (stop_at == 0 || due >= stop_at) {
            break;
        }
        // Fell behind (the PC stalled): skip to the current frame instead of bursting.
        let now = now_100ns();
        let behind = ((now - t0).max(0) as i128 * fps as i128 / 10_000_000) as u64;
        if behind > k {
            p.shared.dropped.fetch_add(behind - k, Ordering::Relaxed);
            p.shared.why[0].fetch_add(behind - k, Ordering::Relaxed);
            k = behind;
            if stop_at != 0 && t0 + tick(k, fps) >= stop_at {
                break;
            }
        }

        if p.shared.check_focus(&p.control, due) {
            break;
        }
        // Skip GPU capture & colour conversion completely if the encoder queue is already full.
        if p.queued.load(Ordering::Acquire) >= p.max_queued {
            p.shared.dropped.fetch_add(1, Ordering::Relaxed);
            p.shared.why[1].fetch_add(1, Ordering::Relaxed);
            k += 1;
            continue;
        }

        if let Some(d) = p.dupl.as_mut() {
            if let Err(e) = d.poll() {
                // The GPU was reset: this session can't go on (the app starts a new one).
                let mut s = p.shared.error.lock();
                if s.is_none() {
                    log::error!("desktop duplication: {e}");
                    *s = Some(e.0);
                }
            }
        }
        let seq = p.latest.seq.load(Ordering::Acquire);
        let slot = match last {
            Some((s, prev_slot)) if s == seq && p.slots.take_exact(prev_slot) => Some(prev_slot),
            Some((s, prev_slot)) if s == seq => match p.slots.take() {
                // Unchanged picture whose previous slot is still in flight with the encoder: do a fast NV12-to-NV12
                // GPU copy instead of re-running VideoProcessorBlt color conversion.
                Some(slot) => {
                    unsafe {
                        p.gpu.context.CopyResource(&p.targets[slot], &p.targets[prev_slot]);
                    }
                    last = Some((seq, slot));
                    Some(slot)
                }
                None => {
                    p.shared.dropped.fetch_add(1, Ordering::Relaxed);
                    p.shared.why[2].fetch_add(1, Ordering::Relaxed);
                    None
                }
            },
            _ => match p.slots.take() {
                Some(slot) => {
                    let r = {
                        let held = p.latest.held.lock();
                        match held.as_ref() {
                            Some(h) => source_rect(p.area, p.mode, h.size).and_then(|src| {
                                let v = p.conv.view(&h.tex, h.size, src)?;
                                p.conv.convert(&v, slot, k as u32, src)
                            }),
                            None => Err(Error("no picture".into())),
                        }
                    };
                    match r {
                        Ok(()) => {
                            last = Some((seq, slot));
                            Some(slot)
                        }
                        Err(e) => {
                            p.slots.give_back(slot);
                            log::error!("frame conversion: {e}");
                            let mut s = p.shared.error.lock();
                            if s.is_none() {
                                *s = Some(e.0);
                            }
                            None
                        }
                    }
                }
                None => {
                    // The encoder is behind: drop this frame (the previous one stays on screen a little longer).
                    p.shared.dropped.fetch_add(1, Ordering::Relaxed);
                    p.shared.why[2].fetch_add(1, Ordering::Relaxed);
                    None
                }
            },
        };
        if let Some(slot) = slot {
            if p.shared.check_focus(&p.control, due) {
                p.slots.give_back(slot);
                break;
            }
            let msg = VideoIn::Frame { slot, time: tick(k, fps), dur: tick(k + 1, fps) - tick(k, fps) };
            // The encoder can receive immediately, so count the frame before publishing it.
            p.queued.fetch_add(1, Ordering::AcqRel);
            match p.tx.try_send(msg) {
                Ok(()) => {
                    p.shared.frames.fetch_add(1, Ordering::Relaxed);
                }
                Err(_) => {
                    p.queued.fetch_sub(1, Ordering::AcqRel);
                    p.slots.give_back(slot);
                    p.shared.dropped.fetch_add(1, Ordering::Relaxed);
                    p.shared.why[1].fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        k += 1;
    }
    let _ = p.tx.send(VideoIn::Stop);
}

#[allow(dead_code)]
fn _unused(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_size_is_even_and_never_upscaled() {
        assert_eq!(output_size(1920, 1080, None), (1920, 1080));
        assert_eq!(output_size(1720, 1080, Some(720)), (1146, 720));
        assert_eq!(output_size(801, 601, None), (800, 600));
        assert_eq!(output_size(640, 480, Some(1080)), (640, 480));
    }

    #[test]
    fn losing_focus_freezes_both_inputs_until_a_new_session() {
        let frozen = AtomicBool::new(false);
        let stop = AtomicI64::new(0);
        assert!(!freeze_input(&frozen, &stop, 100, || true));
        assert_eq!(stop.load(Ordering::Acquire), 0);
        assert!(freeze_input(&frozen, &stop, 200, || false));
        assert!(freeze_input(&frozen, &stop, 300, || true));
        assert_eq!(stop.load(Ordering::Acquire), 200);
    }

    #[test]
    fn ticks_do_not_drift() {
        assert_eq!(tick(60, 60), 10_000_000);
        assert_eq!(tick(144 * 3600, 144), 3600 * 10_000_000);
    }

    #[test]
    fn bitrate_scales() {
        let b60 = bitrate_for(1920, 1080, 60, 0.12);
        let b240 = bitrate_for(1920, 1080, 240, 0.12);
        assert!(b60 > 10_000_000 && b60 < 20_000_000, "{b60}");
        assert!(b240 > b60 * 2 && b240 < b60 * 3, "{b240}");
    }

    #[test]
    fn replay_file_fits_the_seconds() {
        // 1080p60 "high" (~16 Mbps), 3 tracks, 30 s: tens of MB, not hundreds
        let b = replay_bytes(16_000_000, 3, 30);
        assert!(b > 30 * 2_000_000 && b < 120_000_000, "{b}");
    }
}
