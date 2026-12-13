//! While recording: a small pill (red dot, time, mic, stop) at the top of the recorded monitor, and a thin
//! frame around a recorded area. Neither ever appears in the video (excluded from capture), neither takes
//! focus from the game or app being recorded, and the pill can be dragged out of the way.

use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::*;
use crate::screen;
use crate::{RecbarSpec, UiEvent, CLASS_POPUP};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RBtn {
    Mic,
    Stop,
}

const TIMER: usize = 4;

pub struct Recbar {
    hwnd: HWND,
    layer: Layered,
    frame: Option<(HWND, Layered, i32, i32)>,
    monitor: isize,
    game_mode: bool,
    /// Hidden because a fullscreen game is in front of this monitor.
    hidden: bool,
    s: f32,
    margin: f32,
    pill: (f32, f32),
    x: i32,
    y: i32,
    started: Instant,
    mic: bool,
    muted: bool,
    hover: Option<RBtn>,
    press: Option<RBtn>,
    drag: Option<(i32, i32)>,
    last_tick: (u64, bool),
}

pub fn pill_size(s: f32, mic: bool) -> (f32, f32) {
    let w = 14.0 + 10.0 + 9.0 + 62.0 + 8.0 + if mic { 32.0 + 4.0 } else { 0.0 } + 32.0 + 6.0;
    (w * s, 44.0 * s)
}

fn buttons(pill: D2D_RECT_F, s: f32, mic: bool) -> Vec<(RBtn, D2D_RECT_F)> {
    let b = 32.0 * s;
    let y = pill.top + (pill.bottom - pill.top - b) / 2.0;
    let stop = rect(pill.right - 6.0 * s - b, y, b, b);
    let mut v = vec![(RBtn::Stop, stop)];
    if mic {
        v.push((RBtn::Mic, rect(stop.left - 4.0 * s - b, y, b, b)));
    }
    v
}

pub fn clock(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

struct Look {
    s: f32,
    pill: D2D_RECT_F,
    time: String,
    lit: bool,
    mic: bool,
    muted: bool,
    hover: Option<RBtn>,
    press: Option<RBtn>,
}

fn draw(kit: &Kit, rt: &Rt, l: &Look) {
    let s = l.s;
    let p = l.pill;
    let r = (p.bottom - p.top) / 2.0;
    unsafe {
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    }
    shadow(rt, p, r, 6.0 * s, 16.0 * s, 0.55);
    fill_action(rt, p, r);
    stroke_lit(rt, p, r, 1.0);
    // the dot, with its glow
    let cx = p.left + 14.0 * s + 5.0 * s;
    let cy = (p.top + p.bottom) / 2.0;
    unsafe {
        let a = if l.lit { 1.0 } else { 0.4 };
        for i in (1..=4).rev() {
            let rr = 5.0 * s + i as f32 * 2.0 * s;
            let e = D2D1_ELLIPSE { point: v2(cx, cy), radiusX: rr, radiusY: rr };
            rt.FillEllipse(&e, &solid(rt, NEGATIVE, 0.06 * a));
        }
        let e = D2D1_ELLIPSE { point: v2(cx, cy), radiusX: 5.0 * s, radiusY: 5.0 * s };
        rt.FillEllipse(&e, &solid(rt, NEGATIVE, a));
    }
    let tx = cx + 5.0 * s + 9.0 * s;
    text(rt, kit, &l.time, rect(tx, p.top, 62.0 * s, p.bottom - p.top), 14.0 * s, 600, FG, 1.0, false);
    for (b, br) in buttons(p, s, l.mic) {
        let cr = 11.0 * s;
        let hot = l.hover == Some(b) || l.press == Some(b);
        unsafe {
            match b {
                RBtn::Stop => {
                    rt.FillRoundedRectangle(&rrect(br, cr), &solid(rt, NEGATIVE, if hot { 0.26 } else { 0.16 }));
                    icon(rt, kit, "stop", br.left + 9.0 * s, br.top + 9.0 * s, 14.0 * s, NEGATIVE, 1.0);
                }
                RBtn::Mic => {
                    if l.muted {
                        rt.FillRoundedRectangle(&rrect(br, cr), &solid(rt, NEGATIVE, if hot { 0.18 } else { 0.10 }));
                    } else if hot {
                        rt.FillRoundedRectangle(&rrect(br, cr), &solid(rt, 0xffffff, 0.08));
                    }
                    let (name, color) = if l.muted { ("mic-off", NEGATIVE) } else { ("mic", if hot { FG } else { FG2 }) };
                    icon(rt, kit, name, br.left + 8.0 * s, br.top + 8.0 * s, 16.0 * s, color, 1.0);
                }
            }
        }
    }
}

fn draw_frame(rt: &Rt, w: f32, h: f32, s: f32) {
    let r = rect(3.0 * s, 3.0 * s, w - 6.0 * s, h - 6.0 * s);
    let glow = solid(rt, INDIGO, 0.18);
    let line = linear(rt, r, 90.0, &[(0.0, INDIGO, 0.95), (1.0, VIOLET, 0.95)]);
    unsafe {
        rt.DrawRoundedRectangle(&rrect(r, 6.0 * s), &glow, 5.0 * s, None);
        rt.DrawRoundedRectangle(&rrect(r, 6.0 * s), &line, 2.0 * s, None);
    }
}

fn popup(ex: WINDOW_EX_STYLE, x: i32, y: i32, w: i32, h: i32) -> Result<HWND, String> {
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        let hwnd = CreateWindowExW(
            ex | WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS_POPUP,
            w!("Snip recording"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(|e| e.to_string())?;
        // Never in the recording (nor in screenshots).
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        Ok(hwnd)
    }
}

impl Recbar {
    pub fn open(kit: &Kit, spec: RecbarSpec) -> Result<Recbar, String> {
        let mon = screen::monitors()
            .into_iter()
            .find(|m| m.handle == spec.monitor)
            .or_else(screen::monitor_at_cursor)
            .ok_or("no monitor")?;
        let s = mon.scale;
        let margin = 22.0 * s;
        let pill = pill_size(s, spec.mic);
        let w = (pill.0 + margin * 2.0).ceil() as i32;
        let h = (pill.1 + margin * 2.0).ceil() as i32;
        let x = mon.rect.x + (mon.rect.w - w) / 2;
        let y = mon.rect.y + (12.0 * s) as i32 - margin as i32;
        let layer = Layered::new(kit, w, h).map_err(|e| e.to_string())?;
        let hwnd = popup(WINDOW_EX_STYLE(0), x, y, w, h)?;

        // Over a fullscreen game nothing is shown at all (and nothing is composed over the game).
        let hidden = spec.game_mode && screen::fullscreen_app().map(|f| f.monitor == mon.handle).unwrap_or(false);
        let frame = match spec.area {
            Some((ax, ay, aw, ah)) => {
                let pad = (6.0 * s) as i32;
                let (fx, fy) = (mon.rect.x + ax - pad, mon.rect.y + ay - pad);
                let (fw, fh) = (aw as i32 + pad * 2, ah as i32 + pad * 2);
                let fl = Layered::new(kit, fw, fh).map_err(|e| e.to_string())?;
                let fh_ = popup(WS_EX_TRANSPARENT, fx, fy, fw, fh)?;
                fl.present(fh_, fx, fy, 1.0, |rt| draw_frame(rt, fw as f32, fh as f32, s));
                if !hidden {
                    unsafe {
                        let _ = ShowWindow(fh_, SW_SHOWNOACTIVATE);
                    }
                }
                Some((fh_, fl, fx, fy))
            }
            None => None,
        };

        let b = Recbar {
            hwnd,
            layer,
            frame,
            monitor: mon.handle,
            game_mode: spec.game_mode,
            hidden,
            s,
            margin,
            pill,
            x,
            y,
            started: Instant::now(),
            mic: spec.mic,
            muted: spec.mic_muted,
            hover: None,
            press: None,
            drag: None,
            last_tick: (u64::MAX, false),
        };
        let mut b = b;
        b.render(kit);
        unsafe {
            if !hidden {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            SetTimer(Some(hwnd), TIMER, 500, None);
        }
        Ok(b)
    }

    /// Hides the bar (and the area frame) while a fullscreen game is in front of its monitor, and brings it
    /// back after.
    fn follow_fullscreen(&mut self) {
        if !self.game_mode {
            return;
        }
        let over = screen::fullscreen_app().map(|f| f.monitor == self.monitor).unwrap_or(false);
        if over == self.hidden {
            return;
        }
        self.hidden = over;
        let cmd = if over { SW_HIDE } else { SW_SHOWNOACTIVATE };
        unsafe {
            let _ = ShowWindow(self.hwnd, cmd);
            if let Some((h, _, _, _)) = &self.frame {
                let _ = ShowWindow(*h, cmd);
            }
        }
    }

    pub fn owns(&self, hwnd: HWND) -> bool {
        self.hwnd == hwnd || self.frame.as_ref().map(|f| f.0 == hwnd).unwrap_or(false)
    }

    pub fn hwnds(&self) -> Vec<isize> {
        let mut v = vec![self.hwnd.0 as isize];
        if let Some(f) = &self.frame {
            v.push(f.0 .0 as isize);
        }
        v
    }

    fn pill_rect(&self) -> D2D_RECT_F {
        rect(self.margin, self.margin, self.pill.0, self.pill.1)
    }

    fn render(&mut self, kit: &Kit) {
        let ms = self.started.elapsed().as_millis() as u64;
        let secs = ms / 1000;
        let lit = (ms / 500) % 2 == 0;
        self.last_tick = (secs, lit);
        let look = Look {
            s: self.s,
            pill: self.pill_rect(),
            time: clock(secs),
            lit,
            mic: self.mic,
            muted: self.muted,
            hover: self.hover,
            press: self.press,
        };
        self.layer.present(self.hwnd, self.x, self.y, 1.0, |rt| draw(kit, rt, &look));
    }

    pub fn set_muted(&mut self, kit: &Kit, muted: bool) {
        self.muted = muted;
        self.render(kit);
    }

    fn hit(&self, x: f32, y: f32) -> Option<RBtn> {
        buttons(self.pill_rect(), self.s, self.mic).into_iter().find(|(_, r)| contains(r, x, y)).map(|(b, _)| b)
    }

    pub fn handle(&mut self, kit: &Kit, hwnd: HWND, msg: u32, _wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, Option<UiEvent>) {
        if hwnd != self.hwnd {
            return match msg {
                WM_MOUSEACTIVATE => (Some(LRESULT(MA_NOACTIVATE as isize)), None),
                WM_NCHITTEST => (Some(LRESULT(HTTRANSPARENT as isize)), None),
                _ => (None, None),
            };
        }
        let x = (lp.0 & 0xffff) as u16 as i16 as f32;
        let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as f32;
        unsafe {
            match msg {
                WM_MOUSEACTIVATE => (Some(LRESULT(MA_NOACTIVATE as isize)), None),
                WM_TIMER => {
                    let was_hidden = self.hidden;
                    self.follow_fullscreen();
                    if !self.hidden {
                        let ms = self.started.elapsed().as_millis() as u64;
                        let tick = (ms / 1000, (ms / 500) % 2 == 0);
                        if was_hidden || tick != self.last_tick {
                            self.render(kit);
                        }
                    }
                    (Some(LRESULT(0)), None)
                }
                WM_SETCURSOR => {
                    let c = if self.hover.is_some() { IDC_HAND } else { IDC_SIZEALL };
                    SetCursor(LoadCursorW(None, c).ok());
                    (Some(LRESULT(1)), None)
                }
                WM_MOUSEMOVE => {
                    if let Some((ox, oy)) = self.drag {
                        let mut p = POINT::default();
                        let _ = GetCursorPos(&mut p);
                        self.x = p.x - ox;
                        self.y = p.y - oy;
                        self.render(kit);
                    } else {
                        let h = self.hit(x, y);
                        if h != self.hover {
                            self.hover = h;
                            self.render(kit);
                        }
                    }
                    (Some(LRESULT(0)), None)
                }
                WM_LBUTTONDOWN => {
                    if let Some(b) = self.hit(x, y) {
                        self.press = Some(b);
                    } else if contains(&self.pill_rect(), x, y) {
                        let mut p = POINT::default();
                        let _ = GetCursorPos(&mut p);
                        self.drag = Some((p.x - self.x, p.y - self.y));
                    }
                    SetCapture(self.hwnd);
                    self.render(kit);
                    (Some(LRESULT(0)), None)
                }
                WM_LBUTTONUP => {
                    let _ = ReleaseCapture();
                    self.drag = None;
                    let ev = match self.press.take() {
                        Some(b) if self.hit(x, y) == Some(b) => Some(match b {
                            RBtn::Stop => UiEvent::RecbarStop,
                            RBtn::Mic => UiEvent::RecbarMic,
                        }),
                        _ => None,
                    };
                    self.render(kit);
                    (Some(LRESULT(0)), ev)
                }
                _ => (None, None),
            }
        }
    }

    pub fn close(self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER);
            let _ = DestroyWindow(self.hwnd);
            if let Some((h, _, _, _)) = &self.frame {
                let _ = DestroyWindow(*h);
            }
        }
    }
}

pub fn preview_size() -> (u32, u32) {
    let (w, h) = pill_size(1.0, true);
    ((w + 44.0) as u32, (h + 44.0) as u32)
}

pub fn preview(kit: &Kit, rt: &Rt, variant: u32) {
    unsafe {
        rt.Clear(Some(&rgba(0x3a4250, 1.0)));
    }
    let (w, h) = pill_size(1.0, true);
    let look = Look {
        s: 1.0,
        pill: rect(22.0, 22.0, w, h),
        time: clock(if variant == 0 { 42 } else { 3725 }),
        lit: variant == 0,
        mic: true,
        muted: variant == 1,
        hover: if variant == 0 { Some(RBtn::Stop) } else { None },
        press: None,
    };
    draw(kit, rt, &look);
}

#[allow(dead_code)]
fn _unused(_: D2D1_ELLIPSE) {}
