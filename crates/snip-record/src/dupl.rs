//! DXGI Desktop Duplication of one monitor: the desktop image the compositor already has, with the mouse
//! pointer drawn on top here (on the GPU).
//!
//! Why not Windows.Graphics.Capture: while any WGC capture runs, Windows switches the real on-screen pointer
//! to a software pointer drawn by the compositor (Microsoft, robmikh: "we force the software cursor when
//! capture is on", still the case in 2026). The pointer then moves only when the compositor gets a frame out,
//! so it skips frames as soon as the GPU is busy, and a pointer over a fullscreen game makes Windows compose
//! the game instead of flipping it. Instant replay keeps a capture running all day, so the whole PC felt laggy.
//! Desktop Duplication leaves the hardware pointer alone (it reports the pointer separately instead).

use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{s, w, Interface, HRESULT, PCSTR};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

use crate::capture::{Held, Latest};
use crate::gpu::{self, Gpu};
use crate::util::{Context, Result};

/// The duplication of the output (monitor) `monitor`, or the one named `name`, of the device's own GPU.
fn open(gpu: &Gpu, monitor: HMONITOR, name: Option<&[u16; 32]>) -> Result<(IDXGIOutputDuplication, HMONITOR, [u16; 32])> {
    unsafe {
        let adapter = gpu.device.cast::<IDXGIDevice>()?.GetAdapter().ctx("the GPU")?;
        let mut found = None;
        let mut i = 0;
        while let Ok(out) = adapter.EnumOutputs(i) {
            i += 1;
            let Ok(d) = out.GetDesc() else { continue };
            if d.Monitor == monitor || name == Some(&d.DeviceName) {
                found = Some((out, d));
                break;
            }
        }
        let (out, desc) = found.ok_or("the monitor is not on the GPU Snip records with")?;
        // DuplicateOutput1 is the one per-monitor-DPI-aware apps (Snip) may use; the older call for the others.
        let dupl = match out.cast::<IDXGIOutput5>().and_then(|o| o.DuplicateOutput1(&gpu.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])) {
            Ok(d) => d,
            Err(_) => out.cast::<IDXGIOutput1>()?.DuplicateOutput(&gpu.device).ctx("desktop duplication")?,
        };
        let dd = dupl.GetDesc();
        if dd.DesktopImageInSystemMemory.as_bool() {
            return Err("the desktop image is in system memory".into());
        }
        if dd.Rotation != DXGI_MODE_ROTATION_IDENTITY && dd.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
            return Err("the monitor is rotated".into());
        }
        Ok((dupl, desc.Monitor, desc.DeviceName))
    }
}

/// Our copy of the desktop, with the pointer drawn on it: what the converter and the poster read.
struct Canvas {
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    size: (u32, u32),
    format: DXGI_FORMAT,
}

impl Canvas {
    fn new(gpu: &Gpu, size: (u32, u32), format: DXGI_FORMAT) -> Result<Canvas> {
        let bind = D3D11_BIND_FLAG(D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0);
        let tex = gpu::texture(gpu, size.0, size.1, format, bind)?;
        let mut rtv = None;
        unsafe { gpu.device.CreateRenderTargetView(&tex, None, Some(&mut rtv)) }.ctx("desktop copy view")?;
        Ok(Canvas { tex, rtv: rtv.ok_or("no desktop copy view")?, size, format })
    }
}

/// Number of desktop canvases in the ring. Triple buffering lets `CopyResource(&canvases[next], &src)` execute
/// immediately without stalling DWM's shared surface behind the previous frame's `VideoProcessorBlt`.
const CANVASES: usize = 3;
/// Cached uploaded pointer shapes (arrow, I-beam, hand, resize…): avoids `CreateTexture2D` on every hover change.
const SHAPE_CACHE_MAX: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShapeKey {
    kind: u32,
    w: u32,
    h: u32,
    pitch: u32,
    len: usize,
    hash: u64,
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The pointer's picture as two layers: what is painted over the desktop (premultiplied), and what inverts it
/// (the XOR parts of monochrome and masked-colour pointers, e.g. the text I-beam).
struct Shape {
    w: u32,
    h: u32,
    over: Option<ID3D11ShaderResourceView>,
    invert: Option<ID3D11ShaderResourceView>,
}

#[derive(Default)]
struct Pointer {
    visible: bool,
    /// Top-left corner of the shape, relative to the monitor.
    pos: POINT,
    shape: Option<Arc<Shape>>,
    shape_key: Option<ShapeKey>,
    buf: Vec<u8>,
}

/// Small saved rectangle of the desktop pixels under the drawn pointer, so mouse-only moves restore just a tiny
/// ~4 KB patch instead of copying the entire 8 MB desktop surface (and never touch DXGI's stale surface when
/// `LastPresentTime == 0`).
#[derive(Default)]
struct CursorBackup {
    tex: Option<ID3D11Texture2D>,
    cap: (u32, u32),
    format: DXGI_FORMAT,
    /// (x, y, w, h) on `canvases[cur_canvas].tex` that was backed up at (0, 0, w, h) of `tex`.
    saved: Option<(u32, u32, u32, u32)>,
}

impl CursorBackup {
    fn ensure(&mut self, gpu: &Gpu, w: u32, h: u32, format: DXGI_FORMAT) -> Result<&ID3D11Texture2D> {
        if self.tex.is_none() || self.cap.0 < w || self.cap.1 < h || self.format != format {
            let cw = w.max(64).max(self.cap.0);
            let ch = h.max(64).max(self.cap.1);
            self.tex = Some(gpu::texture(gpu, cw, ch, format, D3D11_BIND_FLAG(0))?);
            self.cap = (cw, ch);
            self.format = format;
            self.saved = None;
        }
        Ok(self.tex.as_ref().expect("created above"))
    }
}

pub struct Duplication {
    gpu: Arc<Gpu>,
    monitor: HMONITOR,
    /// The output's name (\\.\DISPLAY1): finds it again when the monitor's handle changed.
    name: [u16; 32],
    /// None while it has to be opened again (a mode change, the secure desktop, a fullscreen switch).
    dupl: Option<IDXGIOutputDuplication>,
    frame_held: bool,
    retry_at: Instant,
    canvases: Vec<Canvas>,
    cur_canvas: usize,
    backup: CursorBackup,
    pointer: Pointer,
    shape_cache: Vec<(ShapeKey, Arc<Shape>)>,
    /// Draws the pointer (None: cursor capture is off).
    painter: Option<Painter>,
    pub latest: Arc<Latest>,
}

// D3D11/DXGI objects are free-threaded and the device is multithread-protected; one thread uses it at a time.
unsafe impl Send for Duplication {}

impl Duplication {
    /// Opens the duplication and takes the first picture (the whole desktop comes at once).
    pub fn start(gpu: &Arc<Gpu>, monitor: HMONITOR, cursor: bool) -> Result<Duplication> {
        let t = Instant::now();
        // Opening fails for a moment around a display mode change or a fullscreen switch.
        let (dupl, monitor, name) = loop {
            match open(gpu, monitor, None) {
                Ok(o) => break o,
                Err(e) if t.elapsed() > Duration::from_millis(1500) => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        let painter = if cursor {
            match Painter::new(gpu) {
                Ok(p) => Some(p),
                Err(e) => {
                    log::warn!("the mouse pointer won't be in the video: {e}");
                    None
                }
            }
        } else {
            None
        };
        let mut d = Duplication {
            gpu: gpu.clone(),
            monitor,
            name,
            dupl: Some(dupl),
            frame_held: false,
            retry_at: Instant::now(),
            canvases: Vec::new(),
            cur_canvas: 0,
            backup: CursorBackup::default(),
            pointer: Pointer::default(),
            shape_cache: Vec::new(),
            painter,
            latest: Arc::new(Latest::default()),
        };
        while d.latest.seq.load(Ordering::Acquire) == 0 {
            if t.elapsed() > Duration::from_millis(2000) {
                return Err("desktop duplication delivered no picture".into());
            }
            if d.dupl.is_none() {
                std::thread::sleep(Duration::from_millis(50)); // lost again: it reopens every 250 ms
            }
            d.poll_wait(100)?;
        }
        if cfg!(debug_assertions) && std::env::var_os("SNIP_TRACE").is_some() {
            let p = &d.pointer;
            eprintln!(
                "[snip-record] duplication: {:?}, pointer visible={} at {:?}, shape={:?}",
                d.size(),
                p.visible,
                (p.pos.x, p.pos.y),
                p.shape.as_ref().map(|s| (s.w, s.h, s.over.is_some(), s.invert.is_some()))
            );
        }
        Ok(d)
    }

    /// The size of the newest picture.
    pub fn size(&self) -> (u32, u32) {
        self.canvases.get(self.cur_canvas).map(|c| c.size).unwrap_or((0, 0))
    }

    /// Takes what changed since the last call, without waiting. A new picture bumps `latest.seq`.
    /// Errors only when this session can't go on (the GPU was reset).
    pub fn poll(&mut self) -> Result<()> {
        self.poll_wait(0)
    }

    fn poll_wait(&mut self, timeout_ms: u32) -> Result<()> {
        let dupl = match &self.dupl {
            Some(d) => d.clone(),
            None => {
                if Instant::now() < self.retry_at {
                    return Ok(());
                }
                match open(&self.gpu, self.monitor, Some(&self.name)) {
                    Ok((d, monitor, _)) => {
                        self.monitor = monitor;
                        self.dupl = Some(d.clone());
                        d
                    }
                    Err(_) => {
                        self.retry_at = Instant::now() + Duration::from_millis(250);
                        return Ok(());
                    }
                }
            }
        };
        // While we hold a frame DXGI can track desktop updates without copying each one.
        if std::mem::take(&mut self.frame_held) {
            if let Err(e) = unsafe { dupl.ReleaseFrame() } {
                return self.lost(e);
            }
        }
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res = None;
        if let Err(e) = unsafe { dupl.AcquireNextFrame(timeout_ms, &mut info, &mut res) } {
            return self.lost(e);
        }

        self.frame_held = true;
        let mut raw_shape: Option<(DXGI_OUTDUPL_POINTER_SHAPE_INFO, usize)> = None;
        if info.PointerShapeBufferSize > 0 && self.painter.is_some() {
            let sz = info.PointerShapeBufferSize;
            if self.pointer.buf.len() < sz as usize {
                self.pointer.buf.resize(sz as usize, 0);
            }
            let mut needed = 0u32;
            let mut si = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            match unsafe { dupl.GetFramePointerShape(sz, self.pointer.buf.as_mut_ptr() as *mut c_void, &mut needed, &mut si) } {
                Ok(()) => raw_shape = Some((si, (needed as usize).min(self.pointer.buf.len()))),
                Err(e) => log::debug!("pointer shape: {e}"),
            }
        }

        let desktop_changed = info.LastPresentTime != 0 || self.canvases.is_empty();
        let copy_res = if desktop_changed {
            match res.take() {
                Some(r) => self.copy_desktop(r),
                None => Ok(false),
            }
        } else {
            drop(res);
            Ok(false)
        };

        let copied = copy_res?;
        self.finish_frame(&info, raw_shape, copied)
    }

    /// Nothing new, or the duplication has to be opened again (the last picture stays meanwhile).
    fn lost(&mut self, e: windows::core::Error) -> Result<()> {
        if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
            return Ok(());
        }
        if unsafe { self.gpu.device.GetDeviceRemovedReason() }.is_err() {
            return Err(e.into());
        }
        self.dupl = None;
        self.frame_held = false;
        // Let Windows finish an Alt-Tab / fullscreen / mode transition before re-opening duplication.
        self.retry_at = Instant::now() + Duration::from_millis(100);
        Ok(())
    }

    /// Copies DWM's desktop texture into the next ring canvas and drops the DXGI resource immediately.
    fn copy_desktop(&mut self, res: IDXGIResource) -> Result<bool> {
        let src: ID3D11Texture2D = res.cast().ctx("desktop image")?;
        drop(res);
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut desc) };
        let size = (desc.Width, desc.Height);
        let need_alloc = self
            .canvases
            .first()
            .map(|c| c.size != size || c.format != desc.Format)
            .unwrap_or(true);
        if need_alloc {
            let mut ring = Vec::with_capacity(CANVASES);
            for _ in 0..CANVASES {
                ring.push(Canvas::new(&self.gpu, size, desc.Format)?);
            }
            self.canvases = ring;
            self.cur_canvas = 0;
        } else {
            self.cur_canvas = (self.cur_canvas + 1) % self.canvases.len();
        }
        let canvas = &self.canvases[self.cur_canvas];
        unsafe { self.gpu.context.CopyResource(&canvas.tex, &src) };
        drop(src);
        self.backup.saved = None;
        Ok(true)
    }

    /// Updates the cached pointer texture, draws the pointer, and publishes our private canvas.
    fn finish_frame(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        raw_shape: Option<(DXGI_OUTDUPL_POINTER_SHAPE_INFO, usize)>,
        copied: bool,
    ) -> Result<()> {
        let prev_vis = self.pointer.visible;
        let prev_pos = self.pointer.pos;
        if info.LastMouseUpdateTime != 0 {
            self.pointer.visible = info.PointerPosition.Visible.as_bool();
            if self.pointer.visible {
                self.pointer.pos = info.PointerPosition.Position;
            }
        }
        let mut new_shape = false;
        if let Some((si, n)) = raw_shape {
            match self.update_shape(&si, n) {
                Ok(changed) => new_shape = changed,
                Err(e) => log::debug!("pointer shape: {e}"),
            }
        }
        let pointer_changed = self.painter.is_some()
            && (new_shape
                || self.pointer.visible != prev_vis
                || (self.pointer.visible && (self.pointer.pos.x != prev_pos.x || self.pointer.pos.y != prev_pos.y)));

        if !copied && !pointer_changed {
            return Ok(());
        }
        let Some(canvas) = self.canvases.get(self.cur_canvas) else { return Ok(()) };

        if !copied {
            // Only the pointer changed: restore just the tiny patch under the previous cursor position.
            let restored = if let (Some((bx, by, bw, bh)), Some(btex)) = (self.backup.saved.take(), &self.backup.tex) {
                let src_box = D3D11_BOX { left: 0, top: 0, front: 0, right: bw, bottom: bh, back: 1 };
                unsafe {
                    self.gpu.context.CopySubresourceRegion(&canvas.tex, 0, bx, by, 0, btex, 0, Some(&src_box));
                }
                true
            } else {
                false
            };
            if !restored && !(self.pointer.visible && self.pointer.shape.is_some()) {
                return Ok(());
            }
        }

        if let (Some(painter), true, Some(shape)) = (&self.painter, self.pointer.visible, &self.pointer.shape) {
            let x0 = self.pointer.pos.x.clamp(0, canvas.size.0 as i32) as u32;
            let y0 = self.pointer.pos.y.clamp(0, canvas.size.1 as i32) as u32;
            let x1 = (self.pointer.pos.x + shape.w as i32).clamp(0, canvas.size.0 as i32) as u32;
            let y1 = (self.pointer.pos.y + shape.h as i32).clamp(0, canvas.size.1 as i32) as u32;
            if x1 > x0 && y1 > y0 {
                let (bw, bh) = (x1 - x0, y1 - y0);
                if let Ok(btex) = self.backup.ensure(&self.gpu, bw, bh, canvas.format) {
                    let src_box = D3D11_BOX { left: x0, top: y0, front: 0, right: x1, bottom: y1, back: 1 };
                    unsafe {
                        self.gpu.context.CopySubresourceRegion(btex, 0, 0, 0, 0, &canvas.tex, 0, Some(&src_box));
                    }
                    self.backup.saved = Some((x0, y0, bw, bh));
                }
                painter.draw(&canvas.rtv, self.pointer.pos, shape);
            }
        }

        if copied {
            *self.latest.held.lock() = Some(Held::texture(canvas.tex.clone(), canvas.size));
        }
        self.latest.seq.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Resolves a pointer shape from the small LRU cache or uploads it once; returns whether the active shape changed.
    fn update_shape(&mut self, si: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, len: usize) -> Result<bool> {
        let bytes = &self.pointer.buf[..len];
        let key = ShapeKey { kind: si.Type, w: si.Width, h: si.Height, pitch: si.Pitch, len, hash: fnv1a64(bytes) };
        if self.pointer.shape_key == Some(key) {
            return Ok(false);
        }
        if let Some(pos) = self.shape_cache.iter().position(|(k, _)| *k == key) {
            let entry = self.shape_cache.remove(pos);
            let shape = entry.1.clone();
            self.shape_cache.push(entry);
            self.pointer.shape = Some(shape);
            self.pointer.shape_key = Some(key);
            return Ok(true);
        }
        let layers = layers(si, bytes).ok_or("unsupported pointer shape")?;
        let shape = Arc::new(layers.upload(&self.gpu)?);
        if self.shape_cache.len() >= SHAPE_CACHE_MAX {
            self.shape_cache.remove(0);
        }
        self.shape_cache.push((key, shape.clone()));
        self.pointer.shape = Some(shape);
        self.pointer.shape_key = Some(key);
        Ok(true)
    }
}

/// A pointer shape as BGRA pictures (premultiplied): painted over, and inverting.
#[derive(Debug, PartialEq)]
struct Layers {
    w: u32,
    h: u32,
    over: Option<Vec<u8>>,
    invert: Option<Vec<u8>>,
}

/// Splits a Desktop Duplication pointer shape into the two layers (monochrome: AND + XOR masks; colour: BGRA
/// with alpha; masked colour: BGRA where alpha 0xFF means XOR with the screen).
fn layers(si: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, buf: &[u8]) -> Option<Layers> {
    let kind = DXGI_OUTDUPL_POINTER_SHAPE_TYPE(si.Type as i32);
    let mono = kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME;
    if !mono && kind != DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR && kind != DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR {
        return None;
    }
    let (w, h) = (si.Width as usize, if mono { si.Height as usize / 2 } else { si.Height as usize });
    let pitch = si.Pitch as usize;
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return None;
    }
    let mut over = vec![0u8; w * h * 4];
    let mut invert = vec![0u8; w * h * 4];
    let (mut any_over, mut any_invert) = (false, false);
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            if mono {
                let bit = |row: usize| buf.get(row * pitch + x / 8).map(|b| (b >> (7 - x % 8)) & 1);
                match (bit(y)?, bit(y + h)?) {
                    (0, 0) => over[o..o + 4].copy_from_slice(&[0, 0, 0, 255]),
                    (0, _) => over[o..o + 4].copy_from_slice(&[255, 255, 255, 255]),
                    (_, 1) => invert[o..o + 4].copy_from_slice(&[255, 255, 255, 255]),
                    _ => continue,
                }
            } else {
                let p = buf.get(y * pitch + x * 4..y * pitch + x * 4 + 4)?;
                let (b, g, r, a) = (p[0], p[1], p[2], p[3]);
                if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR {
                    if a == 0 {
                        continue;
                    }
                    let pm = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
                    over[o..o + 4].copy_from_slice(&[pm(b), pm(g), pm(r), a]);
                } else if a == 0 {
                    over[o..o + 4].copy_from_slice(&[b, g, r, 255]);
                } else if (b | g | r) != 0 {
                    invert[o..o + 4].copy_from_slice(&[b, g, r, 255]);
                } else {
                    continue; // XOR with black: no change
                }
            }
            if over[o + 3] != 0 {
                any_over = true;
            } else {
                any_invert = true;
            }
        }
    }
    Some(Layers { w: w as u32, h: h as u32, over: any_over.then_some(over), invert: any_invert.then_some(invert) })
}

impl Layers {
    fn upload(&self, gpu: &Gpu) -> Result<Shape> {
        let up = |px: &Option<Vec<u8>>| -> Result<Option<ID3D11ShaderResourceView>> {
            let Some(px) = px else { return Ok(None) };
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.w,
                Height: self.h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let data = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const c_void, SysMemPitch: self.w * 4, SysMemSlicePitch: 0 };
            unsafe {
                let mut tex = None;
                gpu.device.CreateTexture2D(&desc, Some(&data), Some(&mut tex)).ctx("pointer texture")?;
                let tex = tex.ok_or("no pointer texture")?;
                let mut srv = None;
                gpu.device.CreateShaderResourceView(&tex, None, Some(&mut srv)).ctx("pointer view")?;
                Ok(srv)
            }
        };
        Ok(Shape { w: self.w, h: self.h, over: up(&self.over)?, invert: up(&self.invert)? })
    }
}

// ── drawing the pointer ─────────────────────────────────────────────────────────────────────────────────────

/// One textured quad that fills the viewport (no vertex buffer: the corners come from the vertex index). The
/// viewport is set to the pointer's rectangle, so texels map 1:1 to pixels.
const SHADER: &str = r#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint id : SV_VertexID) {
    V o;
    o.uv = float2(id & 1, id >> 1);
    o.pos = float4(o.uv.x * 2 - 1, 1 - o.uv.y * 2, 0, 1);
    return o;
}
float4 ps(V i) : SV_Target { return tex.Sample(smp, i.uv); }
"#;

type D3DCompileFn = unsafe extern "system" fn(
    *const c_void,
    usize,
    PCSTR,
    *const c_void,
    *mut c_void,
    PCSTR,
    PCSTR,
    u32,
    u32,
    *mut *mut c_void,
    *mut *mut c_void,
) -> HRESULT;

/// Compiles one entry point with the system's d3dcompiler_47.dll (part of Windows).
fn compile(entry: PCSTR, target: PCSTR) -> std::result::Result<Vec<u8>, String> {
    unsafe {
        let lib = LoadLibraryExW(w!("d3dcompiler_47.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(|e| format!("d3dcompiler_47.dll: {e}"))?;
        let f = GetProcAddress(lib, s!("D3DCompile")).ok_or("D3DCompile is missing")?;
        let f: D3DCompileFn = std::mem::transmute(f);
        let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
        let hr = f(
            SHADER.as_ptr() as *const c_void,
            SHADER.len(),
            PCSTR::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            entry,
            target,
            0,
            0,
            &mut code,
            &mut errors,
        );
        let errors = (!errors.is_null()).then(|| ID3DBlob::from_raw(errors));
        let code = (!code.is_null()).then(|| ID3DBlob::from_raw(code));
        match code {
            Some(code) if hr.is_ok() => {
                Ok(std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()).to_vec())
            }
            _ => {
                let msg = errors
                    .map(|b| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned())
                    .unwrap_or_default();
                Err(format!("pointer shader: {} {msg}", hr.message()))
            }
        }
    }
}

/// The compiled shaders, once per run.
fn shaders() -> std::result::Result<&'static (Vec<u8>, Vec<u8>), String> {
    static CODE: OnceLock<std::result::Result<(Vec<u8>, Vec<u8>), String>> = OnceLock::new();
    CODE.get_or_init(|| Ok((compile(s!("vs"), s!("vs_4_0"))?, compile(s!("ps"), s!("ps_4_0"))?)))
        .as_ref()
        .map_err(|e| e.clone())
}

struct Painter {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    over: ID3D11BlendState,
    invert: ID3D11BlendState,
    sampler: ID3D11SamplerState,
    raster: ID3D11RasterizerState,
    ctx: ID3D11DeviceContext,
    lock: ID3D11Multithread,
}

impl Painter {
    fn new(gpu: &Gpu) -> Result<Painter> {
        let (vs_code, ps_code) = shaders().map_err(crate::util::Error)?;
        unsafe {
            let dev = &gpu.device;
            let mut vs = None;
            dev.CreateVertexShader(vs_code, None::<&ID3D11ClassLinkage>, Some(&mut vs)).ctx("pointer vertex shader")?;
            let mut ps = None;
            dev.CreatePixelShader(ps_code, None::<&ID3D11ClassLinkage>, Some(&mut ps)).ctx("pointer pixel shader")?;

            let blend = |src: D3D11_BLEND, dst: D3D11_BLEND, src_a: D3D11_BLEND, dst_a: D3D11_BLEND| -> Result<ID3D11BlendState> {
                let mut d = D3D11_BLEND_DESC::default();
                d.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                    BlendEnable: true.into(),
                    SrcBlend: src,
                    DestBlend: dst,
                    BlendOp: D3D11_BLEND_OP_ADD,
                    SrcBlendAlpha: src_a,
                    DestBlendAlpha: dst_a,
                    BlendOpAlpha: D3D11_BLEND_OP_ADD,
                    RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
                };
                let mut b = None;
                dev.CreateBlendState(&d, Some(&mut b)).ctx("pointer blend state")?;
                Ok(b.ok_or("no blend state")?)
            };
            // Premultiplied "over"; and src*(1-dst) + dst*(1-src), which inverts where the layer is white (XOR).
            let over = blend(D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA)?;
            let invert = blend(D3D11_BLEND_INV_DEST_COLOR, D3D11_BLEND_INV_SRC_COLOR, D3D11_BLEND_ZERO, D3D11_BLEND_ONE)?;

            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_POINT,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: D3D11_FLOAT32_MAX,
            };
            let mut sampler = None;
            dev.CreateSamplerState(&sd, Some(&mut sampler)).ctx("pointer sampler")?;
            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut raster = None;
            dev.CreateRasterizerState(&rd, Some(&mut raster)).ctx("pointer rasterizer")?;

            let lock: ID3D11Multithread = gpu.device.cast().ctx("ID3D11Multithread")?;
            let vs = vs.ok_or("no vertex shader")?;
            let ps = ps.ok_or("no pixel shader")?;
            let sampler = sampler.ok_or("no sampler")?;
            let raster = raster.ok_or("no rasterizer state")?;
            Ok(Painter { vs, ps, over, invert, sampler, raster, ctx: gpu.context.clone(), lock })
        }
    }

    /// Paints the pointer (top-left corner at `pos`) onto the canvas without SwapDeviceContextState overhead.
    /// Nothing else on `gpu.context` uses the 3D graphics pipeline (Converter/Poster use ID3D11VideoContext,
    /// and NVENC uses IMFDXGIDeviceManager), so binding the 6 tiny states directly avoids 480 driver state flushes/sec.
    fn draw(&self, rtv: &ID3D11RenderTargetView, pos: POINT, shape: &Shape) {
        let c = &self.ctx;
        unsafe {
            self.lock.Enter();
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.vs, None);
            c.PSSetShader(&self.ps, None);
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.RSSetState(&self.raster);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: pos.x as f32,
                TopLeftY: pos.y as f32,
                Width: shape.w as f32,
                Height: shape.h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            c.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None::<&ID3D11DepthStencilView>);
            for (layer, blend) in [(&shape.over, &self.over), (&shape.invert, &self.invert)] {
                if let Some(srv) = layer {
                    c.OMSetBlendState(blend, None, u32::MAX);
                    c.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
                    c.Draw(4, 0);
                }
            }
            // Release all resource references so nothing stays bound across canvas/converter transitions.
            c.PSSetShaderResources(0, Some(&[None]));
            c.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            self.lock.Leave();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE, w: u32, h: u32, pitch: u32) -> DXGI_OUTDUPL_POINTER_SHAPE_INFO {
        DXGI_OUTDUPL_POINTER_SHAPE_INFO { Type: kind.0 as u32, Width: w, Height: h, Pitch: pitch, HotSpot: POINT::default() }
    }

    #[test]
    fn monochrome_masks_split_into_paint_and_invert() {
        // 4x1 pointer, pitch 1: AND = 0011, XOR = 0101 → black, white, screen, inverted.
        let buf = [0b0011_0000u8, 0b0101_0000];
        let l = layers(&info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, 4, 2, 1), &buf).unwrap();
        assert_eq!((l.w, l.h), (4, 1));
        let over = l.over.unwrap();
        let invert = l.invert.unwrap();
        assert_eq!(&over[0..4], &[0, 0, 0, 255]);
        assert_eq!(&over[4..8], &[255, 255, 255, 255]);
        assert_eq!(&over[8..16], &[0; 8]);
        assert_eq!(&invert[0..12], &[0; 12]);
        assert_eq!(&invert[12..16], &[255, 255, 255, 255]);
    }

    #[test]
    fn colour_pointer_is_premultiplied() {
        let buf = [200u8, 100, 50, 128, 1, 2, 3, 0];
        let l = layers(&info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, 2, 1, 8), &buf).unwrap();
        assert!(l.invert.is_none());
        assert_eq!(l.over.unwrap(), vec![100, 50, 25, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn masked_colour_xor_black_is_transparent() {
        // replace (alpha 0), XOR white (alpha FF), XOR black (no change)
        let buf = [10u8, 20, 30, 0, 255, 255, 255, 255, 0, 0, 0, 255];
        let l = layers(&info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, 3, 1, 12), &buf).unwrap();
        let (over, invert) = (l.over.unwrap(), l.invert.unwrap());
        assert_eq!(&over[0..4], &[10, 20, 30, 255]);
        assert_eq!(&over[4..12], &[0; 8]);
        assert_eq!(&invert[4..8], &[255, 255, 255, 255]);
        assert_eq!(&invert[8..12], &[0; 4]);
    }

    #[test]
    fn short_buffers_are_rejected() {
        assert!(layers(&info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, 4, 4, 16), &[0u8; 20]).is_none());
        assert!(layers(&info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE(7), 4, 4, 16), &[0u8; 64]).is_none());
    }
}
