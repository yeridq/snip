//! The capture overlay: the frozen screen, dimmed, with Snipping Tool's modes (Rectangle, Window, Full screen,
//! Freeform) and its Snip / Record switch, drawn in the Studio site's style.

use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Interface;

use crate::gfx::*;
use crate::hook;
use crate::screen::{self, Frozen, Monitor, Rect, WindowInfo};
use crate::{SnipRequest, CLASS_OVERLAY};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Rect,
    Window,
    Full,
    Free,
}

pub enum Outcome {
    Cancelled { record: bool },
    Image { bgra: Vec<u8>, w: u32, h: u32, poly: Option<Vec<(f32, f32)>>, copy: bool, monitor: isize },
    Record { monitor: isize, x: i32, y: i32, w: u32, h: u32 },
}

pub enum Started {
    Open(Overlay),
    Done(Outcome),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn {
    Mode(Mode),
    Snip,
    Record,
    Close,
}

#[derive(Clone)]
pub enum Cut {
    None,
    Rect(D2D_RECT_F),
    Poly(Vec<(f32, f32)>, bool),
}

pub struct Overlay {
    pub hwnd: HWND,
    pub record: bool,
    copy: bool,
    mode: Mode,
    shot: Frozen,
    vs: Rect,
    monitors: Vec<Monitor>,
    windows: Vec<WindowInfo>,
    bar_mon: usize,
    rt: Option<ID2D1HwndRenderTarget>,
    bmp: Option<ID2D1Bitmap>,
    drag: Option<(f32, f32)>,
    cur: (f32, f32),
    path: Vec<(f32, f32)>,
    hover: Option<Btn>,
    press: Option<Btn>,
    opened: Instant,
}

const FADE_MS: f32 = 140.0;
const TIMER_ANIM: usize = 1;

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn monitor_index(monitors: &[Monitor], x: i32, y: i32) -> usize {
    monitors
        .iter()
        .position(|m| m.rect.contains(x, y))
        .or_else(|| monitors.iter().position(|m| m.primary))
        .unwrap_or(0)
}

unsafe fn force_foreground(hwnd: HWND) {
    let fg = GetForegroundWindow();
    let fg_thread = GetWindowThreadProcessId(fg, None);
    let me = GetCurrentThreadId();
    let attach = fg_thread != 0 && fg_thread != me;
    if attach {
        let _ = AttachThreadInput(me, fg_thread, true);
    }
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(Some(hwnd));
    if attach {
        let _ = AttachThreadInput(me, fg_thread, false);
    }
}

pub fn start(_kit: &Kit, req: SnipRequest, skip: &[isize]) -> Result<Started, String> {
    let monitors = screen::monitors();
    if monitors.is_empty() {
        return Err("no monitor found".into());
    }
    let (cx, cy) = screen::cursor();
    let here = monitor_index(&monitors, cx, cy);
    if req.mode == Mode::Full {
        let m = monitors[here];
        if req.record {
            return Ok(Started::Done(Outcome::Record { monitor: m.handle, x: 0, y: 0, w: m.rect.w as u32, h: m.rect.h as u32 }));
        }
        let shot = screen::grab_screen()?;
        let (bgra, w, h) = shot.crop(m.rect).ok_or("the monitor is outside the screen")?;
        return Ok(Started::Done(Outcome::Image { bgra, w, h, poly: None, copy: req.copy, monitor: m.handle }));
    }
    let shot = screen::grab_screen()?;
    let vs = screen::virtual_screen();
    let windows = screen::windows(skip);
    let hwnd = unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS_OVERLAY,
            w!("Snip"),
            WS_POPUP,
            vs.x,
            vs.y,
            vs.w,
            vs.h,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(|e| format!("overlay window: {e}"))?
    };
    let o = Overlay {
        hwnd,
        record: req.record,
        copy: req.copy,
        mode: req.mode,
        shot,
        vs,
        monitors,
        windows,
        bar_mon: here,
        rt: None,
        bmp: None,
        drag: None,
        cur: ((cx - vs.x) as f32, (cy - vs.y) as f32),
        path: Vec::new(),
        hover: None,
        press: None,
        opened: Instant::now(),
    };
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        force_foreground(hwnd);
        SetTimer(Some(hwnd), TIMER_ANIM, 8, None);
    }
    hook::set_escape_target(Some(hwnd.0 as isize));
    Ok(Started::Open(o))
}

/// The toolbar's pill and buttons, centred at the top of `area` (client coordinates).
pub fn toolbar(area: D2D_RECT_F, s: f32, slide: f32) -> (D2D_RECT_F, Vec<(Btn, D2D_RECT_F)>, Vec<f32>) {
    let (bw, gap, pad, sep) = (40.0 * s, 4.0 * s, 6.0 * s, 17.0 * s);
    let width = pad * 2.0 + bw * 7.0 + gap * 4.0 + sep * 2.0;
    let h = 52.0 * s;
    let x0 = ((area.left + area.right) / 2.0 - width / 2.0).round();
    let y0 = (area.top + 20.0 * s + slide).round();
    let pill = rect(x0, y0, width, h);
    let by = y0 + (h - bw) / 2.0;
    let mut x = x0 + pad;
    let mut btns = Vec::new();
    let mut seps = Vec::new();
    for (i, m) in [Mode::Rect, Mode::Window, Mode::Full, Mode::Free].into_iter().enumerate() {
        if i > 0 {
            x += gap;
        }
        btns.push((Btn::Mode(m), rect(x, by, bw, bw)));
        x += bw;
    }
    seps.push(x + sep / 2.0);
    x += sep;
    btns.push((Btn::Snip, rect(x, by, bw, bw)));
    x += bw + gap;
    btns.push((Btn::Record, rect(x, by, bw, bw)));
    x += bw;
    seps.push(x + sep / 2.0);
    x += sep;
    btns.push((Btn::Close, rect(x, by, bw, bw)));
    (pill, btns, seps)
}

pub struct Scene<'a> {
    pub w: f32,
    pub h: f32,
    pub bmp: Option<&'a ID2D1Bitmap>,
    pub bar_area: D2D_RECT_F,
    pub scale: f32,
    pub mode: Mode,
    pub record: bool,
    pub cut: Cut,
    pub label: Option<String>,
    pub hover: Option<Btn>,
    pub press: Option<Btn>,
    pub t: f32,
    pub hint: bool,
}

fn hint_text(mode: Mode, record: bool) -> &'static str {
    match (mode, record) {
        (Mode::Rect, false) => "Drag to snip an area",
        (Mode::Rect, true) => "Drag over the area to record",
        (Mode::Window, false) => "Click a window to snip it",
        (Mode::Window, true) => "Click a window to record its area",
        (Mode::Full, false) => "Click to snip the whole screen",
        (Mode::Full, true) => "Click to record the whole screen",
        (Mode::Free, false) => "Draw around what you want to snip",
        (Mode::Free, true) => "Drag over the area to record",
    }
}

fn icon_for(b: Btn) -> &'static str {
    match b {
        Btn::Mode(Mode::Rect) => "selection",
        Btn::Mode(Mode::Window) => "window",
        Btn::Mode(Mode::Full) => "monitor",
        Btn::Mode(Mode::Free) => "lasso",
        Btn::Snip => "camera",
        Btn::Record => "video",
        Btn::Close => "x",
    }
}

pub fn draw(kit: &Kit, rt: &Rt, sc: &Scene) {
    unsafe {
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        rt.Clear(Some(&rgba(GROUND, 1.0)));
        let full = rect(0.0, 0.0, sc.w, sc.h);
        if let Some(b) = sc.bmp {
            rt.DrawBitmap(b, Some(&full), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        }
        let s = sc.scale;
        let t = ease_out(sc.t);
        let dim = solid(rt, GROUND, 0.52 * t);
        let white = solid(rt, 0xffffff, 0.95);
        let edge = solid(rt, 0x000000, 0.35);

        // ── the dimmed screen with the cut-out ──
        match &sc.cut {
            Cut::None => rt.FillRectangle(&full, &dim),
            Cut::Rect(r) => {
                let r = D2D_RECT_F { left: r.left.round(), top: r.top.round(), right: r.right.round(), bottom: r.bottom.round() };
                rt.FillRectangle(&rect(0.0, 0.0, sc.w, r.top), &dim);
                rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: r.bottom, right: sc.w, bottom: sc.h }, &dim);
                rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: r.top, right: r.left, bottom: r.bottom }, &dim);
                rt.FillRectangle(&D2D_RECT_F { left: r.right, top: r.top, right: sc.w, bottom: r.bottom }, &dim);
                rt.DrawRectangle(&inflate(r, 1.5), &edge, 1.0, None);
                rt.DrawRectangle(&inflate(r, 0.5), &white, 1.0, None);
            }
            Cut::Poly(pts, closed) => {
                if pts.len() >= 2 {
                    if let Ok(geo) = poly_geometry(kit, pts, *closed) {
                        if let Ok(bg) = kit.d2d.CreateRectangleGeometry(&full) {
                            let parts: [Option<ID2D1Geometry>; 2] = [bg.cast().ok(), geo.cast().ok()];
                            if let Ok(group) = kit.d2d.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &parts) {
                                rt.FillGeometry(&group, &dim, None);
                            }
                        }
                        rt.DrawGeometry(&geo, &edge, 3.0, None);
                        rt.DrawGeometry(&geo, &white, 1.5, None);
                    }
                } else {
                    rt.FillRectangle(&full, &dim);
                }
            }
        }

        // ── size label under the cut ──
        if let (Some(label), Cut::Rect(r)) = (&sc.label, &sc.cut) {
            let px = 12.0 * s;
            let f = kit.format(px, 600, true);
            let tw = kit.measure(label, &f);
            let (lw, lh) = (tw + 20.0 * s, 26.0 * s);
            let mut lx = r.right - lw;
            let mut ly = r.bottom + 8.0 * s;
            if ly + lh > sc.h - 4.0 {
                ly = r.top - lh - 8.0 * s;
            }
            if ly < 4.0 {
                ly = r.bottom - lh - 8.0 * s;
                lx -= 8.0 * s;
            }
            lx = lx.clamp(4.0, (sc.w - lw - 4.0).max(4.0));
            let lr = rect(lx, ly, lw, lh);
            fill_action(rt, lr, lh / 2.0);
            stroke_lit(rt, lr, lh / 2.0, 1.0);
            text(rt, kit, label, lr, px, 600, FG, 1.0, true);
        }

        // ── toolbar ──
        let slide = (1.0 - t) * -10.0 * s;
        let (pill, btns, seps) = toolbar(sc.bar_area, s, slide);
        let radius = (pill.bottom - pill.top) / 2.0;
        let layer_alpha = t;
        shadow(rt, pill, radius, 9.0 * s, 21.0 * s, 0.45 * layer_alpha);
        fill_action(rt, pill, radius);
        stroke_lit(rt, pill, radius, layer_alpha);
        let sep_brush = solid(rt, 0xffffff, 0.08);
        for x in seps {
            rt.FillRectangle(&rect(x.round(), pill.top + 16.0 * s, 1.0, pill.bottom - pill.top - 32.0 * s), &sep_brush);
        }
        for (b, r) in btns {
            let chip = inflate(r, -1.0 * s);
            let cr = 12.0 * s;
            let active = match b {
                Btn::Mode(m) => m == sc.mode,
                Btn::Snip => !sc.record,
                Btn::Record => sc.record,
                Btn::Close => false,
            };
            let hovered = sc.hover == Some(b);
            let pressed = sc.press == Some(b);
            let mut color = FG2;
            match b {
                Btn::Mode(_) if active => {
                    orb_glow(rt, chip, cr, s);
                    orb_tilt(rt, chip, cr);
                    stroke_lit(rt, chip, cr, 1.0);
                    color = 0xffffff;
                }
                Btn::Snip | Btn::Record if active => {
                    let tint = if b == Btn::Record { solid(rt, NEGATIVE, 0.14) } else { solid(rt, 0xffffff, 0.09) };
                    rt.FillRoundedRectangle(&rrect(chip, cr), &tint);
                    stroke_lit(rt, chip, cr, 1.0);
                    color = if b == Btn::Record { NEGATIVE } else { FG };
                }
                _ => {
                    if hovered || pressed {
                        let a = if pressed { 0.10 } else { 0.06 };
                        rt.FillRoundedRectangle(&rrect(chip, cr), &solid(rt, 0xffffff, a));
                        color = FG;
                    }
                }
            }
            let is = 20.0 * s;
            icon(rt, kit, icon_for(b), (r.left + (r.right - r.left - is) / 2.0).round(), (r.top + (r.bottom - r.top - is) / 2.0).round(), is, color, 1.0);
        }

        // ── hint ──
        if sc.hint {
            let msg = format!("{}  ·  Esc to cancel", hint_text(sc.mode, sc.record));
            let px = 12.5 * s;
            let f = kit.format(px, 500, true);
            let tw = kit.measure(&msg, &f);
            let (hw, hh) = (tw + 28.0 * s, 30.0 * s);
            let hr = rect(((pill.left + pill.right) / 2.0 - hw / 2.0).round(), pill.bottom + 12.0 * s, hw, hh);
            rt.FillRoundedRectangle(&rrect(hr, hh / 2.0), &solid(rt, 0x000000, 0.55 * layer_alpha));
            stroke_lit(rt, hr, hh / 2.0, 0.6 * layer_alpha);
            text(rt, kit, &msg, hr, px, 500, FG2, layer_alpha, true);
        }
    }
}

fn poly_geometry(kit: &Kit, pts: &[(f32, f32)], closed: bool) -> windows::core::Result<ID2D1PathGeometry> {
    unsafe {
        let g = kit.d2d.CreatePathGeometry()?;
        let sink = g.Open()?;
        sink.BeginFigure(v2(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
        for p in &pts[1..] {
            sink.AddLine(v2(p.0, p.1));
        }
        sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
        sink.Close()?;
        Ok(g)
    }
}

fn lparam_xy(lp: LPARAM) -> (f32, f32) {
    let x = (lp.0 & 0xffff) as u16 as i16 as f32;
    let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as f32;
    (x, y)
}

fn norm(a: (f32, f32), b: (f32, f32)) -> D2D_RECT_F {
    D2D_RECT_F { left: a.0.min(b.0), top: a.1.min(b.1), right: a.0.max(b.0), bottom: a.1.max(b.1) }
}

impl Overlay {
    fn scale(&self) -> f32 {
        self.monitors[self.bar_mon].scale
    }

    fn bar_area(&self) -> D2D_RECT_F {
        let m = self.monitors[self.bar_mon].rect;
        rect((m.x - self.vs.x) as f32, (m.y - self.vs.y) as f32, m.w as f32, m.h as f32)
    }

    fn t(&self) -> f32 {
        self.opened.elapsed().as_secs_f32() * 1000.0 / FADE_MS
    }

    fn hit(&self, x: f32, y: f32) -> Option<Btn> {
        let (pill, btns, _) = toolbar(self.bar_area(), self.scale(), 0.0);
        if !contains(&pill, x, y) {
            return None;
        }
        btns.into_iter().find(|(_, r)| contains(r, x, y)).map(|(b, _)| b)
    }

    fn on_toolbar(&self, x: f32, y: f32) -> bool {
        let (pill, _, _) = toolbar(self.bar_area(), self.scale(), 0.0);
        contains(&inflate(pill, 2.0), x, y)
    }

    /// The window under the point (client coordinates), as a client rectangle.
    fn window_at(&self, x: f32, y: f32) -> Option<D2D_RECT_F> {
        let (sx, sy) = (x as i32 + self.vs.x, y as i32 + self.vs.y);
        let w = self.windows.iter().find(|w| w.rect.contains(sx, sy))?;
        let r = w.rect.intersect(&self.vs)?;
        Some(rect((r.x - self.vs.x) as f32, (r.y - self.vs.y) as f32, r.w as f32, r.h as f32))
    }

    fn monitor_rect_at(&self, x: f32, y: f32) -> D2D_RECT_F {
        let i = monitor_index(&self.monitors, x as i32 + self.vs.x, y as i32 + self.vs.y);
        let m = self.monitors[i].rect;
        rect((m.x - self.vs.x) as f32, (m.y - self.vs.y) as f32, m.w as f32, m.h as f32)
    }

    fn scene_cut(&self) -> (Cut, Option<String>) {
        let size = |r: &D2D_RECT_F| format!("{} × {}", (r.right - r.left).round() as i32, (r.bottom - r.top).round() as i32);
        match self.mode {
            Mode::Rect => match self.drag {
                Some(a) => {
                    let r = norm(a, self.cur);
                    let l = size(&r);
                    (Cut::Rect(r), Some(l))
                }
                None => (Cut::None, None),
            },
            Mode::Free if self.record => match self.drag {
                Some(a) => {
                    let r = norm(a, self.cur);
                    let l = size(&r);
                    (Cut::Rect(r), Some(l))
                }
                None => (Cut::None, None),
            },
            Mode::Free => {
                if self.path.len() >= 2 {
                    (Cut::Poly(self.path.clone(), true), None)
                } else {
                    (Cut::None, None)
                }
            }
            Mode::Window => {
                if self.on_toolbar(self.cur.0, self.cur.1) {
                    return (Cut::None, None);
                }
                match self.window_at(self.cur.0, self.cur.1) {
                    Some(r) => {
                        let l = size(&r);
                        (Cut::Rect(r), Some(l))
                    }
                    None => (Cut::None, None),
                }
            }
            Mode::Full => {
                if self.on_toolbar(self.cur.0, self.cur.1) {
                    return (Cut::None, None);
                }
                let r = self.monitor_rect_at(self.cur.0, self.cur.1);
                let l = size(&r);
                (Cut::Rect(r), Some(l))
            }
        }
    }

    fn paint(&mut self, kit: &Kit) {
        unsafe {
            if self.rt.is_none() {
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                };
                let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: self.hwnd,
                    pixelSize: D2D_SIZE_U { width: self.vs.w as u32, height: self.vs.h as u32 },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                self.rt = kit.d2d.CreateHwndRenderTarget(&props, &hp).ok();
                self.bmp = None;
            }
            let Some(hrt) = self.rt.clone() else { return };
            let rt: Rt = hrt.cast().expect("render target");
            if self.bmp.is_none() {
                self.bmp = bitmap(&rt, self.shot.w as u32, self.shot.h as u32, &self.shot.bgra, true);
            }
            let (cut, label) = self.scene_cut();
            let dragging = self.drag.is_some() || self.path.len() > 1;
            let sc = Scene {
                w: self.vs.w as f32,
                h: self.vs.h as f32,
                bmp: self.bmp.as_ref(),
                bar_area: self.bar_area(),
                scale: self.scale(),
                mode: self.mode,
                record: self.record,
                cut,
                label,
                hover: self.hover,
                press: self.press,
                t: self.t(),
                hint: !dragging,
            };
            rt.BeginDraw();
            draw(kit, &rt, &sc);
            if rt.EndDraw(None, None).is_err() {
                // Device lost (driver update, GPU reset): rebuild on the next paint.
                self.rt = None;
                self.bmp = None;
            }
            let _ = ValidateRect(Some(self.hwnd), None);
        }
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn cancel(&self) -> Outcome {
        Outcome::Cancelled { record: self.record }
    }

    /// A finished pick in client coordinates.
    fn finish_rect(&self, r: D2D_RECT_F) -> Option<Outcome> {
        let sr = Rect {
            x: r.left.round() as i32 + self.vs.x,
            y: r.top.round() as i32 + self.vs.y,
            w: (r.right - r.left).round() as i32,
            h: (r.bottom - r.top).round() as i32,
        };
        if sr.w < 4 || sr.h < 4 {
            return None;
        }
        let center = (sr.x + sr.w / 2, sr.y + sr.h / 2);
        let mi = monitor_index(&self.monitors, center.0, center.1);
        let m = self.monitors[mi];
        if self.record {
            // A recording covers one monitor: keep the part of the area on the monitor it is mostly on.
            let a = sr.intersect(&m.rect)?;
            if a.w < 16 || a.h < 16 {
                return None;
            }
            return Some(Outcome::Record { monitor: m.handle, x: a.x - m.rect.x, y: a.y - m.rect.y, w: a.w as u32, h: a.h as u32 });
        }
        let (bgra, w, h) = self.shot.crop(sr)?;
        Some(Outcome::Image { bgra, w, h, poly: None, copy: self.copy, monitor: m.handle })
    }

    fn finish_poly(&self) -> Option<Outcome> {
        let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &self.path {
            l = l.min(x);
            t = t.min(y);
            r = r.max(x);
            b = b.max(y);
        }
        let bounds = D2D_RECT_F { left: l.floor(), top: t.floor(), right: r.ceil(), bottom: b.ceil() };
        match self.finish_rect(bounds)? {
            Outcome::Image { bgra, w, h, copy, monitor, .. } => {
                let poly = self.path.iter().map(|&(x, y)| (x - bounds.left, y - bounds.top)).collect();
                Some(Outcome::Image { bgra, w, h, poly: Some(poly), copy, monitor })
            }
            other => Some(other),
        }
    }

    fn press_button(&mut self, b: Btn) -> Option<Outcome> {
        match b {
            Btn::Close => Some(self.cancel()),
            Btn::Snip => {
                self.record = false;
                None
            }
            Btn::Record => {
                self.record = true;
                None
            }
            Btn::Mode(Mode::Full) => {
                // Snipping Tool's Full screen acts at once: the monitor the toolbar is on.
                let r = self.bar_area();
                self.finish_rect(r)
            }
            Btn::Mode(m) => {
                self.mode = m;
                self.path.clear();
                self.drag = None;
                None
            }
        }
    }

    /// Returns the window procedure's result and, once the user is done, the outcome.
    pub fn handle(&mut self, kit: &Kit, msg: u32, wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, Option<Outcome>) {
        unsafe {
            match msg {
                WM_PAINT => {
                    self.paint(kit);
                    (Some(LRESULT(0)), None)
                }
                WM_ERASEBKGND => (Some(LRESULT(1)), None),
                WM_DPICHANGED => (Some(LRESULT(0)), None),
                WM_TIMER => {
                    if self.t() >= 1.0 {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ANIM);
                    }
                    self.invalidate();
                    (Some(LRESULT(0)), None)
                }
                WM_SETCURSOR => {
                    let on_bar = self.on_toolbar(self.cur.0, self.cur.1) && self.drag.is_none();
                    let c = LoadCursorW(None, if on_bar { IDC_ARROW } else { IDC_CROSS }).ok();
                    SetCursor(c);
                    (Some(LRESULT(1)), None)
                }
                WM_MOUSEMOVE => {
                    let p = lparam_xy(lp);
                    self.cur = p;
                    if self.drag.is_none() && self.press.is_none() {
                        self.hover = self.hit(p.0, p.1);
                    }
                    if self.drag.is_some() && self.mode == Mode::Free && !self.record {
                        if let Some(&last) = self.path.last() {
                            if (last.0 - p.0).abs() + (last.1 - p.1).abs() >= 2.0 {
                                self.path.push(p);
                            }
                        }
                    }
                    self.invalidate();
                    (Some(LRESULT(0)), None)
                }
                WM_LBUTTONDOWN => {
                    let p = lparam_xy(lp);
                    self.cur = p;
                    if let Some(b) = self.hit(p.0, p.1) {
                        self.press = Some(b);
                    } else if matches!(self.mode, Mode::Rect | Mode::Free) && !self.on_toolbar(p.0, p.1) {
                        self.drag = Some(p);
                        self.path = vec![p];
                    }
                    SetCapture(self.hwnd);
                    self.invalidate();
                    (Some(LRESULT(0)), None)
                }
                WM_LBUTTONUP => {
                    let p = lparam_xy(lp);
                    self.cur = p;
                    let _ = ReleaseCapture();
                    let mut out = None;
                    if let Some(b) = self.press.take() {
                        if self.hit(p.0, p.1) == Some(b) {
                            out = self.press_button(b);
                        }
                    } else if let Some(a) = self.drag.take() {
                        out = if self.mode == Mode::Free && !self.record {
                            let o = if self.path.len() >= 3 { self.finish_poly() } else { None };
                            self.path.clear();
                            o
                        } else {
                            self.finish_rect(norm(a, p))
                        };
                    } else if self.mode == Mode::Window && !self.on_toolbar(p.0, p.1) {
                        out = self.window_at(p.0, p.1).and_then(|r| self.finish_rect(r));
                    } else if self.mode == Mode::Full && !self.on_toolbar(p.0, p.1) {
                        let r = self.monitor_rect_at(p.0, p.1);
                        out = self.finish_rect(r);
                    }
                    self.hover = self.hit(p.0, p.1);
                    self.invalidate();
                    (Some(LRESULT(0)), out)
                }
                WM_RBUTTONUP => {
                    if self.drag.is_some() {
                        self.drag = None;
                        self.path.clear();
                        let _ = ReleaseCapture();
                        self.invalidate();
                        (Some(LRESULT(0)), None)
                    } else {
                        (Some(LRESULT(0)), Some(self.cancel()))
                    }
                }
                WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => (Some(LRESULT(0)), Some(self.cancel())),
                hook::WM_HOOK_ESCAPE => (Some(LRESULT(0)), Some(self.cancel())),
                WM_CLOSE => (Some(LRESULT(0)), Some(self.cancel())),
                _ => (None, None),
            }
        }
    }

    pub fn close(self) {
        hook::set_escape_target(None);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_ANIM);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// A made-up desktop for the preview renders.
pub fn fake_desktop(w: u32, h: u32) -> Vec<u8> {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            px[o] = (120.0 + 100.0 * fx) as u8;
            px[o + 1] = (70.0 + 60.0 * fy) as u8;
            px[o + 2] = (40.0 + 140.0 * (1.0 - fx) * fy) as u8;
            px[o + 3] = 255;
        }
    }
    let mut win = |x0: u32, y0: u32, ww: u32, hh: u32, shade: u8| {
        for y in y0..(y0 + hh).min(h) {
            for x in x0..(x0 + ww).min(w) {
                let o = ((y * w + x) * 4) as usize;
                let bar = y < y0 + 30;
                let v = if bar { shade / 2 } else { shade };
                px[o] = v;
                px[o + 1] = v;
                px[o + 2] = v;
            }
        }
    };
    win(w / 10, h / 8, w / 2, h / 2, 235);
    win(w / 2, h / 3, w / 3, h / 2, 40);
    px
}

pub fn preview(kit: &Kit, rt: &Rt, w: u32, h: u32, variant: u32) {
    let px = fake_desktop(w, h);
    let bmp = bitmap(rt, w, h, &px, true);
    let (wf, hf) = (w as f32, h as f32);
    let (cut, label, mode, record, hover) = match variant {
        0 => (Cut::None, None, Mode::Rect, false, Some(Btn::Mode(Mode::Window))),
        1 => {
            let r = D2D_RECT_F { left: wf * 0.22, top: hf * 0.3, right: wf * 0.62, bottom: hf * 0.72 };
            (Cut::Rect(r), Some(format!("{} × {}", (r.right - r.left) as i32, (r.bottom - r.top) as i32)), Mode::Rect, false, None)
        }
        2 => {
            let r = rect((w / 2) as f32, (h / 3) as f32, (w / 3) as f32, (h / 2) as f32);
            (Cut::Rect(r), Some(format!("{} × {}", (w / 3), (h / 2))), Mode::Window, false, None)
        }
        _ => {
            let pts: Vec<(f32, f32)> = (0..64)
                .map(|i| {
                    let a = i as f32 / 64.0 * std::f32::consts::TAU;
                    (wf * 0.45 + a.cos() * wf * 0.18 * (1.0 + 0.15 * (3.0 * a).sin()), hf * 0.55 + a.sin() * hf * 0.22)
                })
                .collect();
            (Cut::Poly(pts, true), None, Mode::Free, false, None)
        }
    };
    let sc = Scene {
        w: wf,
        h: hf,
        bmp: bmp.as_ref(),
        bar_area: rect(0.0, 0.0, wf, hf),
        scale: 1.0,
        mode,
        record: record || variant == 2,
        cut,
        label,
        hover,
        press: None,
        t: 1.0,
        hint: variant == 0 || variant == 2,
    };
    draw(kit, rt, &sc);
}
