//! Drawing kit shared by the overlay, the toast and the recording bar: Direct2D + DirectWrite, the Studio
//! site's surfaces (fill-action, fill-panel, stroke-lit, the aurora orb) and phosphor icons from SVG paths.
//! Everything draws in pixels (render targets run at 96 DPI) and takes an explicit scale.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};
use windows_numerics::{Matrix3x2, Vector2};

pub type Rt = ID2D1RenderTarget;

// ── palette (app/uimaxxing.css) ────────────────────────────────────────────────────────────────────────────
pub const FG: u32 = 0xf5f5f5;
pub const FG2: u32 = 0xa1a1a1;
pub const FG3: u32 = 0x737373;
pub const SURFACE: u32 = 0x0d0d0d;
pub const RAISED: u32 = 0x141414;
pub const RAISED2: u32 = 0x191919;
pub const CHIP: u32 = 0x212121;
pub const SUNK: u32 = 0x0a0a0a;
pub const INDIGO: u32 = 0x6d7cff;
pub const VIOLET: u32 = 0x9a7bff;
pub const NEGATIVE: u32 = 0xf87171;
pub const GROUND: u32 = 0x030308;

pub fn rgba(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a,
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

pub fn inflate(r: D2D_RECT_F, d: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left - d, top: r.top - d, right: r.right + d, bottom: r.bottom + d }
}

pub fn rrect(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    let radius = radius.min((r.right - r.left) / 2.0).min((r.bottom - r.top) / 2.0).max(0.0);
    D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }
}

pub fn contains(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Factories for the UI thread.
pub struct Kit {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    formats: RefCell<HashMap<(u32, i32, bool), IDWriteTextFormat>>,
    icons: RefCell<HashMap<&'static str, ID2D1PathGeometry>>,
}

impl Kit {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Kit { d2d, dw, formats: RefCell::new(HashMap::new()), icons: RefCell::new(HashMap::new()) })
        }
    }

    /// Segoe UI Variable (Windows 11's face; the site uses Geist, which is close) at a pixel size.
    pub fn format(&self, px: f32, weight: i32, centered: bool) -> IDWriteTextFormat {
        let key = ((px * 10.0) as u32, weight, centered);
        if let Some(f) = self.formats.borrow().get(&key) {
            return f.clone();
        }
        let f = unsafe {
            let make = |family: PCWSTR| {
                self.dw.CreateTextFormat(
                    family,
                    None,
                    DWRITE_FONT_WEIGHT(weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    px,
                    w!("en-us"),
                )
            };
            let f = make(w!("Segoe UI Variable Text")).or_else(|_| make(w!("Segoe UI"))).expect("text format");
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetTextAlignment(if centered { DWRITE_TEXT_ALIGNMENT_CENTER } else { DWRITE_TEXT_ALIGNMENT_LEADING });
            let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            let sign = self.dw.CreateEllipsisTrimmingSign(&f).ok();
            let _ = f.SetTrimming(&trim, sign.as_ref());
            f
        };
        self.formats.borrow_mut().insert(key, f.clone());
        f
    }

    /// Width in pixels of `text` in a format.
    pub fn measure(&self, text: &str, format: &IDWriteTextFormat) -> f32 {
        unsafe {
            let w = wide(text);
            match self.dw.CreateTextLayout(&w, format, 10_000.0, 1_000.0) {
                Ok(l) => {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    if l.GetMetrics(&mut m).is_ok() {
                        m.widthIncludingTrailingWhitespace
                    } else {
                        0.0
                    }
                }
                Err(_) => 0.0,
            }
        }
    }

    pub fn icon(&self, name: &'static str) -> Option<ID2D1PathGeometry> {
        if let Some(g) = self.icons.borrow().get(name) {
            return Some(g.clone());
        }
        let d = crate::icons::path(name)?;
        let g = svg_path(&self.d2d, d).ok()?;
        self.icons.borrow_mut().insert(name, g.clone());
        Some(g)
    }
}

// ── painting helpers ───────────────────────────────────────────────────────────────────────────────────────

pub fn solid(rt: &Rt, hex: u32, a: f32) -> ID2D1SolidColorBrush {
    unsafe { rt.CreateSolidColorBrush(&rgba(hex, a), None).expect("brush") }
}

fn stops(rt: &Rt, s: &[(f32, u32, f32)]) -> ID2D1GradientStopCollection {
    let v: Vec<D2D1_GRADIENT_STOP> = s.iter().map(|&(p, c, a)| D2D1_GRADIENT_STOP { position: p, color: rgba(c, a) }).collect();
    unsafe { rt.CreateGradientStopCollection(&v, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).expect("stops") }
}

/// A CSS `linear-gradient(<deg>, …)` over a rectangle.
pub fn linear(rt: &Rt, r: D2D_RECT_F, css_deg: f32, s: &[(f32, u32, f32)]) -> ID2D1LinearGradientBrush {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let a = css_deg.to_radians();
    let (dx, dy) = (a.sin(), -a.cos());
    // CSS gradient line length: |w sin a| + |h cos a|
    let len = (w * a.sin()).abs() + (h * a.cos()).abs();
    let (cx, cy) = (r.left + w / 2.0, r.top + h / 2.0);
    let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: v2(cx - dx * len / 2.0, cy - dy * len / 2.0),
        endPoint: v2(cx + dx * len / 2.0, cy + dy * len / 2.0),
    };
    unsafe { rt.CreateLinearGradientBrush(&p, None, &stops(rt, s)).expect("linear") }
}

/// A CSS `radial-gradient(<rx%> <ry%> at <cx%> <cy%>, …)` over a rectangle.
pub fn radial(rt: &Rt, r: D2D_RECT_F, rx: f32, ry: f32, cx: f32, cy: f32, s: &[(f32, u32, f32)]) -> ID2D1RadialGradientBrush {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let p = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
        center: v2(r.left + w * cx, r.top + h * cy),
        gradientOriginOffset: v2(0.0, 0.0),
        radiusX: w * rx,
        radiusY: h * ry,
    };
    unsafe { rt.CreateRadialGradientBrush(&p, None, &stops(rt, s)).expect("radial") }
}

/// A soft drop shadow under a rounded shape (stacked translucent outlines: no effects pipeline needed).
pub fn shadow(rt: &Rt, r: D2D_RECT_F, radius: f32, dy: f32, blur: f32, alpha: f32) {
    let steps = 10;
    let b = solid(rt, 0x000000, 0.0);
    for i in (1..=steps).rev() {
        let t = i as f32 / steps as f32;
        let a = alpha * (1.0 - t).powf(1.6) / steps as f32 * 2.2;
        unsafe {
            b.SetColor(&rgba(0x000000, a));
            let rr = inflate(D2D_RECT_F { top: r.top + dy, bottom: r.bottom + dy, ..r }, blur * t);
            rt.FillRoundedRectangle(&rrect(rr, radius + blur * t), &b);
        }
    }
}

/// `.fill-action`: the near-black pill lit from the top-right, with its 1px inner top highlight.
pub fn fill_action(rt: &Rt, r: D2D_RECT_F, radius: f32) {
    let g = linear(rt, r, 223.0, &[(0.0, CHIP, 1.0), (0.44, CHIP, 1.0), (0.73, 0x0e0e0e, 1.0), (1.0, RAISED, 1.0)]);
    unsafe { rt.FillRoundedRectangle(&rrect(r, radius), &g) };
}

/// `.fill-panel`: dark at the left edge, lifting toward the right.
pub fn fill_panel(rt: &Rt, r: D2D_RECT_F, radius: f32) {
    let g = linear(rt, r, 100.0, &[(0.0, SURFACE, 1.0), (0.55, RAISED, 1.0), (1.0, RAISED2, 1.0)]);
    unsafe { rt.FillRoundedRectangle(&rrect(r, radius), &g) };
}

/// `.stroke-lit`: a 1px white hairline with its hot spot at the top centre, fading to almost nothing.
pub fn stroke_lit(rt: &Rt, r: D2D_RECT_F, radius: f32, strength: f32) {
    let inner = inflate(r, -0.5);
    let g = radial(
        rt,
        r,
        1.4,
        1.2,
        0.5,
        0.0,
        &[(0.0, 0xffffff, 0.22 * strength), (0.45, 0xffffff, 0.07 * strength), (1.0, 0xffffff, 0.03 * strength)],
    );
    unsafe { rt.DrawRoundedRectangle(&rrect(inner, radius - 0.5), &g, 1.0, None) };
}

/// `.bg-orb-tilt`: the aurora orb finish (periwinkle band over a tan/cyan/navy sphere).
pub fn orb_tilt(rt: &Rt, r: D2D_RECT_F, radius: f32) {
    let rr = rrect(r, radius);
    let base = radial(rt, r, 0.69, 2.27, 0.22, 0.70, &[(0.0, 0xa5c7c9, 1.0), (0.45, 0xa1745b, 1.0), (1.0, 0x2d2d50, 1.0)]);
    let band = linear(
        rt,
        r,
        154.0,
        &[(0.04, 0x6a8efe, 0.0), (0.19, 0x6a8efe, 0.45), (0.35, 0x6a8efe, 1.0), (0.52, 0x6a8efe, 0.45), (0.67, 0x6a8efe, 0.0)],
    );
    unsafe {
        rt.FillRoundedRectangle(&rr, &base);
        rt.FillRoundedRectangle(&rr, &band);
    }
}

/// The orb's glow: `shadow-[0_1px_26px_rgba(100,123,176,0.5)]`.
pub fn orb_glow(rt: &Rt, r: D2D_RECT_F, radius: f32, scale: f32) {
    let steps = 8;
    let b = solid(rt, 0x647bb0, 0.0);
    for i in (1..=steps).rev() {
        let t = i as f32 / steps as f32;
        unsafe {
            b.SetColor(&rgba(0x647bb0, 0.5 * (1.0 - t) / steps as f32 * 2.0));
            let rr = inflate(D2D_RECT_F { top: r.top + scale, bottom: r.bottom + scale, ..r }, 13.0 * scale * t);
            rt.FillRoundedRectangle(&rrect(rr, radius + 13.0 * scale * t), &b);
        }
    }
}

pub fn text(rt: &Rt, kit: &Kit, s: &str, r: D2D_RECT_F, px: f32, weight: i32, color: u32, alpha: f32, centered: bool) {
    let f = kit.format(px, weight, centered);
    let b = solid(rt, color, alpha);
    let w = wide(s);
    unsafe {
        rt.DrawText(&w, &f, &r, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }
}

/// Draws a phosphor icon (256-unit path) as a filled glyph of `size` pixels at (x, y).
pub fn icon(rt: &Rt, kit: &Kit, name: &'static str, x: f32, y: f32, size: f32, color: u32, alpha: f32) {
    let Some(g) = kit.icon(name) else { return };
    let b = solid(rt, color, alpha);
    let s = size / 256.0;
    unsafe {
        let mut old = Matrix3x2::identity();
        rt.GetTransform(&mut old);
        let m = Matrix3x2 { M11: s * old.M11, M12: 0.0, M21: 0.0, M22: s * old.M22, M31: old.M31 + x * old.M11, M32: old.M32 + y * old.M22 };
        rt.SetTransform(&m);
        rt.FillGeometry(&g, &b, None);
        rt.SetTransform(&old);
    }
}

// ── SVG path data → Direct2D geometry ─────────────────────────────────────────────────────────────────────

struct Tok<'a> {
    s: &'a [u8],
    i: usize,
}

impl Tok<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') {
            self.i += 1;
        }
    }
    fn cmd(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }
    fn at_number(&mut self) -> bool {
        self.skip();
        matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit() || *c == b'-' || *c == b'+' || *c == b'.')
    }
    fn num(&mut self) -> f32 {
        self.skip();
        let start = self.i;
        let mut seen_dot = false;
        let mut seen_e = false;
        if matches!(self.s.get(self.i), Some(b'-') | Some(b'+')) {
            self.i += 1;
        }
        while let Some(&c) = self.s.get(self.i) {
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !seen_dot && !seen_e {
                seen_dot = true;
                self.i += 1;
            } else if (c == b'e' || c == b'E') && !seen_e {
                seen_e = true;
                self.i += 1;
                if matches!(self.s.get(self.i), Some(b'-') | Some(b'+')) {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.s[start..self.i]).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0)
    }
    fn flag(&mut self) -> bool {
        self.skip();
        let c = self.s.get(self.i).copied().unwrap_or(b'0');
        self.i += 1;
        c == b'1'
    }
}

pub fn svg_path(f: &ID2D1Factory, d: &str) -> windows::core::Result<ID2D1PathGeometry> {
    unsafe {
        let geo = f.CreatePathGeometry()?;
        let sink = geo.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        let mut t = Tok { s: d.as_bytes(), i: 0 };
        let (mut cx, mut cy) = (0f32, 0f32);
        let (mut sx, mut sy) = (0f32, 0f32);
        let mut last_ctrl: Option<(f32, f32)> = None;
        let mut open = false;
        let mut cmd = b'M';
        loop {
            if let Some(c) = t.cmd() {
                cmd = c;
            } else if !t.at_number() {
                break;
            }
            let rel = cmd.is_ascii_lowercase();
            let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
            let ensure = |open: &mut bool, x: f32, y: f32| {
                if !*open {
                    sink.BeginFigure(v2(x, y), D2D1_FIGURE_BEGIN_FILLED);
                    *open = true;
                }
            };
            match cmd.to_ascii_uppercase() {
                b'M' => {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    }
                    cx = ox + t.num();
                    cy = oy + t.num();
                    sx = cx;
                    sy = cy;
                    sink.BeginFigure(v2(cx, cy), D2D1_FIGURE_BEGIN_FILLED);
                    open = true;
                    cmd = if rel { b'l' } else { b'L' };
                    last_ctrl = None;
                }
                b'L' => {
                    ensure(&mut open, cx, cy);
                    cx = ox + t.num();
                    cy = oy + t.num();
                    sink.AddLine(v2(cx, cy));
                    last_ctrl = None;
                }
                b'H' => {
                    ensure(&mut open, cx, cy);
                    cx = ox + t.num();
                    sink.AddLine(v2(cx, cy));
                    last_ctrl = None;
                }
                b'V' => {
                    ensure(&mut open, cx, cy);
                    cy = oy + t.num();
                    sink.AddLine(v2(cx, cy));
                    last_ctrl = None;
                }
                b'C' | b'S' => {
                    ensure(&mut open, cx, cy);
                    let (x1, y1) = if cmd.to_ascii_uppercase() == b'C' {
                        (ox + t.num(), oy + t.num())
                    } else {
                        match last_ctrl {
                            Some((lx, ly)) => (2.0 * cx - lx, 2.0 * cy - ly),
                            None => (cx, cy),
                        }
                    };
                    let (x2, y2) = (ox + t.num(), oy + t.num());
                    let (x, y) = (ox + t.num(), oy + t.num());
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(x1, y1), point2: v2(x2, y2), point3: v2(x, y) });
                    last_ctrl = Some((x2, y2));
                    cx = x;
                    cy = y;
                }
                b'Q' | b'T' => {
                    ensure(&mut open, cx, cy);
                    let (x1, y1) = if cmd.to_ascii_uppercase() == b'Q' {
                        (ox + t.num(), oy + t.num())
                    } else {
                        match last_ctrl {
                            Some((lx, ly)) => (2.0 * cx - lx, 2.0 * cy - ly),
                            None => (cx, cy),
                        }
                    };
                    let (x, y) = (ox + t.num(), oy + t.num());
                    sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: v2(x1, y1), point2: v2(x, y) });
                    last_ctrl = Some((x1, y1));
                    cx = x;
                    cy = y;
                }
                b'A' => {
                    ensure(&mut open, cx, cy);
                    let rx = t.num().abs();
                    let ry = t.num().abs();
                    let rot = t.num();
                    let large = t.flag();
                    let sweep = t.flag();
                    let (x, y) = (ox + t.num(), oy + t.num());
                    if rx == 0.0 || ry == 0.0 {
                        sink.AddLine(v2(x, y));
                    } else {
                        sink.AddArc(&D2D1_ARC_SEGMENT {
                            point: v2(x, y),
                            size: D2D_SIZE_F { width: rx, height: ry },
                            rotationAngle: rot,
                            sweepDirection: if sweep { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE },
                            arcSize: if large { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                        });
                    }
                    cx = x;
                    cy = y;
                    last_ctrl = None;
                }
                b'Z' => {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                    cx = sx;
                    cy = sy;
                    last_ctrl = None;
                    // A command letter must follow; avoid looping on stray numbers.
                    if t.at_number() {
                        cmd = b'L';
                    }
                }
                _ => break,
            }
        }
        if open {
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close()?;
        Ok(geo)
    }
}

// ── layered (per-pixel alpha) windows: the toast and the recording bar ─────────────────────────────────────

pub struct Layered {
    pub w: i32,
    pub h: i32,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    rt: ID2D1DCRenderTarget,
}

impl Layered {
    pub fn new(kit: &Kit, w: i32, h: i32) -> windows::core::Result<Self> {
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(dc, bmp.into());
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = kit.d2d.CreateDCRenderTarget(&props)?;
            Ok(Layered { w, h, dc, bmp, old, rt })
        }
    }

    /// The render target, for creating bitmaps that later frames draw.
    pub fn target(&self) -> Rt {
        self.rt.cast().expect("render target")
    }

    /// Draws a frame and shows it on `hwnd` at screen position (x, y) with an overall opacity.
    pub fn present(&self, hwnd: HWND, x: i32, y: i32, opacity: f32, draw: impl FnOnce(&Rt)) {
        unsafe {
            let r = RECT { left: 0, top: 0, right: self.w, bottom: self.h };
            if self.rt.BindDC(self.dc, &r).is_err() {
                return;
            }
            self.rt.BeginDraw();
            self.rt.Clear(Some(&rgba(0, 0.0)));
            let rt: Rt = self.rt.cast().expect("render target");
            draw(&rt);
            let _ = self.rt.EndDraw(None, None);
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0) as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let pos = POINT { x, y };
            let size = SIZE { cx: self.w, cy: self.h };
            let src = POINT { x: 0, y: 0 };
            let _ = UpdateLayeredWindow(hwnd, None, Some(&pos), Some(&size), Some(self.dc), Some(&src), Default::default(), Some(&blend), ULW_ALPHA);
        }
    }
}

impl Drop for Layered {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Draws into an off-screen bitmap and writes it as a PNG (previews of the native surfaces, no window needed).
pub fn render_to_png(kit: &Kit, w: u32, h: u32, path: &std::path::Path, draw: impl FnOnce(&Rt)) -> Result<(), String> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("WIC: {e}"))?;
        let bmp = wic
            .CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
            .map_err(|e| e.to_string())?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = kit.d2d.CreateWicBitmapRenderTarget(&bmp, &props).map_err(|e| e.to_string())?;
        rt.BeginDraw();
        rt.Clear(Some(&rgba(0, 0.0)));
        draw(&rt);
        rt.EndDraw(None, None).map_err(|e| e.to_string())?;
        drop(rt);
        let lock = bmp
            .Lock(&WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 }, WICBitmapLockRead.0 as u32)
            .map_err(|e| e.to_string())?;
        let stride = lock.GetStride().map_err(|e| e.to_string())? as usize;
        let mut size = 0u32;
        let mut data = std::ptr::null_mut();
        lock.GetDataPointer(&mut size, &mut data).map_err(|e| e.to_string())?;
        let src = std::slice::from_raw_parts(data, size as usize);
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            for px in src[y * stride..y * stride + w as usize * 4].chunks_exact(4) {
                let a = px[3] as u32;
                let un = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a / 2) / a).min(255) as u8 };
                bgra.extend_from_slice(&[un(px[0]), un(px[1]), un(px[2]), px[3]]);
            }
        }
        drop(lock);
        let png = crate::image::encode_png(&bgra, w, h, true)?;
        std::fs::write(path, png).map_err(|e| e.to_string())
    }
}

/// A bitmap for a render target from top-down BGRA pixels (opaque or premultiplied).
pub fn bitmap(rt: &Rt, w: u32, h: u32, bgra: &[u8], opaque: bool) -> Option<ID2D1Bitmap> {
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: if opaque { D2D1_ALPHA_MODE_IGNORE } else { D2D1_ALPHA_MODE_PREMULTIPLIED },
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    unsafe {
        rt.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(bgra.as_ptr() as *const _), w * 4, &props).ok()
    }
}
