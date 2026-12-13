//! Monitors, the frozen screen picture the overlay works on, and the windows Window mode can pick.

use windows::core::{s, w, BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let l = self.x.max(o.x);
        let t = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        (r > l && b > t).then(|| Rect { x: l, y: t, w: r - l, h: b - t })
    }
    pub fn from_win(r: RECT) -> Rect {
        Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }
    pub fn area(&self) -> i64 {
        self.w as i64 * self.h as i64
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    pub handle: isize,
    pub rect: Rect,
    pub work: Rect,
    /// DPI scale (1.0 = 96 DPI).
    pub scale: f32,
    pub primary: bool,
    /// Stable Windows GDI device name (e.g. `\\.\DISPLAY1`), UTF-16 null-terminated.
    pub device: [u16; 32],
}

impl Monitor {
    pub fn device_name(&self) -> String {
        let n = self.device.iter().position(|&c| c == 0).unwrap_or(self.device.len());
        String::from_utf16_lossy(&self.device[..n])
    }
}

unsafe extern "system" fn monitor_cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    let list = &mut *(data.0 as *mut Vec<Monitor>);
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        list.push(Monitor {
            handle: h.0 as isize,
            rect: Rect::from_win(mi.monitorInfo.rcMonitor),
            work: Rect::from_win(mi.monitorInfo.rcWork),
            scale: dx as f32 / 96.0,
            primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            device: mi.szDevice,
        });
    }
    true.into()
}

pub fn monitors() -> Vec<Monitor> {
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(monitor_cb), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// The monitor under the mouse (or the primary one).
pub fn monitor_at_cursor() -> Option<Monitor> {
    let (x, y) = cursor();
    let all = monitors();
    all.iter().find(|m| m.rect.contains(x, y)).copied().or_else(|| all.iter().find(|m| m.primary).copied())
}

/// The app in front when it fills its whole monitor: a game, a video or a presentation in fullscreen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fullscreen {
    pub hwnd: isize,
    pub monitor: isize,
    /// Old-style exclusive fullscreen Direct3D.
    pub exclusive: bool,
}

/// A window that covers its monitor completely (a maximized window stops at the taskbar, a fullscreen one doesn't).
pub fn covers(win: Rect, mon: Rect) -> bool {
    win.x <= mon.x && win.y <= mon.y && win.right() >= mon.right() && win.bottom() >= mon.bottom()
}

/// Is a fullscreen app in front? Not for the desktop, the taskbar, Start, Snip itself or ordinary windows (a
/// window with a title bar is never "fullscreen", even maximized with an auto-hiding taskbar). Cheap: a few
/// window queries.
pub fn fullscreen_app() -> Option<Fullscreen> {
    use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
    unsafe {
        let exclusive = SHQueryUserNotificationState().map(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN).unwrap_or(false);
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return None;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls).max(0) as usize;
        let class = String::from_utf16_lossy(&cls[..n.min(cls.len())]);
        const SHELL: [&str; 9] = [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "Windows.UI.Core.CoreWindow",
            "XamlExplorerHostIslandWindow",
            "TopLevelWindowForOverflowXamlIsland",
            "ForegroundStaging",
            "MultitaskingViewFrame",
        ];
        if SHELL.contains(&class.as_str()) {
            return None;
        }
        if IsIconic(fg).as_bool() || !IsWindowVisible(fg).as_bool() {
            return None;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONULL);
        if mon.is_invalid() {
            return None;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return None;
        }
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        let captioned = style & WS_CAPTION.0 == WS_CAPTION.0;
        if exclusive || (!captioned && covers(Rect::from_win(r), Rect::from_win(mi.rcMonitor))) {
            return Some(Fullscreen { hwnd: fg.0 as isize, monitor: mon.0 as isize, exclusive });
        }
        None
    }
}

/// Fast per-frame check against the window which armed game replay.
pub fn still_fullscreen(f: Fullscreen) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0 as isize != f.hwnd || !window_ready(f.hwnd) {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONULL);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut rect = RECT::default();
        mon.0 as isize == f.monitor && GetMonitorInfoW(mon, &mut mi).as_bool()
            && GetWindowRect(fg, &mut rect).is_ok()
            && covers(Rect::from_win(rect), Rect::from_win(mi.rcMonitor))
    }
}

pub fn virtual_screen() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// The whole desktop (all monitors) as top-down BGRA, captured at one instant.
pub struct Frozen {
    pub origin: (i32, i32),
    pub w: i32,
    pub h: i32,
    pub bgra: Vec<u8>,
}

pub fn grab_screen() -> Result<Frozen, String> {
    let vs = virtual_screen();
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: vs.w,
                biHeight: -vs.h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(e) => {
                let _ = DeleteDC(dc);
                ReleaseDC(None, screen);
                return Err(format!("screen bitmap: {e}"));
            }
        };
        let old = SelectObject(dc, bmp.into());
        let ok = BitBlt(dc, 0, 0, vs.w, vs.h, Some(screen), vs.x, vs.y, SRCCOPY | CAPTUREBLT).is_ok();
        let _ = GdiFlush();
        let len = (vs.w * vs.h * 4) as usize;
        let mut bgra = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        if !ok {
            return Err("could not read the screen".into());
        }
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(Frozen { origin: (vs.x, vs.y), w: vs.w, h: vs.h, bgra })
    }
}

impl Frozen {
    /// Pixels of a rectangle given in screen coordinates (clipped to the picture).
    pub fn crop(&self, r: Rect) -> Option<(Vec<u8>, u32, u32)> {
        let local = Rect { x: r.x - self.origin.0, y: r.y - self.origin.1, w: r.w, h: r.h };
        let c = local.intersect(&Rect { x: 0, y: 0, w: self.w, h: self.h })?;
        let mut out = Vec::with_capacity((c.w * c.h * 4) as usize);
        for y in c.y..c.bottom() {
            let start = ((y * self.w + c.x) * 4) as usize;
            out.extend_from_slice(&self.bgra[start..start + (c.w * 4) as usize]);
        }
        Some((out, c.w as u32, c.h as u32))
    }
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub rect: Rect,
}

struct EnumCtx {
    out: Vec<WindowInfo>,
    skip: Vec<isize>,
}

unsafe extern "system" fn window_cb(hwnd: HWND, data: LPARAM) -> BOOL {
    let ctx = &mut *(data.0 as *mut EnumCtx);
    if ctx.skip.contains(&(hwnd.0 as isize)) || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return true.into();
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4).is_ok() && cloaked != 0 {
        return true.into();
    }
    let mut class = [0u16; 64];
    let n = GetClassNameW(hwnd, &mut class) as usize;
    let class = String::from_utf16_lossy(&class[..n]);
    if class == "Progman" || class == "WorkerW" {
        return true.into();
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_LAYERED.0 != 0 {
        return true.into(); // click-through overlays
    }
    let mut r = RECT::default();
    let got = DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32)
        .is_ok()
        || GetWindowRect(hwnd, &mut r).is_ok();
    let rect = Rect::from_win(r);
    if got && rect.w >= 24 && rect.h >= 24 {
        ctx.out.push(WindowInfo { hwnd: hwnd.0 as isize, rect });
    }
    true.into()
}

/// Visible top-level windows, front to back.
pub fn windows(skip: &[isize]) -> Vec<WindowInfo> {
    let mut ctx = EnumCtx { out: Vec::new(), skip: skip.to_vec() };
    unsafe {
        let _ = EnumWindows(Some(window_cb), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.out
}

/// An application window that can be picked as a clip/replay target.
#[derive(Clone, Debug)]
pub struct CapturableWindow {
    pub hwnd: isize,
    pub title: String,
    /// Executable file name (e.g. `RobloxPlayerBeta.exe`).
    pub process: String,
    /// Full executable path (used for icon extraction).
    pub exe_path: Option<String>,
    /// Friendly application label (e.g. `Roblox`, `Microsoft Edge`).
    pub app_name: String,
    pub rect: Rect,
    pub minimized: bool,
    pub fullscreen: bool,
}

fn process_image_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Human-friendly display name for an executable stem / title.
pub fn friendly_app_name(process: &str, title: &str) -> String {
    let stem = process.strip_suffix(".exe").or_else(|| process.strip_suffix(".EXE")).unwrap_or(process);
    match stem.to_ascii_lowercase().as_str() {
        "robloxplayerbeta" | "robloxstudiobeta" => return "Roblox".into(),
        "msedge" => return "Microsoft Edge".into(),
        "chrome" => return "Google Chrome".into(),
        "firefox" => return "Firefox".into(),
        "brave" => return "Brave".into(),
        "opera" | "opera_gx" => return "Opera".into(),
        "discord" => return "Discord".into(),
        "discordptb" => return "Discord PTB".into(),
        "discordcanary" => return "Discord Canary".into(),
        "code" => return "VS Code".into(),
        "cursor" => return "Cursor".into(),
        "windowsterminal" => return "Terminal".into(),
        "explorer" => return "File Explorer".into(),
        "obs64" => return "OBS Studio".into(),
        "spotify" => return "Spotify".into(),
        "steam" | "steamwebhelper" => return "Steam".into(),
        "valorant-win64-shipping" => return "VALORANT".into(),
        "cs2" => return "Counter-Strike 2".into(),
        "fortniteclient-win64-shipping" => return "Fortnite".into(),
        "javaw" if title.to_ascii_lowercase().contains("minecraft") => return "Minecraft".into(),
        _ => {}
    }
    if !stem.is_empty() {
        let mut chars = stem.chars();
        if let Some(first) = chars.next() {
            return format!("{}{}", first.to_uppercase(), chars.as_str());
        }
    }
    title.to_string()
}

struct CapEnumCtx {
    out: Vec<CapturableWindow>,
    self_pid: u32,
    monitors: Vec<Monitor>,
}

const SKIP_CLASSES: [&str; 12] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "ForegroundStaging",
    "MultitaskingViewFrame",
    "SnipOverlay",
    "SnipPopup",
    "SnipMessages",
];

unsafe extern "system" fn cap_window_cb(hwnd: HWND, data: LPARAM) -> BOOL {
    let ctx = &mut *(data.0 as *mut CapEnumCtx);
    if !IsWindowVisible(hwnd).as_bool() {
        return true.into();
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == ctx.self_pid {
        return true.into();
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4).is_ok() && cloaked != 0 {
        return true.into();
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    let is_app = ex & WS_EX_APPWINDOW.0 != 0;
    if (ex & WS_EX_TOOLWINDOW.0 != 0) && !is_app {
        return true.into();
    }
    if (ex & WS_EX_TRANSPARENT.0 != 0) && (ex & WS_EX_LAYERED.0 != 0) {
        return true.into();
    }
    if !is_app && GetWindow(hwnd, GW_OWNER).map(|o| !o.0.is_null()).unwrap_or(false) {
        return true.into();
    }
    let mut cls = [0u16; 64];
    let cn = GetClassNameW(hwnd, &mut cls).max(0) as usize;
    let class = String::from_utf16_lossy(&cls[..cn.min(cls.len())]);
    if SKIP_CLASSES.contains(&class.as_str()) {
        return true.into();
    }
    let mut tbuf = [0u16; 256];
    let tn = GetWindowTextW(hwnd, &mut tbuf).max(0) as usize;
    let title = String::from_utf16_lossy(&tbuf[..tn.min(tbuf.len())]).trim().to_string();
    if title.is_empty() {
        return true.into();
    }
    let minimized = IsIconic(hwnd).as_bool();
    let rect = if minimized {
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if GetWindowPlacement(hwnd, &mut wp).is_ok() {
            Rect::from_win(wp.rcNormalPosition)
        } else {
            Rect::default()
        }
    } else {
        let mut r = RECT::default();
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32)
            .is_err()
        {
            let _ = GetWindowRect(hwnd, &mut r);
        }
        Rect::from_win(r)
    };
    if rect.w < 120 || rect.h < 80 {
        return true.into();
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    let captioned = style & WS_CAPTION.0 == WS_CAPTION.0;
    let fullscreen = !minimized && !captioned && ctx.monitors.iter().any(|m| covers(rect, m.rect));
    let exe_path = process_image_path(pid);
    let process = exe_path
        .as_deref()
        .and_then(|p| std::path::Path::new(p).file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let app_name = friendly_app_name(&process, &title);
    ctx.out.push(CapturableWindow { hwnd: hwnd.0 as isize, title, process, exe_path, app_name, rect, minimized, fullscreen });
    true.into()
}

/// All visible top-level app windows (visible windows first in z-order, minimized windows after).
pub fn capturable_windows() -> Vec<CapturableWindow> {
    let mut ctx = CapEnumCtx { out: Vec::new(), self_pid: std::process::id(), monitors: monitors() };
    unsafe {
        let _ = EnumWindows(Some(cap_window_cb), LPARAM(&mut ctx as *mut _ as isize));
    }
    // Keep z-order within each group, placing active non-minimized windows ahead of minimized ones.
    ctx.out.sort_by_key(|w| w.minimized);
    ctx.out
}

/// A pin belongs to one window. Neither title nor process alone identifies it.
pub fn resolve_window(hwnd: isize, process: &str, _title: &str) -> Option<CapturableWindow> {
    if !window_ready(hwnd) {
        return None;
    }
    match_pin(capturable_windows(), hwnd, process)
}

fn match_pin(windows: Vec<CapturableWindow>, hwnd: isize, process: &str) -> Option<CapturableWindow> {
    windows.into_iter().find(|w| {
        w.hwnd == hwnd && !w.minimized && (process.is_empty() || w.process.eq_ignore_ascii_case(process))
    })
}

/// True if `hwnd` is still an open, visible, non-minimized window.
pub fn window_ready(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let h = HWND(hwnd as *mut _);
    unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }
}

/// Encodes a monitor thumbnail (RGB PNG) cropped from a `Frozen` screen capture.
pub fn monitor_thumbnail(screen: &Frozen, mon: &Monitor, max_w: u32, max_h: u32) -> Option<Vec<u8>> {
    let (bgra, w, h) = screen.crop(mon.rect)?;
    let thumb = crate::image::thumbnail(&bgra, w, h, max_w, max_h);
    crate::image::encode_png(&thumb.bgra, thumb.width, thumb.height, false).ok()
}

type PrintWindowFn = unsafe extern "system" fn(HWND, HDC, u32) -> BOOL;

fn print_window_fn() -> Option<PrintWindowFn> {
    static FN: std::sync::OnceLock<Option<PrintWindowFn>> = std::sync::OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let lib = LoadLibraryW(w!("user32.dll")).ok()?;
        let p = GetProcAddress(lib, s!("PrintWindow"))?;
        Some(std::mem::transmute(p))
    })
}

/// Captures a small PNG preview of a single window (`PrintWindow(PW_RENDERFULLCONTENT)`, falling back to a screen
/// crop if a hardware-accelerated game returns a blank PrintWindow surface).
pub fn window_thumbnail(hwnd: isize, fallback: Option<&Frozen>, rect: Rect, max_w: u32, max_h: u32) -> Option<Vec<u8>> {
    let h = HWND(hwnd as *mut _);
    unsafe {
        if !IsWindow(Some(h)).as_bool() || IsIconic(h).as_bool() {
            return None;
        }
    }
    let mut win_bgra: Option<(Vec<u8>, u32, u32)> = None;
    if let Some(print_window) = print_window_fn() {
        let mut r = RECT::default();
        if unsafe { GetWindowRect(h, &mut r) }.is_ok() {
            let w = (r.right - r.left).clamp(0, 7680) as i32;
            let hh = (r.bottom - r.top).clamp(0, 4320) as i32;
            if w >= 32 && hh >= 32 {
                unsafe {
                    let screen = GetDC(None);
                    let dc = CreateCompatibleDC(Some(screen));
                    let bi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: w,
                            biHeight: -hh,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let mut bits = std::ptr::null_mut();
                    if let Ok(bmp) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                        let old = SelectObject(dc, bmp.into());
                        // PW_RENDERFULLCONTENT (2) captures DirectComposition / Chromium / D3D11 windows cleanly.
                        let ok = print_window(h, dc, 2).as_bool();
                        let _ = GdiFlush();
                        if ok && !bits.is_null() {
                            let len = (w as usize) * (hh as usize) * 4;
                            let slice = std::slice::from_raw_parts(bits as *const u8, len);
                            // Check a quick 64-point grid to confirm PrintWindow wasn't all-black.
                            let step = (len / 4 / 64).max(1);
                            let non_black = (0..len / 4)
                                .step_by(step)
                                .any(|i| (slice[i * 4] | slice[i * 4 + 1] | slice[i * 4 + 2]) != 0);
                            if non_black {
                                let mut px = slice.to_vec();
                                for p in px.chunks_exact_mut(4) {
                                    p[3] = 255;
                                }
                                win_bgra = Some((px, w as u32, hh as u32));
                            }
                        }
                        SelectObject(dc, old);
                        let _ = DeleteObject(bmp.into());
                    }
                    let _ = DeleteDC(dc);
                    ReleaseDC(None, screen);
                }
            }
        }
    }
    let (bgra, w, h) = win_bgra.or_else(|| fallback.and_then(|f| f.crop(rect)))?;
    let thumb = crate::image::thumbnail(&bgra, w, h, max_w, max_h);
    crate::image::encode_png(&thumb.bgra, thumb.width, thumb.height, false).ok()
}

/// Extracts a 32×32 RGBA PNG icon for a window (falls back to the executable's primary icon).
pub fn window_icon_png(hwnd: isize, exe_path: Option<&str>) -> Option<Vec<u8>> {
    let h = HWND(hwnd as *mut _);
    let mut owned = false;
    let icon = unsafe {
        let mut res = 0usize;
        let try_msg = |kind: usize, out: &mut usize| -> Option<HICON> {
            *out = 0;
            if SendMessageTimeoutW(h, WM_GETICON, WPARAM(kind), LPARAM(0), SMTO_ABORTIFHUNG, 40, Some(out)).0 != 0
                && *out != 0
            {
                Some(HICON(*out as *mut _))
            } else {
                None
            }
        };
        try_msg(ICON_BIG as usize, &mut res)
            .or_else(|| try_msg(ICON_SMALL2 as usize, &mut res))
            .or_else(|| {
                let p = GetClassLongPtrW(h, GCLP_HICON);
                (p != 0).then(|| HICON(p as *mut _))
            })
            .or_else(|| {
                let p = GetClassLongPtrW(h, GCLP_HICONSM);
                (p != 0).then(|| HICON(p as *mut _))
            })
            .or_else(|| {
                let path = exe_path?;
                let wpath: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
                let mut large = HICON::default();
                let n = ExtractIconExW(windows::core::PCWSTR(wpath.as_ptr()), 0, Some(&mut large), None, 1);
                if n > 0 && !large.0.is_null() {
                    owned = true;
                    Some(large)
                } else {
                    None
                }
            })?
    };

    const SZ: i32 = 32;
    let png = unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SZ,
                biHeight: -SZ,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let mut out = None;
        if let Ok(bmp) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bmp.into());
            let len = (SZ * SZ * 4) as usize;
            if !bits.is_null() {
                std::ptr::write_bytes(bits as *mut u8, 0, len);
                if DrawIconEx(dc, 0, 0, icon, SZ, SZ, 0, None, DI_NORMAL).is_ok() {
                    let _ = GdiFlush();
                    let mut bgra = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
                    let any_alpha = bgra.chunks_exact(4).any(|p| p[3] != 0);
                    if !any_alpha {
                        for p in bgra.chunks_exact_mut(4) {
                            if (p[0] | p[1] | p[2]) != 0 {
                                p[3] = 255;
                            }
                        }
                    }
                    out = crate::image::encode_png(&bgra, SZ as u32, SZ as u32, true).ok();
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        if owned {
            let _ = DestroyIcon(icon);
        }
        out
    };
    png
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_never_substitute_a_sibling_window() {
        let make = |hwnd, minimized| CapturableWindow {
            hwnd, minimized, title: "Same title".into(), process: "Editor.exe".into(), exe_path: None,
            app_name: "Editor".into(), rect: Rect { x: 0, y: 0, w: 100, h: 50 }, fullscreen: false,
        };
        assert!(match_pin(vec![make(2, false)], 1, "Editor.exe").is_none());
        assert!(match_pin(vec![make(1, true), make(2, false)], 1, "Editor.exe").is_none());
        assert!(match_pin(vec![make(1, false)], 1, "Other.exe").is_none());
        assert_eq!(match_pin(vec![make(2, false), make(1, false)], 1, "editor.exe").unwrap().hwnd, 1);
    }

    #[test]
    fn rect_math() {
        let a = Rect { x: 0, y: 0, w: 100, h: 50 };
        let b = Rect { x: 80, y: 40, w: 50, h: 50 };
        assert_eq!(a.intersect(&b), Some(Rect { x: 80, y: 40, w: 20, h: 10 }));
        assert!(a.intersect(&Rect { x: 100, y: 0, w: 5, h: 5 }).is_none());
        assert!(a.contains(99, 49) && !a.contains(100, 49));
    }

    #[test]
    fn crop_clips_to_the_picture() {
        let f = Frozen { origin: (-10, 0), w: 4, h: 2, bgra: (0..32).collect() };
        let (px, w, h) = f.crop(Rect { x: -12, y: 1, w: 3, h: 5 }).unwrap();
        assert_eq!((w, h), (1, 1));
        assert_eq!(px, vec![16, 17, 18, 19]);
    }

    #[test]
    fn friendly_app_names_and_monitor_device_names() {
        assert_eq!(friendly_app_name("RobloxPlayerBeta.exe", "Roblox"), "Roblox");
        assert_eq!(friendly_app_name("msedge.exe", "Tab - Edge"), "Microsoft Edge");
        assert_eq!(friendly_app_name("javaw.exe", "Minecraft 1.21"), "Minecraft");
        assert_eq!(friendly_app_name("notepad.exe", "notes.txt"), "Notepad");
        let mons = monitors();
        assert!(!mons.is_empty());
        assert!(mons.iter().all(|m| !m.device_name().is_empty()));
    }
}
