//! Saved snips paste as images, files, or paths. Recordings paste as files.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::w;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};

struct Open;

impl Open {
    fn new(owner: Option<HWND>) -> Result<Open, String> {
        for _ in 0..10 {
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Open);
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        Err("the clipboard is busy".into())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn global(bytes: &[u8]) -> Result<HGLOBAL, String> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            return Err("GlobalLock".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(h)
    }
}

fn put(format: u32, bytes: &[u8]) -> Result<(), String> {
    let h = global(bytes)?;
    unsafe { SetClipboardData(format, Some(HANDLE(h.0))) }
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `bgra`: top-down, straight alpha. Transparent pixels are laid on white for the DIB (apps that ignore
/// alpha), and kept in the PNG.
pub fn set_image(
    owner: Option<HWND>,
    bgra: &[u8],
    w: u32,
    h: u32,
    png: Option<&[u8]>,
    path: Option<&Path>,
) -> Result<(), String> {
    // CF_DIB: BITMAPINFOHEADER + bottom-up 32-bit rows.
    let mut dib = Vec::with_capacity(40 + bgra.len());
    let header: [u32; 10] = [40, w, h, (1 | (32 << 16)), 0, (w * h * 4), 2835, 2835, 0, 0];
    for v in header {
        dib.extend_from_slice(&v.to_le_bytes());
    }
    for y in (0..h as usize).rev() {
        let row = &bgra[y * w as usize * 4..(y + 1) * w as usize * 4];
        for px in row.chunks_exact(4) {
            let a = px[3] as u32;
            if a == 255 {
                dib.extend_from_slice(&[px[0], px[1], px[2], 255]);
            } else {
                let mix = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
                dib.extend_from_slice(&[mix(px[0]), mix(px[1]), mix(px[2]), 255]);
            }
        }
    }
    let _open = Open::new(owner)?;
    unsafe {
        EmptyClipboard().map_err(|e| e.to_string())?;
    }
    put(CF_DIB.0 as u32, &dib)?;
    if let Some(png) = png {
        let fmt = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        if fmt != 0 {
            put(fmt, png)?;
        }
    }
    if let Some(path) = path {
        // Keep the image formats on the clipboard and offer the file before plain text.
        put_files(&[path])?;
        let text: Vec<_> = wide_path(path).collect();
        put(CF_UNICODETEXT.0 as u32, &text)?;
    }
    Ok(())
}

/// Files on the clipboard, as Explorer's Copy puts them.
pub fn set_files(owner: Option<HWND>, paths: &[String]) -> Result<(), String> {
    let _open = Open::new(owner)?;
    unsafe {
        EmptyClipboard().map_err(|e| e.to_string())?;
    }
    put_files(paths)
}

fn wide_path(path: &Path) -> impl Iterator<Item = u8> + '_ {
    path.as_os_str()
        .encode_wide()
        .chain([0])
        .flat_map(u16::to_le_bytes)
}

fn file_drop(paths: &[impl AsRef<Path>]) -> Vec<u8> {
    let mut data = Vec::new();
    // DROPFILES { pFiles: 20, pt: (0,0), fNC: 0, fWide: 1 }
    for v in [20u32, 0, 0, 0, 1] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    for path in paths {
        data.extend(wide_path(path.as_ref()));
    }
    data.extend_from_slice(&[0, 0]);
    data
}

fn put_files(paths: &[impl AsRef<Path>]) -> Result<(), String> {
    put(CF_HDROP.0 as u32, &file_drop(paths))?;
    let effect = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
    if effect != 0 {
        put(effect, &1u32.to_le_bytes())?; // DROPEFFECT_COPY
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP};

    #[test]
    fn windows_reads_saved_snip_and_recording_paths() {
        let paths = [r"C:\Snips\Snip 📷 1.png", r"C:\Clips\Résumé 2.mp4"];
        for files in [&paths[..1], &paths[..]] {
            let drop = HDROP(global(&file_drop(files)).unwrap().0);
            unsafe {
                assert_eq!(DragQueryFileW(drop, u32::MAX, None) as usize, files.len());
                for (i, path) in files.iter().enumerate() {
                    let mut buf = [0; 128];
                    let n = DragQueryFileW(drop, i as u32, Some(&mut buf));
                    assert_eq!(String::from_utf16(&buf[..n as usize]).unwrap(), *path);
                }
                DragFinish(drop);
            }
        }
    }
}
