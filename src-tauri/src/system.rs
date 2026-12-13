//! Windows integration: known folders, start with Windows, the ms-screenclip: handler, the Recycle Bin,
//! opening and revealing files, and a debug log.

#[cfg(debug_assertions)]
use std::io::Write;
use std::path::{Path, PathBuf};

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn known(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

pub struct Dirs {
    pub data: PathBuf,
    pub screenshots: PathBuf,
    pub thumbs: PathBuf,
    pub videos: PathBuf,
    pub pictures: PathBuf,
}

impl Dirs {
    pub fn find() -> Dirs {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\"));
        let local = known(&FOLDERID_LocalAppData).unwrap_or_else(|| home.join("AppData").join("Local"));
        let data = local.join("Snip");
        let d = Dirs {
            screenshots: data.join("Screenshots"),
            thumbs: data.join("Thumbs"),
            videos: known(&FOLDERID_Videos).unwrap_or_else(|| home.join("Videos")),
            pictures: known(&FOLDERID_Pictures).unwrap_or_else(|| home.join("Pictures")),
            data,
        };
        for p in [&d.data, &d.screenshots, &d.thumbs] {
            let _ = std::fs::create_dir_all(p);
        }
        d
    }
}

pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("snip.exe"))
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn create_key(root: HKEY, path: &str) -> Option<Key> {
    let p = wide(path);
    let mut k = HKEY::default();
    let r = unsafe { RegCreateKeyExW(root, PCWSTR(p.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS, None, &mut k, None) };
    (r == ERROR_SUCCESS).then_some(Key(k))
}

fn set_string(key: &Key, name: Option<&str>, value: &str) -> bool {
    let n = name.map(wide);
    let v = wide(value);
    let bytes = unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2) };
    let r = unsafe {
        RegSetValueExW(key.0, n.as_ref().map(|n| PCWSTR(n.as_ptr())).unwrap_or(PCWSTR::null()), None, REG_SZ, Some(bytes))
    };
    r == ERROR_SUCCESS
}

fn get_string(root: HKEY, path: &str, name: Option<&str>) -> Option<String> {
    let p = wide(path);
    let n = name.map(wide);
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            PCWSTR(p.as_ptr()),
            n.as_ref().map(|n| PCWSTR(n.as_ptr())).unwrap_or(PCWSTR::null()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if r != ERROR_SUCCESS {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..len.min(buf.len())]))
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

pub fn set_autostart(on: bool) {
    let Some(k) = create_key(HKEY_CURRENT_USER, RUN_KEY) else { return };
    if on {
        set_string(&k, Some("Snip"), &format!("\"{}\" --background", exe_path().display()));
    } else {
        let n = wide("Snip");
        unsafe {
            let _ = RegDeleteValueW(k.0, PCWSTR(n.as_ptr()));
        }
    }
}

// Default Snipping Tool registration & ScreenSketch detection live in `default_snip.rs`.

/// Sends files to the Recycle Bin (silently, no confirmation).
pub fn recycle(paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.encode_utf16());
        from.push(0);
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op); }
}

/// Opens a file, folder, or URI via Windows Shell. Returns `true` if `ShellExecuteW` succeeded (> 32).
pub fn open_checked(target: &str) -> bool {
    let w = wide(target);
    let verb = wide("open");
    let r = unsafe {
        ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(w.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
    };
    r.0 as isize > 32
}

pub fn open(target: &str) {
    let _ = open_checked(target);
}

fn registered_explorer_fm() -> Option<PathBuf> {
    let raw = get_string(HKEY_CURRENT_USER, "Software\\Classes\\Directory\\shell\\open\\command", None)?;
    let trimmed = raw.trim();
    let exe = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        trimmed.split_whitespace().next()?
    };
    let p = PathBuf::from(exe);
    let name = p.file_name()?.to_string_lossy().to_ascii_lowercase();
    (name == "explorer-fm.exe" && p.is_file()).then_some(p)
}

/// Opens the folder with the file selected. Prefers Explorer directly when it is the registered default
/// folder handler (since `SHOpenFolderAndSelectItems` routes straight to Windows File Explorer).
pub fn reveal(path: &str) {
    if let Some(exe) = registered_explorer_fm() {
        if std::process::Command::new(&exe).arg(format!("/select,{path}")).spawn().is_ok() {
            return;
        }
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let w = wide(path);
        let mut pidl = std::ptr::null_mut();
        if SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None).is_ok() && !pidl.is_null() {
            let _ = SHOpenFolderAndSelectItems(pidl, None, 0);
            ILFree(Some(pidl));
        } else if let Some(dir) = Path::new(path).parent() {
            open(&dir.to_string_lossy());
        }
    }
}

/// Hands the pages Snip isn't using back to Windows (after start-up, a recording, closing the window): the
/// tray process then takes almost no RAM while idle. Pages come back on their own when needed.
pub fn trim_memory() {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

// ── log file ───────────────────────────────────────────────────────────────────────────────────────────────

#[cfg(debug_assertions)]
struct FileLog {
    file: parking_lot::Mutex<std::fs::File>,
}

#[cfg(debug_assertions)]
impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            let mut f = self.file.lock();
            let _ = writeln!(f, "{} {:<5} {}: {}", crate::library::stamp(), r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}

#[cfg(debug_assertions)]
pub fn init_log(dir: &Path) {
    let path = dir.join("snip.log");
    // Keep it small: start over past 1 MB.
    if std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let logger = Box::leak(Box::new(FileLog { file: parking_lot::Mutex::new(file) }));
        if log::set_logger(logger).is_ok() {
            log::set_max_level(log::LevelFilter::Info);
        }
    }
}
