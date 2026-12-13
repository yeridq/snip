//! What instant replay costs the PC while it runs. Sample the PC from outside (CPU, GPU engines, RAM) meanwhile.
//!
//!   cargo run -p snip-record --example replaycost -- session [seconds=15] [fps=240] [bpp=0.19] [replay_s=60] [nomic] [nosys]
//!   cargo run -p snip-record --example replaycost -- dupl [seconds=15] [fps=240] [copy] [hold] [fmts]
//!   cargo run -p snip-record --example replaycost -- pace [seconds=10]
//!
//! `session` runs instant replay the way the app does (primary monitor, native size, bitrate from the quality's
//! bits per pixel, PC audio + mic + mixed track). `dupl` only polls Desktop Duplication (and with `copy` copies
//! each new desktop picture), to tell Windows' own cost of duplication from Snip's. `pace` times the desktop
//! compositor's frames; run it beside one of the others (and beside `gpuload` for a busy GPU).
//!
//! Findings (2026-11-24, RTX 4060, 280 Hz): duplication itself costs most of what capture costs a busy GPU, at 60
//! or 240 polls a second alike, and Windows.Graphics.Capture costs the same. `hold` (release a frame only before
//! the next acquire) delivers just every other desktop picture when polling at a fixed rate: not usable.

use std::time::{Duration, Instant};

use snip_record::*;
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, POINT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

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
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let num = |i: usize, d: f64| args.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(d);
    let secs = num(1, 15.0);
    let fps = num(2, 240.0) as u32;
    match args.first().map(String::as_str) {
        Some("dupl") => dupl_only(secs, fps, flag("copy")),
        Some("pace") => pace_probe(secs),
        _ => session(secs, fps, num(3, 0.19), num(4, 60.0) as u32, !flag("nomic"), !flag("nosys")),
    }
}

unsafe extern "system" fn probe_proc(
    h: windows::Win32::Foundation::HWND,
    m: u32,
    w: windows::Win32::Foundation::WPARAM,
    l: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(h, m, w, l)
}

/// How evenly the desktop compositor gets frames out: a 1 px, nearly transparent window at the top-left corner
/// changes every frame, and each `DwmFlush` returns after the next composition. At 280 Hz an interval is 3.6 ms;
/// a composition that missed its refresh shows up as a doubled interval.
fn pace_probe(secs: f64) {
    use windows::core::w;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("SnipPaceProbe");
        let wc = WNDCLASSW { lpfnWndProc: Some(probe_proc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        let hwnd = match CreateWindowExW(ex, class, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("probe window: {e}");
                return;
            }
        };
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let freq = {
            let mut f = 0i64;
            let _ = windows::Win32::System::Performance::QueryPerformanceFrequency(&mut f);
            f as f64
        };
        let qpc = || {
            let mut c = 0i64;
            let _ = windows::Win32::System::Performance::QueryPerformanceCounter(&mut c);
            c
        };
        let mut intervals: Vec<f64> = Vec::new();
        let t0 = Instant::now();
        let mut last = qpc();
        let mut alpha = 1u8;
        while t0.elapsed().as_secs_f64() < secs {
            alpha = if alpha == 1 { 2 } else { 1 };
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
            let _ = DwmFlush();
            let now = qpc();
            intervals.push((now - last) as f64 * 1000.0 / freq);
            last = now;
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = DispatchMessageW(&msg);
            }
        }
        let _ = DestroyWindow(hwnd);
        if intervals.len() < 10 {
            println!("too few compositions: {}", intervals.len());
            return;
        }
        intervals.remove(0);
        let mut sorted = intervals.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let pct = |p: f64| sorted[((sorted.len() - 1) as f64 * p) as usize];
        let period = pct(0.5);
        let late = intervals.iter().filter(|&&x| x > period * 1.5).count();
        let very_late = intervals.iter().filter(|&&x| x > period * 2.5).count();
        println!(
            "compositions {} ({:.0}/s) median {:.2} ms p99 {:.2} ms max {:.2} ms | missed a refresh {} ({:.2}%), missed 2+ {}",
            intervals.len(),
            intervals.len() as f64 / secs,
            period,
            pct(0.99),
            sorted[sorted.len() - 1],
            late,
            late as f64 * 100.0 / intervals.len() as f64,
            very_late
        );
    }
}

fn session(secs: f64, fps: u32, bpp: f64, replay_s: u32, mic: bool, sys: bool) {
    println!("warm-up: {:?}", warm_up(Codec::H264));
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(monitor, &mut mi) };
    let (w, h) = ((mi.rcMonitor.right - mi.rcMonitor.left) as u32, (mi.rcMonitor.bottom - mi.rcMonitor.top) as u32);
    let out = output_size(w, h, None);
    let bitrate = bitrate_for(out.0, out.1, fps, bpp);
    let dir = std::env::temp_dir().join(format!("snip-replaycost-{}", std::process::id()));
    let cfg = SessionConfig {
        monitor: monitor.0 as isize,
        window: None,
        area: None,
        fps,
        max_height: None,
        bitrate,
        codec: Codec::H264,
        cursor: true,
        system_audio: sys.then(|| AudioInput { device: None, fx: AudioFx::default() }),
        mic: mic.then(|| AudioInput { device: None, fx: AudioFx::default() }),
        mixed_track: true,
        replay: Some(ReplayConfig { seconds: replay_s, dir: dir.clone() }),
        gpu_priority: true,
    };
    let t = Instant::now();
    let s = match Session::start(cfg) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("start failed: {e}");
            std::process::exit(1);
        }
    };
    println!(
        "started in {:?}: {}x{} @{fps} fps, {:.1} Mbps, replay {replay_s} s, tracks {:?}",
        t.elapsed(),
        s.size().0,
        s.size().1,
        bitrate as f64 / 1e6,
        s.tracks()
    );
    let t0 = Instant::now();
    let mut last = (0u64, 0u64);
    let mut sec = 1u64;
    while t0.elapsed().as_secs_f64() < secs {
        let wake = t0 + Duration::from_secs(sec);
        std::thread::sleep(wake.saturating_duration_since(Instant::now()));
        let (f, d) = s.frames();
        println!("t={sec:>3}s frames/s={:>4} dropped/s={:>3} buffered={} ms", f - last.0, d - last.1, s.buffered_ms());
        last = (f, d);
        sec += 1;
    }
    let _ = s.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

fn dupl_only(secs: f64, fps: u32, copy: bool) {
    unsafe {
        let (mut device, mut ctx) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .expect("device");
        let device: ID3D11Device = device.unwrap();
        let ctx: ID3D11DeviceContext = ctx.unwrap();
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let adapter = device.cast::<IDXGIDevice>().unwrap().GetAdapter().unwrap();
        let mut i = 0;
        let output = loop {
            let o = adapter.EnumOutputs(i).expect("the primary monitor is not on this GPU");
            if o.GetDesc().map(|d| d.Monitor == primary).unwrap_or(false) {
                break o;
            }
            i += 1;
        };
        if let Ok(d1) = output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) {
            println!("output: {} bits per colour, colour space {:?}", d1.BitsPerColor, d1.ColorSpace);
        }
        // `fmts`: also take the desktop as it is (16-bit float when Windows composes in HDR / auto colour
        // management, 10-bit) instead of asking Windows to convert every frame to 8-bit BGRA.
        let formats: &[DXGI_FORMAT] = if std::env::args().any(|a| a == "fmts") {
            &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM]
        } else {
            &[DXGI_FORMAT_B8G8R8A8_UNORM]
        };
        let dupl = output.cast::<IDXGIOutput5>().unwrap().DuplicateOutput1(&device, 0, formats).expect("duplication");
        let dd = dupl.GetDesc();
        println!("duplication: mode format {:?}, in system memory {}", dd.ModeDesc.Format, dd.DesktopImageInSystemMemory.as_bool());
        let mut told = false;
        let hold = std::env::args().any(|a| a == "hold");
        let mut held = false;
        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0).unwrap();
        let mut copy_tex: Option<ID3D11Texture2D> = None;
        let period = 10_000_000i64 / fps as i64;
        let t0 = Instant::now();
        let (mut polls, mut new, mut sec) = (0u64, 0u64, 1u64);
        let mut k = 0i64;
        while t0.elapsed().as_secs_f64() < secs {
            k += 1;
            let due = (k * period) as u128 * 100;
            let now = t0.elapsed().as_nanos();
            if due > now {
                let rel = -(((due - now) / 100) as i64);
                if SetWaitableTimer(timer, &rel, 0, None, None, false).is_ok() {
                    let _ = WaitForSingleObject(timer, 1000) == WAIT_OBJECT_0;
                }
            }
            polls += 1;
            // `hold`: keep the frame until just before taking the next one (what Microsoft recommends), instead of
            // handing it back at once.
            if held {
                let _ = dupl.ReleaseFrame();
                held = false;
            }
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match dupl.AcquireNextFrame(0, &mut info, &mut res) {
                Ok(()) => {
                    if !told {
                        if let Some(t) = res.as_ref().and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                            let mut d = D3D11_TEXTURE2D_DESC::default();
                            t.GetDesc(&mut d);
                            println!("desktop picture: {:?} {}x{} bind {:#x} misc {:#x}", d.Format, d.Width, d.Height, d.BindFlags, d.MiscFlags);
                            told = true;
                        }
                    }
                    if info.LastPresentTime != 0 {
                        new += 1;
                        if copy {
                            if let Some(src) = res.as_ref().and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                                if copy_tex.is_none() {
                                    let mut d = D3D11_TEXTURE2D_DESC::default();
                                    src.GetDesc(&mut d);
                                    d.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
                                    d.MiscFlags = 0;
                                    d.CPUAccessFlags = 0;
                                    d.Usage = D3D11_USAGE_DEFAULT;
                                    let mut t = None;
                                    device.CreateTexture2D(&d, None, Some(&mut t)).unwrap();
                                    copy_tex = t;
                                }
                                ctx.CopyResource(copy_tex.as_ref().unwrap(), &src);
                            }
                        }
                    }
                    drop(res);
                    if hold {
                        held = true;
                    } else {
                        let _ = dupl.ReleaseFrame();
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(e) => {
                    eprintln!("duplication lost: {e}");
                    break;
                }
            }
            if t0.elapsed() >= Duration::from_secs(sec) {
                println!("t={sec:>3}s polls/s={polls:>4} new desktop pictures/s={new:>4}");
                polls = 0;
                new = 0;
                sec += 1;
            }
        }
    }
}
