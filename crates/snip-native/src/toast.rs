//! The little card after a snip or a recording (bottom right, like Snipping Tool's notification): a preview,
//! what happened, click to open it in Snip. It never takes focus.

use std::time::{Duration, Instant};

use windows::core::{w, Interface};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

use crate::gfx::*;
use crate::screen;
use crate::{ToastSpec, UiEvent, CLASS_POPUP};

/// Lives in Win32::UI::Controls, a large module the rest of Snip doesn't need.
const WM_MOUSELEAVE: u32 = 0x02A3;
const IN_MS: f32 = 240.0;
const OUT_MS: f32 = 180.0;
const SHOW_MS: u64 = 4800;
const TIMER: usize = 3;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    In(Instant),
    Shown,
    Out(Instant),
    Done,
}

pub struct Toast {
    pub hwnd: HWND,
    layer: Layered,
    spec: ToastSpec,
    bmp: Option<ID2D1Bitmap>,
    s: f32,
    margin: f32,
    card: (f32, f32),
    x: i32,
    y: i32,
    phase: Phase,
    deadline: Instant,
    hover: bool,
    hover_close: bool,
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

pub fn card_size(s: f32) -> (f32, f32) {
    (372.0 * s, 100.0 * s)
}

struct Look<'a> {
    s: f32,
    card: D2D_RECT_F,
    title: &'a str,
    subtitle: &'a str,
    video: bool,
    bmp: Option<&'a ID2D1Bitmap>,
    hover: bool,
    hover_close: bool,
}

fn close_rect(card: D2D_RECT_F, s: f32) -> D2D_RECT_F {
    rect(card.right - 34.0 * s, card.top + 10.0 * s, 24.0 * s, 24.0 * s)
}

fn draw(kit: &Kit, rt: &Rt, l: &Look) {
    let s = l.s;
    let c = l.card;
    let r = 20.0 * s;
    unsafe {
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    }
    shadow(rt, c, r, 9.0 * s, 21.0 * s, 0.5);
    fill_panel(rt, c, r);
    stroke_lit(rt, c, r, 1.0);

    // preview well
    let well = rect(c.left + 12.0 * s, c.top + 12.0 * s, 112.0 * s, (c.bottom - c.top) - 24.0 * s);
    let wr = 12.0 * s;
    unsafe {
        rt.FillRoundedRectangle(&rrect(well, wr), &solid(rt, SUNK, 1.0));
        if let Some(b) = l.bmp {
            let sz = b.GetSize();
            let (ww, wh) = (well.right - well.left, well.bottom - well.top);
            let k = (ww / sz.width).max(wh / sz.height);
            let (dw, dh) = (sz.width * k, sz.height * k);
            let ox = well.left + (ww - dw) / 2.0;
            let oy = well.top + (wh - dh) / 2.0;
            let props = D2D1_BITMAP_BRUSH_PROPERTIES {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            };
            if let Ok(brush) = rt.CreateBitmapBrush(b, Some(&props), None) {
                brush.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: ox, M32: oy });
                rt.FillRoundedRectangle(&rrect(well, wr), &brush);
            }
        }
        stroke_lit(rt, well, wr, 0.8);
        if l.video {
            let d = 30.0 * s;
            let cx = (well.left + well.right) / 2.0;
            let cy = (well.top + well.bottom) / 2.0;
            let e = D2D1_ELLIPSE { point: v2(cx, cy), radiusX: d / 2.0, radiusY: d / 2.0 };
            rt.FillEllipse(&e, &solid(rt, 0x000000, 0.55));
            icon(rt, kit, "play", cx - 6.0 * s, cy - 7.0 * s, 14.0 * s, 0xffffff, 1.0);
        }
    }

    // words
    let x0 = well.right + 14.0 * s;
    let tw = c.right - x0 - 40.0 * s;
    text(rt, kit, l.title, rect(x0, c.top + 18.0 * s, tw, 20.0 * s), 14.0 * s, 600, FG, 1.0, false);
    text(rt, kit, l.subtitle, rect(x0, c.top + 40.0 * s, c.right - x0 - 14.0 * s, 18.0 * s), 12.5 * s, 400, FG2, 1.0, false);
    text(rt, kit, "Click to open in Snip", rect(x0, c.top + 62.0 * s, c.right - x0 - 14.0 * s, 18.0 * s), 12.0 * s, 400, FG3, 1.0, false);

    if l.hover {
        let cr = close_rect(c, s);
        if l.hover_close {
            unsafe { rt.FillRoundedRectangle(&rrect(cr, cr.bottom - cr.top), &solid(rt, 0xffffff, 0.10)) };
        }
        icon(rt, kit, "x", cr.left + 6.0 * s, cr.top + 6.0 * s, 12.0 * s, if l.hover_close { FG } else { FG2 }, 1.0);
    }
}

impl Toast {
    pub fn open(kit: &Kit, spec: ToastSpec) -> Result<Toast, String> {
        let mon = spec
            .monitor
            .and_then(|h| screen::monitors().into_iter().find(|m| m.handle == h))
            .or_else(screen::monitor_at_cursor)
            .ok_or("no monitor")?;
        let s = mon.scale;
        let margin = 28.0 * s;
        let card = card_size(s);
        let w = (card.0 + margin * 2.0).ceil() as i32;
        let h = (card.1 + margin * 2.0).ceil() as i32;
        let x = mon.work.right() - (16.0 * s) as i32 - card.0 as i32 - margin as i32;
        let y = mon.work.bottom() - (16.0 * s) as i32 - card.1 as i32 - margin as i32;
        let layer = Layered::new(kit, w, h).map_err(|e| e.to_string())?;
        let hwnd = unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS_POPUP,
                w!("Snip"),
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
            // Keep notification cards out of active recordings and instant-replay clips.
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            hwnd
        };
        let mut t = Toast {
            hwnd,
            layer,
            spec,
            bmp: None,
            s,
            margin,
            card,
            x,
            y,
            phase: Phase::In(Instant::now()),
            deadline: Instant::now() + Duration::from_millis(SHOW_MS),
            hover: false,
            hover_close: false,
        };
        t.load_bitmap();
        t.render(kit);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetTimer(Some(hwnd), TIMER, 15, None);
        }
        Ok(t)
    }

    /// A new snip while the card is up: show the new one in the same card.
    pub fn replace(&mut self, kit: &Kit, spec: ToastSpec) {
        self.spec = spec;
        self.load_bitmap();
        self.phase = Phase::In(Instant::now() - Duration::from_millis(IN_MS as u64 / 2));
        self.deadline = Instant::now() + Duration::from_millis(SHOW_MS);
        unsafe {
            SetTimer(Some(self.hwnd), TIMER, 15, None);
        }
        self.render(kit);
    }

    fn load_bitmap(&mut self) {
        self.bmp = None;
        if let Some(t) = &self.spec.thumb {
            let rt: Rt = self.layer.target();
            self.bmp = bitmap(&rt, t.width, t.height, &t.bgra, false);
        }
    }

    fn card_rect(&self) -> D2D_RECT_F {
        rect(self.margin, self.margin, self.card.0, self.card.1)
    }

    fn render(&self, kit: &Kit) {
        let (alpha, dx) = match self.phase {
            Phase::In(t0) => {
                let e = ease_out(t0.elapsed().as_secs_f32() * 1000.0 / IN_MS);
                (e, (1.0 - e) * 28.0 * self.s)
            }
            Phase::Shown => (1.0, 0.0),
            Phase::Out(t0) => {
                let e = ease_out(t0.elapsed().as_secs_f32() * 1000.0 / OUT_MS);
                (1.0 - e, e * 14.0 * self.s)
            }
            Phase::Done => (0.0, 0.0),
        };
        let look = Look {
            s: self.s,
            card: self.card_rect(),
            title: &self.spec.title,
            subtitle: &self.spec.subtitle,
            video: self.spec.video,
            bmp: self.bmp.as_ref(),
            hover: self.hover,
            hover_close: self.hover_close,
        };
        self.layer.present(self.hwnd, self.x + dx as i32, self.y, alpha, |rt| draw(kit, rt, &look));
    }

    fn leave(&mut self) {
        if !matches!(self.phase, Phase::Out(_) | Phase::Done) {
            self.phase = Phase::Out(Instant::now());
            unsafe {
                SetTimer(Some(self.hwnd), TIMER, 15, None);
            }
        }
    }

    pub fn finished(&self) -> bool {
        self.phase == Phase::Done
    }

    pub fn handle(&mut self, kit: &Kit, msg: u32, _wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, Option<UiEvent>) {
        let x = (lp.0 & 0xffff) as u16 as i16 as f32;
        let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as f32;
        unsafe {
            match msg {
                WM_MOUSEACTIVATE => (Some(LRESULT(MA_NOACTIVATE as isize)), None),
                WM_TIMER => {
                    match self.phase {
                        Phase::In(t0) if t0.elapsed().as_secs_f32() * 1000.0 >= IN_MS => {
                            self.phase = Phase::Shown;
                            SetTimer(Some(self.hwnd), TIMER, 250, None);
                        }
                        Phase::Shown if !self.hover && Instant::now() >= self.deadline => self.leave(),
                        Phase::Out(t0) if t0.elapsed().as_secs_f32() * 1000.0 >= OUT_MS => {
                            self.phase = Phase::Done;
                            let _ = KillTimer(Some(self.hwnd), TIMER);
                        }
                        _ => {}
                    }
                    if self.phase != Phase::Shown {
                        self.render(kit);
                    }
                    (Some(LRESULT(0)), None)
                }
                WM_MOUSEMOVE => {
                    let inside = contains(&self.card_rect(), x, y);
                    let on_close = inside && contains(&close_rect(self.card_rect(), self.s), x, y);
                    if inside != self.hover || on_close != self.hover_close {
                        self.hover = inside;
                        self.hover_close = on_close;
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        self.render(kit);
                    }
                    (Some(LRESULT(0)), None)
                }
                WM_MOUSELEAVE => {
                    self.hover = false;
                    self.hover_close = false;
                    self.deadline = self.deadline.max(Instant::now() + Duration::from_millis(1500));
                    self.render(kit);
                    (Some(LRESULT(0)), None)
                }
                WM_SETCURSOR => {
                    SetCursor(LoadCursorW(None, IDC_HAND).ok());
                    (Some(LRESULT(1)), None)
                }
                WM_LBUTTONUP => {
                    if !contains(&self.card_rect(), x, y) {
                        return (Some(LRESULT(0)), None);
                    }
                    let ev = if contains(&close_rect(self.card_rect(), self.s), x, y) {
                        None
                    } else {
                        Some(UiEvent::ToastClicked { id: self.spec.id.clone() })
                    };
                    self.leave();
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
        }
    }
}

pub fn preview_size() -> (u32, u32) {
    let (w, h) = card_size(1.0);
    ((w + 56.0) as u32, (h + 56.0) as u32)
}

pub fn preview(kit: &Kit, rt: &Rt, variant: u32) {
    let (w, h) = preview_size();
    unsafe {
        rt.Clear(Some(&rgba(0x3a4250, 1.0)));
    }
    let (tw, th) = (320u32, 180u32);
    let px = crate::overlay::fake_desktop(tw, th);
    let bmp = bitmap(rt, tw, th, &px, true);
    let look = Look {
        s: 1.0,
        card: rect(28.0, 28.0, w as f32 - 56.0, h as f32 - 56.0),
        title: if variant == 0 { "Copied to clipboard" } else { "Recording saved" },
        subtitle: if variant == 0 { "Screenshot · 1280 × 720" } else { "0:42 · 1920 × 1080 · 60 fps · 3 audio tracks" },
        video: variant == 1,
        bmp: bmp.as_ref(),
        hover: variant == 1,
        hover_close: false,
    };
    draw(kit, rt, &look);
}

#[allow(dead_code)]
fn _assert_cast(rt: &ID2D1DCRenderTarget) -> Rt {
    rt.cast().expect("cast")
}
