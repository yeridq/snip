//! WASAPI capture: "PC audio" (loopback of an output device) and the microphone, each on its own thread.
//! Windows converts both to 48 kHz stereo 16-bit for us (AUTOCONVERTPCM). Each source is placed on the
//! recording clock by an [`Aligner`] and handed to the [`Hub`], which feeds its own track and the mixer.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use crate::align::{frames_from_100ns, frames_to_100ns, Aligner, Mixer, CHANNELS, RATE};
use crate::fx::{AudioFx, AudioLevel, AudioProcessor, FLOOR_DB};
use crate::mux::MuxMsg;
use crate::util::{now_100ns, wide, ComGuard, Context, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    System,
    Mic,
}

/// Where each source's samples go: its own track and/or the mixed track (indexes into the writer's audio tracks).
pub struct Routing {
    pub system: Option<u32>,
    pub mic: Option<u32>,
    pub mixed: Option<u32>,
}

struct HubState {
    written: [u64; 3], // frames written per audio track index (0..3)
    mixer: Mixer,
    scratch: Vec<i16>,
}

pub struct Hub {
    routing: Routing,
    tx: SyncSender<MuxMsg>,
    state: Mutex<HubState>,
}

impl Hub {
    pub fn new(routing: Routing, tx: SyncSender<MuxMsg>) -> Arc<Self> {
        Arc::new(Hub {
            routing,
            tx,
            state: Mutex::new(HubState { written: [0; 3], mixer: Mixer::default(), scratch: Vec::new() }),
        })
    }

    fn queue(st: &mut HubState, track: u32, data: Vec<i16>) -> MuxMsg {
        let i = track as usize;
        let time = frames_to_100ns(st.written[i]);
        st.written[i] += (data.len() / CHANNELS) as u64;
        MuxMsg::Audio { track, time, data }
    }

    pub fn push(&self, src: Source, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        let mut m1 = None;
        let mut m2 = None;
        {
            let mut st = self.state.lock();
            let own = match src {
                Source::System => self.routing.system,
                Source::Mic => self.routing.mic,
            };
            if let Some(t) = own {
                m1 = Some(Self::queue(&mut st, t, samples.to_vec()));
            }
            if let Some(t) = self.routing.mixed {
                st.mixer.push(src == Source::Mic, samples);
                let mut out = std::mem::take(&mut st.scratch);
                st.mixer.drain(&mut out);
                if !out.is_empty() {
                    m2 = Some(Self::queue(&mut st, t, out));
                } else {
                    st.scratch = out;
                }
            }
        }
        // Send outside the mutex so a busy mux channel never blocks the other audio source.
        if let Some(m) = m1 {
            let _ = self.tx.send(m);
        }
        if let Some(m) = m2 {
            let _ = self.tx.send(m);
        }
    }
}

pub struct Control {
    pub t0: i64,
    /// 0 while recording; the stop instant (100 ns, performance-counter clock) once stopping.
    pub stop_at: AtomicI64,
    pub mic_muted: AtomicBool,
    pub system_fx: Mutex<AudioFx>,
    pub mic_fx: Mutex<AudioFx>,
}

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn open(device: Option<&str>, src: Source) -> Result<Stream> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ctx("audio devices")?;
        let dev = match device {
            Some(id) => {
                let w = wide(id);
                en.GetDevice(PCWSTR(w.as_ptr())).ctx("audio device")?
            }
            None => en
                .GetDefaultAudioEndpoint(if src == Source::System { eRender } else { eCapture }, eConsole)
                .ctx("default audio device")?,
        };
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).ctx("audio client")?;
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * CHANNELS as u32 * 2,
            nBlockAlign: (CHANNELS * 2) as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if src == Source::System {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        // 200 ms of buffer: plenty for a thread that drains every 10 ms.
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &fmt, None).ctx("starting audio capture")?;
        let capture: IAudioCaptureClient = client.GetService().ctx("capture client")?;
        client.Start().ctx("audio start")?;
        Ok(Stream { client, capture })
    }
}

/// Reads every packet the device has ready: (position in 100 ns, samples, silent?).
fn drain(s: &Stream, zeros: &mut Vec<i16>, mut f: impl FnMut(i64, &[i16], bool)) -> windows::core::Result<()> {
    unsafe {
        loop {
            let n = s.capture.GetNextPacketSize()?;
            if n == 0 {
                return Ok(());
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let mut qpc = 0u64;
            s.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
            let pos = if qpc == 0 {
                now_100ns() - frames_to_100ns(frames as u64)
            } else {
                qpc as i64
            };
            let len = frames as usize * CHANNELS;
            if silent {
                if zeros.len() < len {
                    zeros.resize(len, 0);
                }
                f(pos, &zeros[..len], true);
            } else if len == 0 {
                f(pos, &[], false);
            } else {
                let slice = std::slice::from_raw_parts(data as *const i16, len);
                f(pos, slice, false);
            }
            s.capture.ReleaseBuffer(frames)?;
        }
    }
}

/// Jitter absorbed before a source is corrected (30 ms).
const TOL_FRAMES: u64 = RATE as u64 * 30 / 1000;
/// How far a silent device may fall behind the clock before silence is written for it (120 ms).
const LAG_FRAMES: i64 = RATE as i64 * 120 / 1000;

pub fn spawn_source(src: Source, device: Option<String>, hub: Arc<Hub>, ctl: Arc<Control>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name(format!("snip-audio-{src:?}"))
        .spawn(move || run_source(src, device, hub, ctl))
        .expect("audio thread")
}

fn run_source(src: Source, device: Option<String>, hub: Arc<Hub>, ctl: Arc<Control>) {
    let _com = ComGuard::mta();
    let mut aligner = Aligner::new(TOL_FRAMES);
    let mut processor = AudioProcessor::new();
    let mut stream: Option<Stream> = None;
    let mut retry_at = 0i64;
    let mut out: Vec<i16> = Vec::with_capacity(RATE as usize);
    let mut zeros: Vec<i16> = vec![0; 4800 * CHANNELS];
    let mut mute_zeros: Vec<i16> = vec![0; 4800 * CHANNELS];
    let t0 = ctl.t0;
    loop {
        let stop_at = ctl.stop_at.load(Ordering::Acquire);
        let now = now_100ns();
        if stream.is_none() && now >= retry_at {
            match open(device.as_deref(), src) {
                Ok(s) => stream = Some(s),
                Err(e) => {
                    log::warn!("{src:?} audio: {e}");
                    retry_at = now + 1_000_000 * 10; // try again in a second (device unplugged, changed…)
                }
            }
        }
        if stop_at != 0 {
            aligner.set_limit(frames_from_100ns(stop_at - t0).max(0) as u64);
        }
        if let Some(s) = &stream {
            let muted = src == Source::Mic && ctl.mic_muted.load(Ordering::Relaxed);
            let r = drain(s, &mut zeros, |pos, data, _silent| {
                let at = frames_from_100ns(pos - t0);
                if muted {
                    if mute_zeros.len() < data.len() {
                        mute_zeros.resize(data.len(), 0);
                    }
                    aligner.push(at, &mute_zeros[..data.len()], &mut out);
                } else {
                    aligner.push(at, data, &mut out);
                }
            });
            if let Err(e) = r {
                log::warn!("{src:?} audio lost ({e}); reconnecting");
                stream = None;
                retry_at = now + 5_000_000;
            }
        }
        let fx = match src {
            Source::System => *ctl.system_fx.lock(),
            Source::Mic => *ctl.mic_fx.lock(),
        };
        // After the stop instant, keep reading for 80 ms more so the last packets (device latency) make it in.
        if stop_at != 0 && now >= stop_at + 800_000 {
            aligner.fill_to(frames_from_100ns(stop_at - t0), &mut out);
            if !out.is_empty() {
                processor.process(&mut out, fx);
                hub.push(src, &out);
            }
            return;
        }
        aligner.fill_to(frames_from_100ns(now - t0) - LAG_FRAMES, &mut out);
        if !out.is_empty() {
            processor.process(&mut out, fx);
            hub.push(src, &out);
            out.clear();
        }
        // 20 ms aligns with AAC's 21.3 ms (1024-sample) frames and halves wakeups/messages (200 ms WASAPI buffer).
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ── live level monitor (only while Settings → Audio is open) ────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct MonitorSource {
    pub enabled: bool,
    pub device: Option<String>,
    pub fx: AudioFx,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonitorConfig {
    pub system: MonitorSource,
    pub mic: MonitorSource,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MonitorLevels {
    pub system: Option<AudioLevel>,
    pub mic: Option<AudioLevel>,
}

struct MonitorChan {
    src: Source,
    stream: Option<Stream>,
    open_dev: Option<Option<String>>,
    retry_at: Instant,
    proc: AudioProcessor,
    buf: Vec<i16>,
    zeros: Vec<i16>,
    /// Held levels with smooth visual falloff between packets.
    raw_db: f32,
    peak_db: f32,
    clipping_until: Option<Instant>,
    gated: bool,
}

impl MonitorChan {
    fn new(src: Source) -> Self {
        Self {
            src,
            stream: None,
            open_dev: None,
            retry_at: Instant::now(),
            proc: AudioProcessor::new(),
            buf: Vec::with_capacity(4800 * CHANNELS),
            zeros: vec![0; 4800 * CHANNELS],
            raw_db: FLOOR_DB,
            peak_db: FLOOR_DB,
            clipping_until: None,
            gated: false,
        }
    }

    fn tick(&mut self, cfg: &MonitorSource, dt_secs: f32) -> Option<AudioLevel> {
        if !cfg.enabled {
            self.stream = None;
            self.open_dev = None;
            self.raw_db = FLOOR_DB;
            self.peak_db = FLOOR_DB;
            self.clipping_until = None;
            self.gated = false;
            return None;
        }
        let now = Instant::now();
        if self.open_dev.as_ref() != Some(&cfg.device) {
            self.stream = None;
            self.open_dev = Some(cfg.device.clone());
            self.retry_at = now;
        }
        if self.stream.is_none() && now >= self.retry_at {
            match open(cfg.device.as_deref(), self.src) {
                Ok(s) => self.stream = Some(s),
                Err(_) => self.retry_at = now + Duration::from_secs(2),
            }
        }
        let mut saw_audio = false;
        let mut blk_raw = FLOOR_DB;
        let mut blk_peak = FLOOR_DB;
        let mut blk_clip = false;
        let mut blk_gated = self.gated;
        if let Some(s) = &self.stream {
            self.buf.clear();
            let r = drain(s, &mut self.zeros, |_pos, data, _silent| {
                self.buf.extend_from_slice(data);
            });
            if r.is_err() {
                self.stream = None;
                self.retry_at = now + Duration::from_millis(500);
            } else if !self.buf.is_empty() {
                saw_audio = true;
                let lvl = self.proc.process(&mut self.buf, cfg.fx);
                blk_raw = lvl.raw_db;
                blk_peak = lvl.peak_db;
                blk_clip = lvl.clipping;
                blk_gated = lvl.gated;
            }
        }
        // Smooth decay (~42 dB/s) so meters fall gracefully during silence or loopback pauses.
        let fall = 42.0 * dt_secs;
        if saw_audio {
            self.raw_db = blk_raw.max((self.raw_db - fall).max(FLOOR_DB));
            self.peak_db = blk_peak.max((self.peak_db - fall).max(FLOOR_DB));
            self.gated = blk_gated;
            if blk_clip {
                self.clipping_until = Some(now + Duration::from_millis(450));
            }
        } else {
            // Feed a silent chunk to advance gate release when loopback pauses.
            let frames = ((RATE as f32 * dt_secs) as usize).clamp(240, 2400);
            self.buf.clear();
            self.buf.resize(frames * CHANNELS, 0);
            let lvl = self.proc.process(&mut self.buf, cfg.fx);
            self.raw_db = (self.raw_db - fall).max(FLOOR_DB);
            self.peak_db = (self.peak_db - fall).max(FLOOR_DB);
            self.gated = lvl.gated;
        }
        let clipping = self.clipping_until.map(|t| now < t).unwrap_or(false);
        Some(AudioLevel {
            raw_db: self.raw_db,
            peak_db: self.peak_db,
            clipping,
            gated: self.gated,
        })
    }
}

/// Lightweight live WASAPI level meter for PC audio and microphone. Runs only while alive; stops on drop.
pub struct AudioMonitor {
    stop: Arc<AtomicBool>,
    cfg: Arc<Mutex<MonitorConfig>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioMonitor {
    pub fn start(initial: MonitorConfig, mut on_levels: impl FnMut(MonitorLevels) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let cfg = Arc::new(Mutex::new(initial));
        let stop_t = stop.clone();
        let cfg_t = cfg.clone();
        let thread = std::thread::Builder::new()
            .name("snip-audio-meter".into())
            .spawn(move || {
                let _com = ComGuard::mta();
                let mut sys = MonitorChan::new(Source::System);
                let mut mic = MonitorChan::new(Source::Mic);
                let mut last_tick = Instant::now();
                let mut last_emit = Instant::now() - Duration::from_millis(100);
                while !stop_t.load(Ordering::Acquire) {
                    let now = Instant::now();
                    let dt = (now - last_tick).as_secs_f32().clamp(0.005, 0.1);
                    last_tick = now;
                    let snapshot = cfg_t.lock().clone();
                    let s_lvl = sys.tick(&snapshot.system, dt);
                    let m_lvl = mic.tick(&snapshot.mic, dt);
                    if now.duration_since(last_emit) >= Duration::from_millis(45) {
                        last_emit = now;
                        on_levels(MonitorLevels { system: s_lvl, mic: m_lvl });
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
            })
            .ok();
        AudioMonitor { stop, cfg, thread }
    }

    pub fn update(&self, next: MonitorConfig) {
        *self.cfg.lock() = next;
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}
