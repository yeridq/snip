//! Headless recorder check: records the primary monitor and prints what was written.
//!
//!   cargo run -p snip-record --example rectest -- [seconds=5] [fps=60] [h264|hevc] [maxh] [x,y,w,h] [nomic] [nosys] [nomix] [noboost] [nocursor]
//!
//! With `replay`: runs instant replay for `seconds`, records a file in the middle of it, then saves a clip.
//! `SNIP_CAPTURE=wgc` uses Windows.Graphics.Capture instead of Desktop Duplication; `SNIP_TRACE=1` prints timings.

use std::time::{Duration, Instant};

use snip_record::*;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};

struct StderrLog;
impl log::Log for StderrLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("[{} {}] {}", r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}

fn main() {
    let _ = log::set_logger(&StderrLog);
    log::set_max_level(log::LevelFilter::Info);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let secs: f64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(5.0);
    let fps: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    let codec = if flag("hevc") { Codec::Hevc } else { Codec::H264 };
    let max_height = args.iter().skip(2).find_map(|a| a.parse::<u32>().ok().filter(|&v| v >= 144));
    let area = args.iter().find_map(|a| {
        let v: Vec<i64> = a.split(',').filter_map(|p| p.parse().ok()).collect();
        (v.len() == 4).then(|| Area { x: v[0] as i32, y: v[1] as i32, width: v[2] as u32, height: v[3] as u32 })
    });
    let replay = flag("replay");

    let t = Instant::now();
    println!("warm-up: {:?} in {:?}", warm_up(codec), t.elapsed());

    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let out = std::env::current_dir().unwrap().join(".rec-test");
    let cfg = SessionConfig {
        monitor: monitor.0 as isize,
        window: None,
        area,
        fps,
        max_height,
        bitrate: bitrate_for(1920, 1080, fps, 0.13),
        codec,
        cursor: !flag("nocursor"),
        system_audio: (!flag("nosys")).then(|| AudioInput { device: None, fx: AudioFx::default() }),
        mic: (!flag("nomic")).then(|| AudioInput { device: None, fx: AudioFx::default() }),
        mixed_track: !flag("nomix"),
        replay: replay.then(|| ReplayConfig { seconds: 10, dir: out.join("replay") }),
        gpu_priority: !flag("noboost"),
    };
    let t = Instant::now();
    let s = match Session::start(cfg) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("start failed: {e}");
            std::process::exit(1);
        }
    };
    println!("started in {:?}: encoder={} size={:?} tracks={:?}", t.elapsed(), s.encoder(), s.size(), s.tracks());
    let name = |what: &str| out.join(format!("{what}-{fps}fps-{}.mp4", if codec == Codec::Hevc { "hevc" } else { "h264" }));

    if !replay {
        s.start_recording(name("rec")).unwrap();
        std::thread::sleep(Duration::from_secs_f64(secs));
        let t = Instant::now();
        match s.stop() {
            Ok(Some(r)) => print_rec("stopped", t, &r),
            Ok(None) => println!("stopped, no file"),
            Err(e) => {
                eprintln!("stop failed: {e}");
                std::process::exit(2);
            }
        }
        return;
    }

    // Instant replay: let the buffer fill, record 4 s in the middle, save a clip at the end.
    let third = Duration::from_secs_f64(secs / 3.0);
    std::thread::sleep(third);
    println!("buffered after {:?}: {} ms", third, s.buffered_ms());
    s.start_recording(name("shared")).unwrap();
    std::thread::sleep(Duration::from_secs(4));
    let t = Instant::now();
    match s.stop_recording() {
        Ok(r) => print_rec("recording stopped", t, &r),
        Err(e) => eprintln!("stop_recording failed: {e}"),
    }
    std::thread::sleep(third);
    println!("buffered: {} ms", s.buffered_ms());
    let t = Instant::now();
    match s.save_clip(10, name("clip")) {
        Ok(c) => println!(
            "clip in {:?}: {} ms, {} frames, {} bytes, poster={:?} -> {}",
            t.elapsed(),
            c.duration_ms,
            c.frames,
            c.bytes,
            c.poster.as_ref().map(|p| (p.width, p.height)),
            c.path.display()
        ),
        Err(e) => eprintln!("clip failed: {e}"),
    }
    let (frames, dropped) = s.frames();
    println!("session: {frames} frames, {dropped} dropped");
    let _ = s.stop();
}

fn print_rec(what: &str, t: Instant, r: &RecordResult) {
    println!(
        "{what} in {:?}: {} ms, {}x{} @{} fps, frames={} dropped={} bytes={} tracks={:?} poster={:?}",
        t.elapsed(),
        r.duration_ms,
        r.width,
        r.height,
        r.fps,
        r.frames,
        r.dropped,
        r.bytes,
        r.audio_tracks,
        r.poster.as_ref().map(|p| (p.width, p.height))
    );
    println!("file: {}", r.path.display());
}
