//! A stand-in for a game, to measure what recording costs: keeps the GPU busy with real 3D work (mipmap
//! generation on a big texture, two frames in flight like a game) and changes a tiny, invisible, click-through
//! window every frame so the desktop compositor makes a new frame each time (as with a game on screen).
//! Prints frames per second and frame times once a second, then a summary.
//!
//!   cargo run -p snip-record --example gpuload -- [seconds=30] [target_ms=7] [fixed_load]

use std::time::{Duration, Instant};

use windows::core::{w, Interface};
use windows::Win32::Foundation::{COLORREF, HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

struct Gpu {
    ctx: ID3D11DeviceContext,
    srv: ID3D11ShaderResourceView,
    queries: [ID3D11Query; 2],
}

impl Gpu {
    fn new() -> Gpu {
        unsafe {
            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .expect("device");
            let device: ID3D11Device = device.unwrap();
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 4096,
                Height: 4096,
                MipLevels: 0,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
            };
            let mut tex = None;
            device.CreateTexture2D(&desc, None, Some(&mut tex)).expect("texture");
            let tex = tex.unwrap();
            let mut srv = None;
            device.CreateShaderResourceView(&tex, None, Some(&mut srv)).expect("srv");
            let q = || {
                let mut q = None;
                device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut q)).expect("query");
                q.unwrap()
            };
            Gpu { ctx: ctx.unwrap(), srv: srv.unwrap(), queries: [q(), q()] }
        }
    }

    fn submit(&self, load: u32, slot: usize) {
        unsafe {
            for _ in 0..load {
                self.ctx.GenerateMips(&self.srv);
            }
            self.ctx.End(&self.queries[slot]);
            self.ctx.Flush();
        }
    }

    fn wait(&self, slot: usize) {
        unsafe {
            let q: ID3D11Asynchronous = self.queries[slot].cast().unwrap();
            let mut done = 0u32;
            while self.ctx.GetData(&q, Some(&mut done as *mut u32 as *mut _), 4, 0).is_err() || done == 0 {
                std::thread::yield_now();
            }
        }
    }
}

fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = DispatchMessageW(&msg);
        }
    }
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let secs: f64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(30.0);
    let target_ms: f64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(7.0);

    let hwnd = unsafe {
        let module = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: module.into(), lpszClassName: w!("SnipGpuLoad"), ..Default::default() };
        RegisterClassW(&wc);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let h = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            w!("SnipGpuLoad"),
            w!(""),
            WS_POPUP,
            sw - 8,
            sh - 8,
            8,
            8,
            None,
            None,
            Some(module.into()),
            None,
        )
        .expect("window");
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 1, LWA_ALPHA);
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        h
    };

    let gpu = Gpu::new();
    // Calibrate the work per frame to about `target_ms` of GPU time (or take a fixed amount: comparable runs).
    let fixed: Option<u32> = args.get(2).and_then(|s| s.parse().ok());
    let mut load = fixed.unwrap_or(4);
    for _ in 0..if fixed.is_some() { 0 } else { 6 } {
        let t = Instant::now();
        for i in 0..20 {
            gpu.submit(load, i % 2);
            gpu.wait(i % 2);
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0 / 20.0;
        load = ((load as f64 * target_ms / ms.max(0.05)).round() as u32).clamp(1, 400);
    }
    println!("load {load} mip generations per frame (~{target_ms} ms of GPU time)");

    let start = Instant::now();
    let unix_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    println!("start_ms={unix_ms}");
    let mut second = Vec::new();
    let mut all = Vec::new();
    let mut last = Instant::now();
    let mut next_report = 1.0;
    let mut i = 0usize;
    let mut alpha = 1u8;
    gpu.submit(load, 0);
    while start.elapsed().as_secs_f64() < secs {
        i += 1;
        gpu.submit(load, i % 2);
        gpu.wait((i + 1) % 2); // the frame before: two in flight
        alpha = if alpha == 1 { 2 } else { 1 };
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
        pump();
        let now = Instant::now();
        let ft = (now - last).as_secs_f64() * 1000.0;
        last = now;
        second.push(ft);
        let t = start.elapsed().as_secs_f64();
        all.push((t, ft));
        if t >= next_report {
            let n = second.len();
            let p50 = pct(&mut second, 0.5);
            let p99 = pct(&mut second, 0.99);
            let max = second.last().copied().unwrap_or(0.0);
            println!("t={:>4.0} fps={n:>4} p50={p50:.2} p99={p99:.2} max={max:.2}", next_report);
            second.clear();
            next_report += 1.0;
        }
    }
    gpu.wait(i % 2);
    std::thread::sleep(Duration::from_millis(10));
    let mut fts: Vec<f64> = all.iter().map(|x| x.1).collect();
    println!(
        "summary frames={} fps={:.1} p50={:.2} p99={:.2}",
        all.len(),
        all.len() as f64 / secs,
        pct(&mut fts.clone(), 0.5),
        pct(&mut fts, 0.99)
    );
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}
