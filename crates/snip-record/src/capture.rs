//! Windows.Graphics.Capture of one monitor: only where Desktop Duplication (`dupl`) can't run, because while
//! any WGC capture runs Windows draws the real mouse pointer in software (it then skips frames).
//! The newest desktop frame is simply kept (no copy): the pacer converts straight from the capture's own
//! surface at its steady rate, and the frame before it goes back to the capture pool.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use windows::core::{factory, IInspectable, Interface};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind,
    GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

use crate::gpu::Gpu;
use crate::util::{Context, Result};

/// Asks once per run for border-free capture (the first ask can take a moment).
pub fn request_borderless() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if let Ok(op) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
            let _ = op.join();
        }
    });
}

/// The size Windows.Graphics.Capture will deliver for a monitor (physical pixels).
pub fn monitor_size(monitor: HMONITOR) -> Result<(u32, u32)> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ctx("capture interop")?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor) }.ctx("capture item for the monitor")?;
    let sz = item.Size()?;
    Ok((sz.Width.max(1) as u32, sz.Height.max(1) as u32))
}

/// The size Windows.Graphics.Capture will deliver for a top-level window (physical pixels).
pub fn window_size(hwnd: HWND) -> Result<(u32, u32)> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ctx("capture interop")?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd) }.ctx("capture item for the window")?;
    let sz = item.Size()?;
    Ok((sz.Width.max(1) as u32, sz.Height.max(1) as u32))
}

/// The newest desktop picture: a frame on loan from the capture pool (going out of scope returns it), or the
/// duplication's own copy of the desktop.
pub struct Held {
    pub tex: ID3D11Texture2D,
    /// The picture's size (the monitor's mode when it was taken).
    pub size: (u32, u32),
    frame: Option<Direct3D11CaptureFrame>,
}

impl Held {
    /// A texture of our own (nothing to give back).
    pub fn texture(tex: ID3D11Texture2D, size: (u32, u32)) -> Held {
        Held { tex, size, frame: None }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(f) = &self.frame {
            let _ = f.Close();
        }
    }
}

#[derive(Default)]
pub struct Latest {
    pub held: Mutex<Option<Held>>,
    /// Bumped for every new frame.
    pub seq: AtomicU64,
    /// The monitor changed resolution and the capture could not follow: it must be restarted.
    pub resized: AtomicBool,
    /// The captured window (or monitor) closed: the session ends cleanly without treating it as an error.
    pub closed: AtomicBool,
}

fn size_of(s: windows::Graphics::SizeInt32) -> (u32, u32) {
    (s.Width.max(1) as u32, s.Height.max(1) as u32)
}

pub struct MonitorCapture {
    pub size: (u32, u32),
    pub latest: Arc<Latest>,
    item: GraphicsCaptureItem,
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    token: i64,
    closed_token: i64,
}

impl MonitorCapture {
    pub fn start(gpu: &Arc<Gpu>, monitor: HMONITOR, cursor: bool, fps: u32) -> Result<Self> {
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err("screen capture is not supported on this Windows version".into());
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ctx("capture interop")?;
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForMonitor(monitor) }.ctx("capture item for the monitor")?;
        Self::start_item(gpu, item, cursor, fps)
    }

    /// Captures a single top-level window cleanly via Windows.Graphics.Capture (even behind other windows).
    pub fn start_window(gpu: &Arc<Gpu>, hwnd: HWND, cursor: bool, fps: u32) -> Result<Self> {
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err("window capture is not supported on this Windows version".into());
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ctx("capture interop")?;
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForWindow(hwnd) }.ctx("capture item for the window")?;
        Self::start_item(gpu, item, cursor, fps)
    }

    fn start_item(gpu: &Arc<Gpu>, item: GraphicsCaptureItem, cursor: bool, fps: u32) -> Result<Self> {
        let sz = item.Size()?;
        let size = (sz.Width.max(1) as u32, sz.Height.max(1) as u32);
        if size.0 < 16 || size.1 < 16 {
            return Err("the window is minimized or too small to capture".into());
        }

        let dxgi: IDXGIDevice = gpu.device.cast()?;
        let d3d: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }?.cast()?;

        // Three buffers: one held as "latest", one being converted at most, one for the compositor to fill.
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, sz)
            .ctx("capture frame pool")?;
        let session = pool.CreateCaptureSession(&item).ctx("capture session")?;
        let _ = session.SetIsCursorCaptureEnabled(cursor);
        // No yellow frame around the screen or window (Windows 11; unpackaged apps are always allowed).
        request_borderless();
        let _ = session.SetIsBorderRequired(false);
        // Limit compositor callbacks to the capture rate requested by the session.
        let _ = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000_000 / i64::from(fps.max(1)) });

        // The device is free-threaded (multithread protected): the capture callback may recreate buffers with it.
        struct Device(IDirect3DDevice);
        unsafe impl Send for Device {}
        impl Device {
            fn get(&self) -> &IDirect3DDevice {
                &self.0
            }
        }
        let d3d = Device(d3d);

        let latest = Arc::new(Latest::default());
        let closed_latest = latest.clone();
        let closed_handler = TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
            closed_latest.closed.store(true, Ordering::Release);
            Ok(())
        });
        let closed_token = item.Closed(&closed_handler).unwrap_or(0);

        let handler = {
            let latest = latest.clone();
            let pool_size = Mutex::new(size);
            TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |sender, _| {
                let pool = sender.ok()?;
                let frame = pool.TryGetNextFrame()?;
                let cs = size_of(frame.ContentSize()?);
                if cs.0 < 16 || cs.1 < 16 {
                    // Window is minimizing: keep the last valid frame instead of rebuilding a tiny pool.
                    let _ = frame.Close();
                    return Ok(());
                }
                let mut ps = pool_size.lock();
                if cs != *ps {
                    // A new display mode or window resize: new buffers of the new size; the pacer scales them.
                    let _ = frame.Close();
                    let sz = windows::Graphics::SizeInt32 { Width: cs.0 as i32, Height: cs.1 as i32 };
                    if pool.Recreate(d3d.get(), DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, sz).is_ok() {
                        *ps = cs;
                    } else {
                        latest.resized.store(true, Ordering::Release);
                    }
                    return Ok(());
                }
                drop(ps);
                let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
                let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
                let old = latest.held.lock().replace(Held { tex, size: cs, frame: Some(frame) });
                latest.seq.fetch_add(1, Ordering::Release);
                drop(old);
                Ok(())
            })
        };
        let token = pool.FrameArrived(&handler).ctx("FrameArrived")?;
        session.StartCapture().ctx("StartCapture")?;
        Ok(MonitorCapture { size, latest, item, session, pool, token, closed_token })
    }
}

impl Drop for MonitorCapture {
    fn drop(&mut self) {
        if self.closed_token != 0 {
            let _ = self.item.RemoveClosed(self.closed_token);
        }
        let _ = self.pool.RemoveFrameArrived(self.token);
        let _ = self.session.Close();
        self.latest.held.lock().take();
        let _ = self.pool.Close();
    }
}
