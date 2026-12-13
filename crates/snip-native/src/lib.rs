//! Snip's native surfaces. One UI thread owns every window here (the capture overlay, the toast, the
//! recording bar and the frame around a recorded area); the app talks to it through [`NativeUi`] and hears
//! back through the event sink. The keyboard hook lives on its own thread ([`hook`]).

pub mod clipboard;
mod gfx;
pub mod hook;
mod icons;
pub mod image;
mod overlay;
mod recbar;
pub mod screen;
pub mod sound;
mod toast;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

use parking_lot::Mutex;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

pub use image::Thumb;
pub use overlay::Mode;

pub enum UiEvent {
    /// A screenshot with optional pixels for copying to the clipboard after saving.
    Snipped {
        png: Vec<u8>,
        width: u32,
        height: u32,
        thumb: Thumb,
        monitor: isize,
        clipboard_bgra: Option<Vec<u8>>,
    },
    /// The area picked for a recording, relative to the monitor's top-left corner (physical pixels).
    RecordArea { monitor: isize, x: i32, y: i32, width: u32, height: u32 },
    Cancelled { record: bool },
    ToastClicked { id: String },
    RecbarStop,
    RecbarMic,
    Failed(String),
}

pub struct SnipRequest {
    pub mode: Mode,
    pub record: bool,
    pub copy: bool,
}

pub struct ToastSpec {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub thumb: Option<Thumb>,
    pub video: bool,
    /// Show it on this monitor (None = the one under the mouse).
    pub monitor: Option<isize>,
}

pub struct RecbarSpec {
    pub monitor: isize,
    /// The recorded area relative to the monitor (None = the whole monitor): a frame is drawn around it.
    pub area: Option<(i32, i32, u32, u32)>,
    pub mic: bool,
    pub mic_muted: bool,
    /// Hide while a fullscreen game is in front of this monitor: a window over a game makes Windows compose the
    /// game's frames instead of flipping them straight to the screen, which adds lag and stutter.
    pub game_mode: bool,
}

enum Cmd {
    Snip(SnipRequest),
    Toast(ToastSpec),
    RecbarShow(RecbarSpec),
    RecbarMic(bool),
    RecbarHide,
    CloseOverlay,
}

type Sink = Arc<dyn Fn(UiEvent) + Send + Sync>;

const WM_CMD: u32 = WM_APP + 1;

pub struct NativeUi {
    queue: Arc<Mutex<VecDeque<Cmd>>>,
    hwnd: isize,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

pub(crate) struct Ui {
    pub kit: gfx::Kit,
    pub sink: Sink,
    queue: Arc<Mutex<VecDeque<Cmd>>>,
    msg: HWND,
    overlay: Option<overlay::Overlay>,
    toast: Option<toast::Toast>,
    recbar: Option<recbar::Recbar>,
}

pub(crate) const CLASS_OVERLAY: PCWSTR = w!("SnipOverlay");
pub(crate) const CLASS_POPUP: PCWSTR = w!("SnipPopup");
const CLASS_MSG: PCWSTR = w!("SnipMessages");

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = UI.with(|cell| match cell.try_borrow_mut() {
        Ok(mut g) => g.as_mut().and_then(|ui| ui.handle(hwnd, msg, wp, lp)),
        Err(_) => None,
    });
    match r {
        Some(l) => l,
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

impl Ui {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if hwnd == self.msg {
            if msg == WM_CMD {
                loop {
                    let next = self.queue.lock().pop_front();
                    match next {
                        Some(c) => self.run(c),
                        None => break,
                    }
                }
                return Some(LRESULT(0));
            }
            return None;
        }
        if let Some(o) = self.overlay.as_mut() {
            if o.hwnd == hwnd {
                let (r, done) = o.handle(&self.kit, msg, wp, lp);
                if let Some(result) = done {
                    if let Some(o) = self.overlay.take() {
                        o.close();
                    }
                    self.finish_overlay(result);
                }
                return r;
            }
        }
        if let Some(t) = self.toast.as_mut() {
            if t.hwnd == hwnd {
                let (r, ev) = t.handle(&self.kit, msg, wp, lp);
                if t.finished() {
                    if let Some(t) = self.toast.take() {
                        t.close();
                    }
                }
                if let Some(ev) = ev {
                    (self.sink)(ev);
                }
                return r;
            }
        }
        if let Some(b) = self.recbar.as_mut() {
            if b.owns(hwnd) {
                let (r, ev) = b.handle(&self.kit, hwnd, msg, wp, lp);
                if let Some(ev) = ev {
                    (self.sink)(ev);
                }
                return r;
            }
        }
        None
    }

    fn run(&mut self, c: Cmd) {
        match c {
            Cmd::Snip(req) => {
                if self.overlay.is_some() {
                    return; // already picking
                }
                // The toast must not end up in the picture.
                if let Some(t) = self.toast.take() {
                    t.close();
                }
                let skip = self.recbar.as_ref().map(|b| b.hwnds()).unwrap_or_default();
                match overlay::start(&self.kit, req, &skip) {
                    Ok(overlay::Started::Open(o)) => self.overlay = Some(o),
                    Ok(overlay::Started::Done(result)) => self.finish_overlay(result),
                    Err(e) => (self.sink)(UiEvent::Failed(e)),
                }
            }
            Cmd::CloseOverlay => {
                if let Some(o) = self.overlay.take() {
                    let record = o.record;
                    o.close();
                    (self.sink)(UiEvent::Cancelled { record });
                }
            }
            Cmd::Toast(spec) => {
                if let Some(t) = self.toast.as_mut() {
                    t.replace(&self.kit, spec);
                } else {
                    match toast::Toast::open(&self.kit, spec) {
                        Ok(t) => self.toast = Some(t),
                        Err(e) => log::warn!("toast: {e}"),
                    }
                }
            }
            Cmd::RecbarShow(spec) => {
                if let Some(b) = self.recbar.take() {
                    b.close();
                }
                match recbar::Recbar::open(&self.kit, spec) {
                    Ok(b) => self.recbar = Some(b),
                    Err(e) => log::warn!("recording bar: {e}"),
                }
            }
            Cmd::RecbarMic(muted) => {
                if let Some(b) = self.recbar.as_mut() {
                    b.set_muted(&self.kit, muted);
                }
            }
            Cmd::RecbarHide => {
                if let Some(b) = self.recbar.take() {
                    b.close();
                }
            }
        }
    }

    fn finish_overlay(&mut self, result: overlay::Outcome) {
        let ev = match result {
            overlay::Outcome::Cancelled { record } => UiEvent::Cancelled { record },
            overlay::Outcome::Record { monitor, x, y, w, h } => UiEvent::RecordArea { monitor, x, y, width: w, height: h },
            overlay::Outcome::Image { mut bgra, w, h, poly, copy, monitor } => {
                let alpha = poly.is_some();
                if let Some(p) = poly {
                    image::apply_polygon(&mut bgra, w, h, &p);
                }
                match image::encode_png(&bgra, w, h, alpha) {
                    Ok(png) => {
                        let thumb = image::thumbnail(&bgra, w, h, 480, 480);
                        UiEvent::Snipped {
                            png,
                            width: w,
                            height: h,
                            thumb,
                            monitor,
                            clipboard_bgra: copy.then_some(bgra),
                        }
                    }
                    Err(e) => UiEvent::Failed(format!("PNG: {e}")),
                }
            }
        };
        (self.sink)(ev);
    }
}

fn register(class: PCWSTR, cursor: PCWSTR) {
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            hCursor: LoadCursorW(None, cursor).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

impl NativeUi {
    /// Starts the UI thread. `sink` receives every event, on the UI thread: keep it quick (send it on).
    pub fn start(sink: impl Fn(UiEvent) + Send + Sync + 'static) -> Result<NativeUi, String> {
        let queue: Arc<Mutex<VecDeque<Cmd>>> = Arc::new(Mutex::new(VecDeque::new()));
        let (tx, rx) = std::sync::mpsc::channel::<Result<isize, String>>();
        let q = queue.clone();
        let sink: Sink = Arc::new(sink);
        std::thread::Builder::new()
            .name("snip-ui".into())
            .spawn(move || unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                register(CLASS_MSG, IDC_ARROW);
                register(CLASS_OVERLAY, IDC_CROSS);
                register(CLASS_POPUP, IDC_ARROW);
                let module = GetModuleHandleW(None).unwrap_or_default();
                let msg = match CreateWindowExW(
                    Default::default(),
                    CLASS_MSG,
                    w!("Snip"),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(module.into()),
                    None,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = tx.send(Err(format!("message window: {e}")));
                        return;
                    }
                };
                let kit = match gfx::Kit::new() {
                    Ok(k) => k,
                    Err(e) => {
                        let _ = tx.send(Err(format!("Direct2D: {e}")));
                        return;
                    }
                };
                UI.with(|cell| {
                    *cell.borrow_mut() = Some(Ui { kit, sink, queue: q, msg, overlay: None, toast: None, recbar: None });
                });
                let _ = tx.send(Ok(msg.0 as isize));
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            })
            .map_err(|e| e.to_string())?;
        let hwnd = rx.recv().map_err(|_| "the UI thread ended".to_string())??;
        Ok(NativeUi { queue, hwnd })
    }

    fn post(&self, c: Cmd) {
        self.queue.lock().push_back(c);
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_CMD, WPARAM(0), LPARAM(0));
        }
    }

    /// Freezes the screen and opens the overlay (or, in Full mode, captures the monitor under the mouse at once).
    pub fn snip(&self, req: SnipRequest) {
        self.post(Cmd::Snip(req));
    }

    pub fn close_overlay(&self) {
        self.post(Cmd::CloseOverlay);
    }

    pub fn toast(&self, spec: ToastSpec) {
        self.post(Cmd::Toast(spec));
    }

    pub fn recbar_show(&self, spec: RecbarSpec) {
        self.post(Cmd::RecbarShow(spec));
    }

    pub fn recbar_mic(&self, muted: bool) {
        self.post(Cmd::RecbarMic(muted));
    }

    pub fn recbar_hide(&self) {
        self.post(Cmd::RecbarHide);
    }

    /// The UI thread's message window: a clipboard owner for the app.
    pub fn hwnd(&self) -> isize {
        self.hwnd
    }
}

/// Renders the overlay, toast and recording bar into PNG files (for looking at them without a screen).
pub fn render_previews(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    let kit = gfx::Kit::new().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (name, w, h, f) in [
        ("overlay-rect", 1280u32, 720u32, overlay::preview as fn(&gfx::Kit, &gfx::Rt, u32, u32, u32)),
    ] {
        for variant in 0..4u32 {
            let path = dir.join(format!("{name}-{variant}.png"));
            gfx::render_to_png(&kit, w, h, &path, |rt| f(&kit, rt, w, h, variant)).map_err(|e| e.to_string())?;
            out.push(path);
        }
    }
    for variant in 0..2u32 {
        let path = dir.join(format!("toast-{variant}.png"));
        let (w, h) = toast::preview_size();
        gfx::render_to_png(&kit, w, h, &path, |rt| toast::preview(&kit, rt, variant)).map_err(|e| e.to_string())?;
        out.push(path);
    }
    for variant in 0..2u32 {
        let path = dir.join(format!("recbar-{variant}.png"));
        let (w, h) = recbar::preview_size();
        gfx::render_to_png(&kit, w, h, &path, |rt| recbar::preview(&kit, rt, variant)).map_err(|e| e.to_string())?;
        out.push(path);
    }
    Ok(out)
}
