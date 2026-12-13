//! The D3D11 device and the GPU colour conversion: the captured BGRA desktop -> cropped, scaled NV12 frames
//! for the hardware encoder. Nothing here touches the CPU per frame.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{s, w, Interface};
use windows::Win32::Foundation::{HANDLE, HMODULE, LUID, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, DXGI_ERROR_WAS_STILL_DRAWING};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::util::{from_wide, Context, Result};

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub adapter: String,
    /// Which adapter the device runs on: the hardware encoder must be the one of this GPU.
    pub luid: LUID,
}

pub fn create_device() -> Result<Arc<Gpu>> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .ctx("creating the Direct3D 11 device")?;
    }
    let device: ID3D11Device = device.ok_or("no D3D11 device")?;
    let context: ID3D11DeviceContext = context.ok_or("no D3D11 context")?;
    // The capture callback, the converter and the encoder all use the immediate context from their own threads.
    let mt: ID3D11Multithread = device.cast().ctx("ID3D11Multithread")?;
    unsafe {
        let _ = mt.SetMultithreadProtected(true);
    }
    let desc = unsafe { device.cast::<IDXGIDevice>().and_then(|d| d.GetAdapter()).and_then(|a| a.GetDesc()) };
    let (adapter, luid) = match desc {
        Ok(d) => (from_wide(&d.Description), d.AdapterLuid),
        Err(_) => (String::new(), LUID::default()),
    };
    Ok(Arc::new(Gpu { device, context, adapter, luid }))
}

static SHARED: parking_lot::Mutex<Option<Arc<Gpu>>> = parking_lot::Mutex::new(None);

/// One device for the life of the app: making one costs 0.5–3.5 s on a busy PC, which would delay every
/// recording. While idle the app trims its working set, so the device's memory sits in the page file, not RAM.
/// Rebuilt after a driver reset.
pub fn shared_device() -> Result<Arc<Gpu>> {
    let mut g = SHARED.lock();
    if let Some(d) = g.as_ref() {
        if unsafe { d.device.GetDeviceRemovedReason() }.is_ok() {
            return Ok(d.clone());
        }
    }
    let d = create_device()?;
    *g = Some(d.clone());
    Ok(d)
}

static BOOSTED: AtomicUsize = AtomicUsize::new(0);

/// True when Windows Hardware-Accelerated GPU Scheduling (HAGS) is enabled (`HwSchMode == 2`).
/// Under HAGS on Windows 11, raising a background recorder's process GPU priority above Normal makes the
/// hardware GPU scheduler preempt desktop apps, browsers, and games (causing cursor & tab-switch stutter).
fn hags_enabled() -> bool {
    static HAGS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAGS.get_or_init(|| unsafe {
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
        let mut val = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let ok = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers"),
            w!("HwSchMode"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut u32 as *mut std::ffi::c_void),
            Some(&mut len),
        );
        ok.is_ok() && val == 2
    })
}

/// GPU scheduling priority of the whole process while it records. When software GPU scheduling is active,
/// Above Normal (3) keeps Snip's small jobs ahead of a 100%-loaded game without preempting DWM; under
/// Windows 11 HAGS, Normal (2) avoids hardware-scheduler preemption stutter against desktop apps and games.
pub struct GpuBoost(bool);

impl GpuBoost {
    pub fn new(on: bool) -> GpuBoost {
        if on && hags_enabled() {
            log::info!("HAGS enabled: keeping normal GPU scheduling priority to prevent desktop/app stutter");
            return GpuBoost(false);
        }
        if on && BOOSTED.fetch_add(1, Ordering::AcqRel) == 0 {
            if !set_process_gpu_priority(3) {
                log::warn!("could not raise the GPU priority");
            }
        }
        GpuBoost(on)
    }
}

impl Drop for GpuBoost {
    fn drop(&mut self) {
        if self.0 && BOOSTED.fetch_sub(1, Ordering::AcqRel) == 1 {
            set_process_gpu_priority(2);
        }
    }
}

/// D3DKMT_SCHEDULINGPRIORITYCLASS: 2 = normal, 3 = above normal, 4 = high, 5 = realtime.
fn set_process_gpu_priority(class: i32) -> bool {
    type SetClass = unsafe extern "system" fn(HANDLE, i32) -> i32;
    unsafe {
        let Ok(gdi) = LoadLibraryW(w!("gdi32.dll")) else { return false };
        let Some(f) = GetProcAddress(gdi, s!("D3DKMTSetProcessSchedulingPriorityClass")) else { return false };
        let f: SetClass = std::mem::transmute(f);
        f(GetCurrentProcess(), class) == 0
    }
}

/// The encoder's input textures (NV12, the output size).
pub fn targets(gpu: &Gpu, w: u32, h: u32, n: usize) -> Result<Vec<ID3D11Texture2D>> {
    (0..n).map(|_| texture(gpu, w, h, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)).collect()
}

pub fn texture(gpu: &Gpu, w: u32, h: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)) }.ctx("CreateTexture2D")?;
    Ok(tex.ok_or("no texture")?)
}

/// In-use flags of the encoder's input textures. A slot is taken by the converter and handed back by the
/// encoder (through Media Foundation's tracked-sample callback) when it has finished reading it.
pub struct Slots(Vec<AtomicBool>);

impl Slots {
    pub fn new(n: usize) -> Arc<Self> {
        Arc::new(Slots((0..n).map(|_| AtomicBool::new(false)).collect()))
    }
    pub fn take(&self) -> Option<usize> {
        self.0
            .iter()
            .position(|f| f.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_ok())
    }
    /// Takes this very slot if it is free (its picture is still the one last converted into it).
    pub fn take_exact(&self, i: usize) -> bool {
        self.0
            .get(i)
            .map(|f| f.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_ok())
            .unwrap_or(false)
    }
    pub fn give_back(&self, i: usize) {
        if let Some(f) = self.0.get(i) {
            f.store(false, Ordering::Release);
        }
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// BGRA source (the whole monitor) -> crop -> scale -> NV12 (BT.709, studio range) into one of the slots.
/// The source is the capture's own surface (no copy first); input views are made once per surface.
pub struct Converter {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    en: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    targets: Vec<ID3D11Texture2D>,
    outputs: Vec<ID3D11VideoProcessorOutputView>,
    views: Vec<(usize, ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    in_size: (u32, u32),
    out_size: (u32, u32),
    fps: u32,
    /// The part of the source picture in use (changes with the display mode or window size).
    src: RECT,
    /// Destination rect inside `out_size` (aspect-preserving when a captured window resizes).
    dest: RECT,
}

/// Fits a `sw × sh` source rect inside `ow × oh` preserving aspect ratio (exact full rect when aspects match).
fn fit_dest(src: RECT, out: (u32, u32)) -> RECT {
    let sw = (src.right - src.left).max(1) as f64;
    let sh = (src.bottom - src.top).max(1) as f64;
    let (ow, oh) = (out.0.max(2) as f64, out.1.max(2) as f64);
    if ((sw / sh) - (ow / oh)).abs() < 0.01 {
        return RECT { left: 0, top: 0, right: out.0 as i32, bottom: out.1 as i32 };
    }
    let scale = (ow / sw).min(oh / sh);
    let dw = ((sw * scale).round() as i32).clamp(2, out.0 as i32) & !1;
    let dh = ((sh * scale).round() as i32).clamp(2, out.1 as i32) & !1;
    let left = ((out.0 as i32 - dw) / 2) & !1;
    let top = ((out.1 as i32 - dh) / 2) & !1;
    RECT { left, top, right: left + dw, bottom: top + dh }
}

// The D3D11 video objects are free-threaded (the device is multithread-protected); the converter is used by
// one thread at a time (the pacer).
unsafe impl Send for Converter {}

impl Converter {
    fn build_pipeline(
        vdev: &ID3D11VideoDevice,
        vctx: &ID3D11VideoContext1,
        source_size: (u32, u32),
        crop: RECT,
        out: (u32, u32),
        fps: u32,
        targets: &[ID3D11Texture2D],
    ) -> Result<(ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor, Vec<ID3D11VideoProcessorOutputView>)> {
        unsafe {
            let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: source_size.0,
                InputHeight: source_size.1,
                OutputFrameRate: rate,
                OutputWidth: out.0,
                OutputHeight: out.1,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let en = vdev.CreateVideoProcessorEnumerator(&desc).ctx("CreateVideoProcessorEnumerator")?;
            let processor = vdev.CreateVideoProcessor(&en, 0).ctx("CreateVideoProcessor")?;

            let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut outputs = Vec::with_capacity(targets.len());
            for t in targets {
                let mut v = None;
                vdev.CreateVideoProcessorOutputView(t, &en, &out_desc, Some(&mut v))
                    .ctx("CreateVideoProcessorOutputView")?;
                outputs.push(v.ok_or("no output view")?);
            }

            let target = RECT { left: 0, top: 0, right: out.0 as i32, bottom: out.1 as i32 };
            let dest = fit_dest(crop, out);
            let bg = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    YCbCr: D3D11_VIDEO_COLOR_YCbCrA { Y: 0.062745, Cb: 0.5, Cr: 0.5, A: 1.0 },
                },
            };
            vctx.VideoProcessorSetOutputBackgroundColor(&processor, true, &bg);
            vctx.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&crop));
            vctx.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dest));
            vctx.VideoProcessorSetOutputTargetRect(&processor, true, Some(&target));
            vctx.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            vctx.VideoProcessorSetStreamColorSpace1(&processor, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            vctx.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            Ok((en, processor, outputs))
        }
    }

    pub fn new(
        gpu: &Gpu,
        source_size: (u32, u32),
        crop: RECT,
        out: (u32, u32),
        fps: u32,
        targets: &[ID3D11Texture2D],
    ) -> Result<Self> {
        let vdev: ID3D11VideoDevice = gpu.device.cast().ctx("ID3D11VideoDevice")?;
        let vctx: ID3D11VideoContext1 = gpu.context.cast().ctx("ID3D11VideoContext1")?;
        let (en, processor, outputs) = Self::build_pipeline(&vdev, &vctx, source_size, crop, out, fps, targets)?;
        Ok(Converter {
            vdev,
            vctx,
            en,
            processor,
            targets: targets.to_vec(),
            outputs,
            views: Vec::new(),
            in_size: source_size,
            out_size: out,
            fps,
            src: crop,
            dest: fit_dest(crop, out),
        })
    }

    /// Rebuilds the video processor if the monitor switched to a larger resolution than the enumerator supports
    /// (e.g. alt-tabbing from a lower-res game back to native desktop, or resizing a captured window larger).
    fn ensure_input_size(&mut self, tex_size: (u32, u32), crop: RECT) -> Result<()> {
        if tex_size.0 <= self.in_size.0 && tex_size.1 <= self.in_size.1 {
            return Ok(());
        }
        let new_in = (tex_size.0.max(self.in_size.0), tex_size.1.max(self.in_size.1));
        let (en, processor, outputs) =
            Self::build_pipeline(&self.vdev, &self.vctx, new_in, crop, self.out_size, self.fps, &self.targets)?;
        self.views.clear();
        self.en = en;
        self.processor = processor;
        self.outputs = outputs;
        self.in_size = new_in;
        self.src = crop;
        self.dest = fit_dest(crop, self.out_size);
        Ok(())
    }

    /// The input view of a capture surface (the capture pool reuses a few surfaces: one view each).
    pub fn view(&mut self, tex: &ID3D11Texture2D, tex_size: (u32, u32), crop: RECT) -> Result<ID3D11VideoProcessorInputView> {
        self.ensure_input_size(tex_size, crop)?;
        let key = tex.as_raw() as usize;
        if let Some((_, _, v)) = self.views.iter().find(|(k, _, _)| *k == key) {
            return Ok(v.clone());
        }
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        let mut input = None;
        unsafe { self.vdev.CreateVideoProcessorInputView(tex, &self.en, &in_desc, Some(&mut input)) }
            .ctx("CreateVideoProcessorInputView")?;
        let input = input.ok_or("no input view")?;
        if self.views.len() >= 4 {
            self.views.clear();
        }
        self.views.push((key, tex.clone(), input.clone()));
        Ok(input)
    }

    /// Converts `src` (a part of the source picture) into the slot, scaled to the video's size.
    pub fn convert(&mut self, input: &ID3D11VideoProcessorInputView, slot: usize, frame_index: u32, src: RECT) -> Result<()> {
        if src != self.src {
            let dest = fit_dest(src, self.out_size);
            unsafe {
                self.vctx.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&src));
                if dest != self.dest {
                    self.vctx.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dest));
                    self.dest = dest;
                }
            }
            self.src = src;
        }
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input.clone())),
            ..Default::default()
        };
        let streams = [stream];
        let r = unsafe {
            self.vctx
                .VideoProcessorBlt(&self.processor, &self.outputs[slot], frame_index, &streams)
                .ctx("VideoProcessorBlt")
        };
        // Release the reference the stream description took.
        let [mut s] = streams;
        unsafe { std::mem::ManuallyDrop::drop(&mut s.pInputSurface) };
        r
    }
}

/// A small RGBA picture of the recording (the gallery's poster).
pub struct Poster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Poster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Poster({}x{})", self.width, self.height)
    }
}

/// A poster on its way back from the GPU: downscaled on the GPU to `max_w` (so PCIe readback is ~0.5 MB instead
/// of ~8 MB) when the video processor accepts BGRA output, falling back to full-crop staging otherwise.
pub struct PosterRead {
    staging: ID3D11Texture2D,
    w: u32,
    h: u32,
    prescaled: bool,
}

impl PosterRead {
    pub fn start(gpu: &Gpu, source: &ID3D11Texture2D, crop: RECT, max_w: u32) -> Result<PosterRead> {
        let (cw, ch) = ((crop.right - crop.left).max(1) as u32, (crop.bottom - crop.top).max(1) as u32);
        let scale = (cw as f64 / max_w.max(1) as f64).max(1.0);
        let ow = ((cw as f64 / scale).round() as u32).max(1);
        let oh = ((ch as f64 / scale).round() as u32).max(1);

        if ow < cw {
            if let Ok(read) = Self::start_gpu_scaled(gpu, source, crop, ow, oh) {
                return Ok(read);
            }
        }
        Self::start_direct(gpu, source, crop, cw, ch)
    }

    fn start_gpu_scaled(gpu: &Gpu, source: &ID3D11Texture2D, crop: RECT, ow: u32, oh: u32) -> Result<PosterRead> {
        unsafe {
            let mut sdesc = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut sdesc);
            let vdev: ID3D11VideoDevice = gpu.device.cast()?;
            let vctx: ID3D11VideoContext = gpu.context.cast()?;
            let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: sdesc.Width,
                InputHeight: sdesc.Height,
                OutputFrameRate: rate,
                OutputWidth: ow,
                OutputHeight: oh,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let en = vdev.CreateVideoProcessorEnumerator(&desc)?;
            let proc = vdev.CreateVideoProcessor(&en, 0)?;
            let small = texture(gpu, ow, oh, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET)?;
            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
            };
            let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut iv = None;
            let mut ov = None;
            vdev.CreateVideoProcessorInputView(source, &en, &in_desc, Some(&mut iv))?;
            vdev.CreateVideoProcessorOutputView(&small, &en, &out_desc, Some(&mut ov))?;
            let (iv, ov) = (iv.ok_or("no poster in view")?, ov.ok_or("no poster out view")?);
            let dest = RECT { left: 0, top: 0, right: ow as i32, bottom: oh as i32 };
            vctx.VideoProcessorSetStreamFrameFormat(&proc, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamSourceRect(&proc, 0, true, Some(&crop));
            vctx.VideoProcessorSetStreamDestRect(&proc, 0, true, Some(&dest));
            vctx.VideoProcessorSetOutputTargetRect(&proc, true, Some(&dest));
            vctx.VideoProcessorSetStreamAutoProcessingMode(&proc, 0, false);
            let streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(iv)),
                ..Default::default()
            }];
            let blt = vctx.VideoProcessorBlt(&proc, &ov, 0, &streams);
            let [mut s] = streams;
            std::mem::ManuallyDrop::drop(&mut s.pInputSurface);
            blt?;

            let staging = staging_texture(gpu, ow, oh)?;
            gpu.context.CopyResource(&staging, &small);
            Ok(PosterRead { staging, w: ow, h: oh, prescaled: true })
        }
    }

    fn start_direct(gpu: &Gpu, source: &ID3D11Texture2D, crop: RECT, w: u32, h: u32) -> Result<PosterRead> {
        unsafe {
            let staging = staging_texture(gpu, w, h)?;
            let bx = D3D11_BOX {
                left: crop.left as u32,
                top: crop.top as u32,
                front: 0,
                right: crop.right as u32,
                bottom: crop.bottom as u32,
                back: 1,
            };
            gpu.context.CopySubresourceRegion(&staging, 0, 0, 0, 0, source, 0, Some(&bx));
            Ok(PosterRead { staging, w, h, prescaled: false })
        }
    }

    pub fn finish(self, gpu: &Gpu, max_w: u32) -> Result<Poster> {
        let t = Instant::now();
        unsafe {
            // Flush outside `latest.held` lock so the pacer is never delayed by the readback flush.
            gpu.context.Flush();
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            loop {
                match gpu.context.Map(&self.staging, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)) {
                    Ok(()) => break,
                    Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING && t.elapsed() < Duration::from_secs(2) => {
                        std::thread::sleep(Duration::from_millis(3));
                    }
                    Err(e) => return Err(crate::util::Error::from(e)),
                }
            }
            let pitch = m.RowPitch as usize;
            let bytes = std::slice::from_raw_parts(m.pData as *const u8, pitch * self.h as usize);
            let poster = if self.prescaled {
                let mut rgba = Vec::with_capacity((self.w * self.h * 4) as usize);
                for y in 0..self.h as usize {
                    let row = &bytes[y * pitch..y * pitch + self.w as usize * 4];
                    for px in row.chunks_exact(4) {
                        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                    }
                }
                Poster { width: self.w, height: self.h, rgba }
            } else {
                let copy = bytes.to_vec();
                downscale_bgra(&copy, self.w, self.h, pitch, max_w)
            };
            gpu.context.Unmap(&self.staging, 0);
            Ok(poster)
        }
    }
}

unsafe fn staging_texture(gpu: &Gpu, w: u32, h: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging = None;
    gpu.device.CreateTexture2D(&desc, None, Some(&mut staging)).ctx("staging texture")?;
    staging.ok_or_else(|| "no staging texture".into())
}

/// Box-filter downscale of a BGRA image to at most `max_w` wide, output RGBA (opaque).
pub fn downscale_bgra(src: &[u8], w: u32, h: u32, pitch: usize, max_w: u32) -> Poster {
    let scale = (w as f64 / max_w as f64).max(1.0);
    let ow = ((w as f64 / scale).round() as u32).max(1);
    let oh = ((h as f64 / scale).round() as u32).max(1);
    let mut rgba = vec![0u8; (ow * oh * 4) as usize];
    for oy in 0..oh {
        let y0 = (oy as f64 * scale) as u32;
        let y1 = (((oy + 1) as f64 * scale) as u32).clamp(y0 + 1, h);
        for ox in 0..ow {
            let x0 = (ox as f64 * scale) as u32;
            let x1 = (((ox + 1) as f64 * scale) as u32).clamp(x0 + 1, w);
            let (mut b, mut g, mut r, mut n) = (0u32, 0u32, 0u32, 0u32);
            for y in y0..y1 {
                let row = &src[y as usize * pitch..];
                for x in x0..x1 {
                    let p = x as usize * 4;
                    b += row[p] as u32;
                    g += row[p + 1] as u32;
                    r += row[p + 2] as u32;
                    n += 1;
                }
            }
            let o = ((oy * ow + ox) * 4) as usize;
            rgba[o] = (r / n) as u8;
            rgba[o + 1] = (g / n) as u8;
            rgba[o + 2] = (b / n) as u8;
            rgba[o + 3] = 255;
        }
    }
    Poster { width: ow, height: oh, rgba }
}
