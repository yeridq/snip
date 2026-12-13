//! Per-user, reversible replacement of Windows' default Snipping Tool (HKCU only, no admin required).
//!
//! Registers Snip across every entry point Windows allows a normal user to configure:
//! - ProgIDs `Snip.ScreenClip` and `Snip.ScreenSketch` (with `Application` metadata and icon for Windows 11 Settings)
//! - `HKCU\Software\Classes\Applications\snip.exe`
//! - `HKCU\Software\Classes\ms-screenclip` and `ms-screensketch` (+ `OpenWithProgids`)
//! - `HKCU\Software\Snip\Capabilities\URLAssociations` (`ms-screenclip`, `ms-screensketch`)
//! - `HKCU\Software\RegisteredApplications\Snip` (surfaces Snip in Windows 11 Settings → Apps → Default apps)
//! - `HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\SnippingTool.exe` and `snip.exe` (`Win + R` → `SnippingTool`)
//! - `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled = 0` (stops Windows' Screen Snipping from hijacking PrtScn)
//!
//! Before the first modification, prior HKCU state is backed up as JSON under `HKCU\Software\Snip\DefaultSnipBackup`
//! so `restore()` puts every backed-up key and value back cleanly.

use std::path::Path;

use serde::{Deserialize, Serialize};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::{
    ApplicationAssociationRegistration, AssocQueryStringW, IApplicationAssociationRegistration, SHChangeNotify,
    AL_EFFECTIVE, ASSOCF_NONE, ASSOCSTR, ASSOCSTR_COMMAND, ASSOCSTR_FRIENDLYAPPNAME, AT_URLPROTOCOL,
    SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};

use crate::system::{exe_path, open_checked, wide};

pub const PROGID_SCREENCLIP: &str = "Snip.ScreenClip";
pub const PROGID_SCREENSKETCH: &str = "Snip.ScreenSketch";
pub const APP_REG_NAME: &str = "Snip";

const APP_DESCRIPTION: &str = "Screenshots, screen recording and instant replay — replacement for Windows Snipping Tool";
const BACKUP_VERSION: u32 = 1;
const BACKUP_VALUE: &str = "Backup";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultSnipStatus {
    /// Snip's HKCU replacement registration is active and points to the current executable.
    pub applied: bool,
    /// Executable path currently registered in HKCU (None if not registered).
    pub registered_exe: Option<String>,
    /// Path of the running Snip executable.
    pub current_exe: String,
    /// Whether Windows' effective `ms-screenclip:` handler currently resolves to Snip.
    pub screenclip_default: bool,
    /// Human-readable name of Windows' current effective `ms-screenclip:` handler.
    pub screenclip_handler: String,
    /// Whether Windows' effective `ms-screensketch:` handler currently resolves to Snip.
    pub screensketch_default: bool,
    /// Human-readable name of Windows' current effective `ms-screensketch:` handler.
    pub screensketch_handler: String,
    /// Whether `App Paths\SnippingTool.exe` points to Snip.
    pub app_path_registered: bool,
    /// Whether Windows' built-in Print Screen → Screen Snipping hijack is disabled (`PrintScreenKeyForSnippingEnabled == 0`).
    pub windows_print_screen_disabled: bool,
    /// Whether Microsoft's Store Snipping Tool (`Microsoft.ScreenSketch`) is installed for this user.
    pub snipping_tool_installed: bool,
    /// Whether a pre-Snip Windows backup exists and can be restored.
    pub has_backup: bool,
}

#[derive(Clone, Debug)]
pub struct Env {
    /// HKCU subkey root for `Classes`, `Snip`, `RegisteredApplications`, `Microsoft\Windows\CurrentVersion\App Paths`.
    pub software_root: String,
    /// HKCU subkey for `PrintScreenKeyForSnippingEnabled`.
    pub keyboard_key: String,
    /// True in production (calls `SHChangeNotify` and queries live Windows shell associations).
    pub live_shell: bool,
}

impl Env {
    pub fn production() -> Self {
        Self {
            software_root: "Software".into(),
            keyboard_key: "Control Panel\\Keyboard".into(),
            live_shell: true,
        }
    }

    fn classes(&self, rel: &str) -> String {
        format!("{}\\Classes\\{rel}", self.software_root)
    }

    fn capabilities(&self) -> String {
        format!("{}\\Snip\\Capabilities", self.software_root)
    }

    fn registered_apps(&self) -> String {
        format!("{}\\RegisteredApplications", self.software_root)
    }

    fn backup_key(&self) -> String {
        format!("{}\\Snip\\DefaultSnipBackup", self.software_root)
    }

    fn app_paths(&self, exe_name: &str) -> String {
        format!("{}\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe_name}", self.software_root)
    }
}

// ── registry primitives ────────────────────────────────────────────────────────────────────────────────────

struct RegGuard(HKEY);
impl Drop for RegGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct RawValue {
    ty: u32,
    data: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct ProtocolBackup {
    existed: bool,
    default_val: Option<RawValue>,
    url_protocol: Option<RawValue>,
    default_icon: Option<RawValue>,
    command: Option<RawValue>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct AppPathBackup {
    existed: bool,
    default_val: Option<RawValue>,
    path_val: Option<RawValue>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Backup {
    version: u32,
    screenclip: ProtocolBackup,
    screensketch: ProtocolBackup,
    snipping_tool_app_path: AppPathBackup,
    print_screen_enabled: Option<RawValue>,
}

fn open_key(root: HKEY, sub: &str, access: REG_SAM_FLAGS) -> Option<RegGuard> {
    let w = wide(sub);
    let mut k = HKEY::default();
    let r = unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), None, access, &mut k) };
    (r == ERROR_SUCCESS).then_some(RegGuard(k))
}

fn key_exists(root: HKEY, sub: &str) -> bool {
    open_key(root, sub, KEY_READ).is_some()
}

fn create_key(root: HKEY, sub: &str) -> Result<RegGuard, String> {
    let w = wide(sub);
    let mut k = HKEY::default();
    let r = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_ALL_ACCESS,
            None,
            &mut k,
            None,
        )
    };
    if r == ERROR_SUCCESS {
        Ok(RegGuard(k))
    } else {
        Err(format!("RegCreateKeyExW({sub}) failed: {}", r.0))
    }
}

fn set_sz(key: &RegGuard, name: &str, value: &str) -> Result<(), String> {
    let n = wide(name);
    let v = wide(value);
    let bytes = unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2) };
    let r = unsafe {
        RegSetValueExW(
            key.0,
            if name.is_empty() { PCWSTR::null() } else { PCWSTR(n.as_ptr()) },
            None,
            REG_SZ,
            Some(bytes),
        )
    };
    if r == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("RegSetValueExW({name}) failed: {}", r.0))
    }
}

fn set_dword(key: &RegGuard, name: &str, value: u32) -> Result<(), String> {
    let n = wide(name);
    let bytes = value.to_le_bytes();
    let r = unsafe { RegSetValueExW(key.0, PCWSTR(n.as_ptr()), None, REG_DWORD, Some(&bytes)) };
    if r == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("RegSetValueExW({name}) failed: {}", r.0))
    }
}

fn set_raw(key: &RegGuard, name: &str, val: &RawValue) -> Result<(), String> {
    let n = wide(name);
    let r = unsafe {
        RegSetValueExW(
            key.0,
            if name.is_empty() { PCWSTR::null() } else { PCWSTR(n.as_ptr()) },
            None,
            REG_VALUE_TYPE(val.ty),
            Some(&val.data),
        )
    };
    if r == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("RegSetValueExW({name}) failed: {}", r.0))
    }
}

fn read_raw(root: HKEY, sub: &str, name: &str) -> Option<RawValue> {
    let k = open_key(root, sub, KEY_READ)?;
    let n = wide(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut len = 0u32;
    let name_ptr = if name.is_empty() { PCWSTR::null() } else { PCWSTR(n.as_ptr()) };
    let r = unsafe { RegQueryValueExW(k.0, name_ptr, None, Some(&mut ty), None, Some(&mut len)) };
    if r != ERROR_SUCCESS {
        return None;
    }
    let mut data = vec![0u8; len as usize];
    let r = unsafe { RegQueryValueExW(k.0, name_ptr, None, Some(&mut ty), Some(data.as_mut_ptr()), Some(&mut len)) };
    if r != ERROR_SUCCESS {
        return None;
    }
    data.truncate(len as usize);
    Some(RawValue { ty: ty.0, data })
}

fn read_sz(root: HKEY, sub: &str, name: &str) -> Option<String> {
    let s = wide(sub);
    let n = wide(name);
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            PCWSTR(s.as_ptr()),
            if name.is_empty() { PCWSTR::null() } else { PCWSTR(n.as_ptr()) },
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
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

fn read_dword(root: HKEY, sub: &str, name: &str) -> Option<u32> {
    let s = wide(sub);
    let n = wide(name);
    let mut val = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            PCWSTR(s.as_ptr()),
            PCWSTR(n.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    (r == ERROR_SUCCESS).then_some(val)
}

fn delete_value(root: HKEY, sub: &str, name: &str) {
    if let Some(k) = open_key(root, sub, KEY_SET_VALUE) {
        let n = wide(name);
        let ptr = if name.is_empty() { PCWSTR::null() } else { PCWSTR(n.as_ptr()) };
        unsafe {
            let _ = RegDeleteValueW(k.0, ptr);
        }
    }
}

fn delete_tree(root: HKEY, sub: &str) {
    let w = wide(sub);
    unsafe {
        let _ = RegDeleteTreeW(root, PCWSTR(w.as_ptr()));
    }
}

fn delete_key_if_empty(root: HKEY, sub: &str) {
    let Some(k) = open_key(root, sub, KEY_READ) else { return };
    let mut subkeys = 0u32;
    let mut values = 0u32;
    let r = unsafe {
        RegQueryInfoKeyW(
            k.0,
            None,
            None,
            None,
            Some(&mut subkeys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    };
    drop(k);
    if r == ERROR_SUCCESS && subkeys == 0 && values == 0 {
        let w = wide(sub);
        unsafe {
            let _ = RegDeleteKeyW(root, PCWSTR(w.as_ptr()));
        }
    }
}

fn notify_shell() {
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

fn parse_exe_from_cmd(cmd: &str) -> String {
    let t = cmd.trim();
    if let Some(rest) = t.strip_prefix('"') {
        rest.split('"').next().unwrap_or("").to_string()
    } else {
        t.split_whitespace().next().unwrap_or("").to_string()
    }
}

fn is_snip_exe_str(s: &str) -> bool {
    let exe = parse_exe_from_cmd(s);
    Path::new(&exe)
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("snip.exe"))
        .unwrap_or(false)
}

fn raw_is_snip_exe(v: &Option<RawValue>) -> bool {
    let Some(raw) = v else { return false };
    if raw.ty != REG_SZ.0 && raw.ty != REG_EXPAND_SZ.0 {
        return false;
    }
    let u16s: Vec<u16> = raw.data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let len = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
    let text = String::from_utf16_lossy(&u16s[..len]);
    is_snip_exe_str(&text)
}

// ── backup & restore ───────────────────────────────────────────────────────────────────────────────────────

fn capture_protocol_backup(env: &Env, proto: &str) -> ProtocolBackup {
    let base = env.classes(proto);
    let existed = key_exists(HKEY_CURRENT_USER, &base);
    let mut command = read_raw(HKEY_CURRENT_USER, &format!("{base}\\shell\\open\\command"), "");
    let mut default_icon = read_raw(HKEY_CURRENT_USER, &format!("{base}\\DefaultIcon"), "");
    // Older Snip versions wrote ms-screenclip directly without a backup: don't snapshot Snip's own command as "original Windows".
    if raw_is_snip_exe(&command) {
        command = None;
    }
    if raw_is_snip_exe(&default_icon) {
        default_icon = None;
    }
    ProtocolBackup {
        existed,
        default_val: read_raw(HKEY_CURRENT_USER, &base, ""),
        url_protocol: read_raw(HKEY_CURRENT_USER, &base, "URL Protocol"),
        default_icon,
        command,
    }
}

fn capture_app_path_backup(env: &Env) -> AppPathBackup {
    let key = env.app_paths("SnippingTool.exe");
    let existed = key_exists(HKEY_CURRENT_USER, &key);
    let default_val = read_raw(HKEY_CURRENT_USER, &key, "");
    if raw_is_snip_exe(&default_val) {
        return AppPathBackup { existed: false, default_val: None, path_val: None };
    }
    AppPathBackup {
        existed,
        default_val,
        path_val: read_raw(HKEY_CURRENT_USER, &key, "Path"),
    }
}

fn load_backup(env: &Env) -> Option<Backup> {
    let json = read_sz(HKEY_CURRENT_USER, &env.backup_key(), BACKUP_VALUE)?;
    serde_json::from_str(&json).ok()
}

fn save_backup_if_missing(env: &Env) -> Result<(), String> {
    if load_backup(env).is_some() {
        return Ok(());
    }
    let b = Backup {
        version: BACKUP_VERSION,
        screenclip: capture_protocol_backup(env, "ms-screenclip"),
        screensketch: capture_protocol_backup(env, "ms-screensketch"),
        snipping_tool_app_path: capture_app_path_backup(env),
        print_screen_enabled: read_raw(HKEY_CURRENT_USER, &env.keyboard_key, "PrintScreenKeyForSnippingEnabled"),
    };
    let json = serde_json::to_string(&b).map_err(|e| e.to_string())?;
    let k = create_key(HKEY_CURRENT_USER, &env.backup_key())?;
    set_sz(&k, BACKUP_VALUE, &json)
}

fn restore_protocol(env: &Env, proto: &str, prog_id: &str, b: Option<&ProtocolBackup>) -> Result<(), String> {
    let base = env.classes(proto);
    let owp = format!("{base}\\OpenWithProgids");
    delete_value(HKEY_CURRENT_USER, &owp, prog_id);
    delete_key_if_empty(HKEY_CURRENT_USER, &owp);

    let cmd_key = format!("{base}\\shell\\open\\command");
    let icon_key = format!("{base}\\DefaultIcon");

    match b {
        Some(pb) => {
            if let Some(v) = &pb.command {
                let k = create_key(HKEY_CURRENT_USER, &cmd_key)?;
                set_raw(&k, "", v)?;
            } else {
                delete_value(HKEY_CURRENT_USER, &cmd_key, "");
                delete_key_if_empty(HKEY_CURRENT_USER, &cmd_key);
                delete_key_if_empty(HKEY_CURRENT_USER, &format!("{base}\\shell\\open"));
                delete_key_if_empty(HKEY_CURRENT_USER, &format!("{base}\\shell"));
            }
            if let Some(v) = &pb.default_icon {
                let k = create_key(HKEY_CURRENT_USER, &icon_key)?;
                set_raw(&k, "", v)?;
            } else {
                delete_value(HKEY_CURRENT_USER, &icon_key, "");
                delete_key_if_empty(HKEY_CURRENT_USER, &icon_key);
            }
            if pb.existed {
                if let Some(v) = &pb.default_val {
                    let k = create_key(HKEY_CURRENT_USER, &base)?;
                    set_raw(&k, "", v)?;
                } else {
                    delete_value(HKEY_CURRENT_USER, &base, "");
                }
                if let Some(v) = &pb.url_protocol {
                    let k = create_key(HKEY_CURRENT_USER, &base)?;
                    set_raw(&k, "URL Protocol", v)?;
                } else {
                    delete_value(HKEY_CURRENT_USER, &base, "URL Protocol");
                }
            } else {
                delete_value(HKEY_CURRENT_USER, &base, "");
                delete_value(HKEY_CURRENT_USER, &base, "URL Protocol");
                delete_key_if_empty(HKEY_CURRENT_USER, &base);
            }
        }
        None => {
            // No backup: only remove values that point to Snip.
            if read_sz(HKEY_CURRENT_USER, &cmd_key, "").as_deref().map(is_snip_exe_str).unwrap_or(false) {
                delete_value(HKEY_CURRENT_USER, &cmd_key, "");
                delete_key_if_empty(HKEY_CURRENT_USER, &cmd_key);
                delete_key_if_empty(HKEY_CURRENT_USER, &format!("{base}\\shell\\open"));
                delete_key_if_empty(HKEY_CURRENT_USER, &format!("{base}\\shell"));
            }
            if read_sz(HKEY_CURRENT_USER, &icon_key, "").as_deref().map(is_snip_exe_str).unwrap_or(false) {
                delete_value(HKEY_CURRENT_USER, &icon_key, "");
                delete_key_if_empty(HKEY_CURRENT_USER, &icon_key);
            }
        }
    }
    Ok(())
}

// ── apply / restore ────────────────────────────────────────────────────────────────────────────────────────

pub fn apply() -> Result<DefaultSnipStatus, String> {
    apply_in(&Env::production(), &exe_path())
}

pub fn apply_in(env: &Env, exe: &Path) -> Result<DefaultSnipStatus, String> {
    save_backup_if_missing(env)?;

    let exe_str = exe.to_string_lossy().into_owned();
    let exe_dir = exe.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let cmd = format!("\"{exe_str}\" \"%1\"");
    let icon = format!("\"{exe_str}\",0");

    // 1. ProgIDs for Windows 11 Default Apps & protocol delegation.
    for (prog_id, friendly) in [
        (PROGID_SCREENCLIP, "Snip Screen Clip"),
        (PROGID_SCREENSKETCH, "Snip Screen Sketch"),
    ] {
        let base = env.classes(prog_id);
        let k = create_key(HKEY_CURRENT_USER, &base)?;
        set_sz(&k, "", friendly)?;
        set_sz(&k, "FriendlyTypeName", friendly)?;
        set_sz(&k, "URL Protocol", "")?;

        let app = create_key(HKEY_CURRENT_USER, &format!("{base}\\Application"))?;
        set_sz(&app, "ApplicationName", APP_REG_NAME)?;
        set_sz(&app, "ApplicationDescription", APP_DESCRIPTION)?;
        set_sz(&app, "ApplicationIcon", &icon)?;

        let di = create_key(HKEY_CURRENT_USER, &format!("{base}\\DefaultIcon"))?;
        set_sz(&di, "", &icon)?;

        let oc = create_key(HKEY_CURRENT_USER, &format!("{base}\\shell\\open\\command"))?;
        set_sz(&oc, "", &cmd)?;
    }

    // 2. Applications\snip.exe.
    let app_base = env.classes("Applications\\snip.exe");
    let ak = create_key(HKEY_CURRENT_USER, &app_base)?;
    set_sz(&ak, "FriendlyAppName", APP_REG_NAME)?;
    let adi = create_key(HKEY_CURRENT_USER, &format!("{app_base}\\DefaultIcon"))?;
    set_sz(&adi, "", &icon)?;
    let ao = create_key(HKEY_CURRENT_USER, &format!("{app_base}\\shell\\open"))?;
    set_sz(&ao, "FriendlyAppName", APP_REG_NAME)?;
    let aoc = create_key(HKEY_CURRENT_USER, &format!("{app_base}\\shell\\open\\command"))?;
    set_sz(&aoc, "", &cmd)?;

    // 3. Direct per-user protocol handlers + OpenWithProgids for ms-screenclip and ms-screensketch.
    for (proto, prog_id) in [("ms-screenclip", PROGID_SCREENCLIP), ("ms-screensketch", PROGID_SCREENSKETCH)] {
        let base = env.classes(proto);
        let pk = create_key(HKEY_CURRENT_USER, &base)?;
        set_sz(&pk, "", &format!("URL:{proto}"))?;
        set_sz(&pk, "URL Protocol", "")?;
        let pdi = create_key(HKEY_CURRENT_USER, &format!("{base}\\DefaultIcon"))?;
        set_sz(&pdi, "", &icon)?;
        let owp = create_key(HKEY_CURRENT_USER, &format!("{base}\\OpenWithProgids"))?;
        set_sz(&owp, prog_id, "")?;
        let poc = create_key(HKEY_CURRENT_USER, &format!("{base}\\shell\\open\\command"))?;
        set_sz(&poc, "", &cmd)?;
    }

    // 4. Capabilities + URLAssociations + RegisteredApplications (official Windows Default Apps contract).
    let cap_path = env.capabilities();
    let cap = create_key(HKEY_CURRENT_USER, &cap_path)?;
    set_sz(&cap, "ApplicationName", APP_REG_NAME)?;
    set_sz(&cap, "ApplicationDescription", APP_DESCRIPTION)?;
    set_sz(&cap, "ApplicationIcon", &icon)?;

    let urls = create_key(HKEY_CURRENT_USER, &format!("{cap_path}\\URLAssociations"))?;
    set_sz(&urls, "ms-screenclip", PROGID_SCREENCLIP)?;
    set_sz(&urls, "ms-screensketch", PROGID_SCREENSKETCH)?;

    let reg_apps = create_key(HKEY_CURRENT_USER, &env.registered_apps())?;
    set_sz(&reg_apps, APP_REG_NAME, &cap_path)?;

    // 5. App Paths: Win+R → "SnippingTool" or "snip" opens Snip.
    for exe_name in ["SnippingTool.exe", "snip.exe"] {
        let ap = create_key(HKEY_CURRENT_USER, &env.app_paths(exe_name))?;
        set_sz(&ap, "", &exe_str)?;
        if !exe_dir.is_empty() {
            set_sz(&ap, "Path", &exe_dir)?;
        }
    }

    // 6. Stop Windows' own Screen Snipping from hijacking the Print Screen key.
    let kb = create_key(HKEY_CURRENT_USER, &env.keyboard_key)?;
    set_dword(&kb, "PrintScreenKeyForSnippingEnabled", 0)?;

    if env.live_shell {
        notify_shell();
    }
    Ok(status_in(env, exe))
}

pub fn restore() -> Result<DefaultSnipStatus, String> {
    restore_in(&Env::production(), &exe_path())
}

pub fn restore_in(env: &Env, exe: &Path) -> Result<DefaultSnipStatus, String> {
    let backup = load_backup(env);

    // 1. Remove Snip from RegisteredApplications and delete Snip's own keys.
    delete_value(HKEY_CURRENT_USER, &env.registered_apps(), APP_REG_NAME);
    delete_tree(HKEY_CURRENT_USER, &env.capabilities());
    delete_tree(HKEY_CURRENT_USER, &env.classes(PROGID_SCREENCLIP));
    delete_tree(HKEY_CURRENT_USER, &env.classes(PROGID_SCREENSKETCH));
    delete_tree(HKEY_CURRENT_USER, &env.classes("Applications\\snip.exe"));
    delete_tree(HKEY_CURRENT_USER, &env.app_paths("snip.exe"));

    // 2. Restore ms-screenclip and ms-screensketch.
    restore_protocol(env, "ms-screenclip", PROGID_SCREENCLIP, backup.as_ref().map(|b| &b.screenclip))?;
    restore_protocol(env, "ms-screensketch", PROGID_SCREENSKETCH, backup.as_ref().map(|b| &b.screensketch))?;

    // 3. Restore App Paths\SnippingTool.exe.
    let ap_key = env.app_paths("SnippingTool.exe");
    match backup.as_ref().map(|b| &b.snipping_tool_app_path) {
        Some(ab) if ab.existed => {
            if let Some(v) = &ab.default_val {
                let k = create_key(HKEY_CURRENT_USER, &ap_key)?;
                set_raw(&k, "", v)?;
            } else {
                delete_value(HKEY_CURRENT_USER, &ap_key, "");
            }
            if let Some(v) = &ab.path_val {
                let k = create_key(HKEY_CURRENT_USER, &ap_key)?;
                set_raw(&k, "Path", v)?;
            } else {
                delete_value(HKEY_CURRENT_USER, &ap_key, "Path");
            }
        }
        Some(_) => {
            delete_tree(HKEY_CURRENT_USER, &ap_key);
        }
        None => {
            if read_sz(HKEY_CURRENT_USER, &ap_key, "").as_deref().map(is_snip_exe_str).unwrap_or(false) {
                delete_tree(HKEY_CURRENT_USER, &ap_key);
            }
        }
    }

    // 4. Restore PrintScreenKeyForSnippingEnabled.
    if let Some(b) = &backup {
        match &b.print_screen_enabled {
            Some(v) => {
                let k = create_key(HKEY_CURRENT_USER, &env.keyboard_key)?;
                set_raw(&k, "PrintScreenKeyForSnippingEnabled", v)?;
            }
            None => {
                delete_value(HKEY_CURRENT_USER, &env.keyboard_key, "PrintScreenKeyForSnippingEnabled");
            }
        }
    }

    // 5. Remove the backup key (and Snip parent if empty).
    delete_tree(HKEY_CURRENT_USER, &env.backup_key());
    delete_key_if_empty(HKEY_CURRENT_USER, &format!("{}\\Snip", env.software_root));

    if env.live_shell {
        notify_shell();
    }
    Ok(status_in(env, exe))
}

// ── live status ────────────────────────────────────────────────────────────────────────────────────────────

/// Is Windows' own Store Snipping Tool (`Microsoft.ScreenSketch`) actually installed for this user?
/// Ignores leftover `_neutral_split.` / `_neutral_~_` resource stubs that lack an `App` subkey.
fn snipping_tool_installed() -> bool {
    let base = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";
    let Some(key) = open_key(HKEY_CURRENT_USER, base, KEY_READ) else {
        return false;
    };
    let mut i = 0u32;
    loop {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        let r = unsafe {
            RegEnumKeyExW(
                key.0,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if r != ERROR_SUCCESS {
            return false;
        }
        let pkg = String::from_utf16_lossy(&name[..len as usize]);
        if is_real_screen_sketch_package(&pkg) && key_exists(HKEY_CURRENT_USER, &format!("{base}\\{pkg}\\App")) {
            return true;
        }
        i += 1;
    }
}

fn is_real_screen_sketch_package(pkg: &str) -> bool {
    pkg.starts_with("Microsoft.ScreenSketch_") && !pkg.contains("_neutral_split.") && !pkg.contains("_neutral_~_")
}

fn query_effective_prog_id(proto: &str) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Ok(reg) = CoCreateInstance::<_, IApplicationAssociationRegistration>(
            &ApplicationAssociationRegistration,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            let w = wide(proto);
            if let Ok(pwstr) = reg.QueryCurrentDefault(PCWSTR(w.as_ptr()), AT_URLPROTOCOL, AL_EFFECTIVE) {
                let s = pwstr.to_string().ok();
                CoTaskMemFree(Some(pwstr.0 as *const _));
                if let Some(s) = s.filter(|x| !x.is_empty()) {
                    return Some(s);
                }
            }
        }
    }
    // Fallback to direct registry lookup.
    if let Some(p) = read_sz(
        HKEY_CURRENT_USER,
        &format!("Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\{proto}\\UserChoiceLatest\\ProgId"),
        "ProgId",
    ) {
        if !p.is_empty() {
            return Some(p);
        }
    }
    if let Some(p) = read_sz(
        HKEY_CURRENT_USER,
        &format!("Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\{proto}\\UserChoice"),
        "ProgId",
    ) {
        if !p.is_empty() {
            return Some(p);
        }
    }
    if read_sz(HKEY_CLASSES_ROOT, &format!("{proto}\\shell\\open\\command"), "").is_some() {
        return Some(proto.to_string());
    }
    None
}

fn assoc_query(proto: &str, which: ASSOCSTR) -> Option<String> {
    let w = wide(proto);
    let mut len = 512u32;
    let mut buf = vec![0u16; len as usize];
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            which,
            PCWSTR(w.as_ptr()),
            PCWSTR::null(),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    if hr.is_ok() && len > 1 {
        let actual = (len as usize).saturating_sub(1).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..actual]);
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

fn inspect_protocol_live(proto: &str) -> (bool, String) {
    if let Some(cmd) = assoc_query(proto, ASSOCSTR_COMMAND) {
        if is_snip_exe_str(&cmd) {
            return (true, "Snip".into());
        }
        if cmd.to_ascii_lowercase().contains("openwith.exe") {
            return (false, "Not set".into());
        }
    }
    let Some(prog_id) = query_effective_prog_id(proto) else {
        return (false, "None".into());
    };
    if prog_id.eq_ignore_ascii_case(PROGID_SCREENCLIP) || prog_id.eq_ignore_ascii_case(PROGID_SCREENSKETCH) {
        return (true, "Snip".into());
    }
    if let Some(cmd) = read_sz(HKEY_CLASSES_ROOT, &format!("{prog_id}\\shell\\open\\command"), "") {
        if is_snip_exe_str(&cmd) {
            return (true, "Snip".into());
        }
    }
    if let Some(friendly) = assoc_query(proto, ASSOCSTR_FRIENDLYAPPNAME) {
        if friendly.eq_ignore_ascii_case("Snip") {
            return (true, "Snip".into());
        }
        if friendly.eq_ignore_ascii_case("Pick an app") {
            return (false, "Not set".into());
        }
        return (false, friendly);
    }
    if prog_id.starts_with("AppX") {
        return (false, "Windows (Screen Snipping)".into());
    }
    (false, prog_id)
}

fn inspect_protocol_in_env(env: &Env, proto: &str) -> (bool, String) {
    let cmd = read_sz(HKEY_CURRENT_USER, &format!("{}\\shell\\open\\command", env.classes(proto)), "");
    if let Some(c) = cmd {
        if is_snip_exe_str(&c) {
            return (true, "Snip".into());
        }
        return (false, parse_exe_from_cmd(&c));
    }
    (false, "None".into())
}

pub fn status() -> DefaultSnipStatus {
    status_in(&Env::production(), &exe_path())
}

pub fn status_in(env: &Env, exe: &Path) -> DefaultSnipStatus {
    let cur_exe = exe.to_string_lossy().into_owned();
    let reg_cap = read_sz(HKEY_CURRENT_USER, &env.registered_apps(), APP_REG_NAME);
    let reg_cmd = read_sz(
        HKEY_CURRENT_USER,
        &format!("{}\\shell\\open\\command", env.classes(PROGID_SCREENCLIP)),
        "",
    );
    let registered_exe = reg_cmd.as_deref().map(parse_exe_from_cmd).filter(|s| !s.is_empty());
    let app_path_exe = read_sz(HKEY_CURRENT_USER, &env.app_paths("SnippingTool.exe"), "");
    let app_path_registered = app_path_exe
        .as_deref()
        .map(|p| p.eq_ignore_ascii_case(&cur_exe))
        .unwrap_or(false);
    let windows_print_screen_disabled =
        read_dword(HKEY_CURRENT_USER, &env.keyboard_key, "PrintScreenKeyForSnippingEnabled") == Some(0);
    let applied = reg_cap.is_some()
        && registered_exe.as_deref().map(|p| p.eq_ignore_ascii_case(&cur_exe)).unwrap_or(false)
        && app_path_registered
        && windows_print_screen_disabled;

    let (screenclip_default, screenclip_handler) = if env.live_shell {
        inspect_protocol_live("ms-screenclip")
    } else {
        inspect_protocol_in_env(env, "ms-screenclip")
    };
    let (screensketch_default, screensketch_handler) = if env.live_shell {
        inspect_protocol_live("ms-screensketch")
    } else {
        inspect_protocol_in_env(env, "ms-screensketch")
    };

    DefaultSnipStatus {
        applied,
        registered_exe,
        current_exe: cur_exe,
        screenclip_default,
        screenclip_handler,
        screensketch_default,
        screensketch_handler,
        app_path_registered,
        windows_print_screen_disabled,
        snipping_tool_installed: if env.live_shell { snipping_tool_installed() } else { false },
        has_backup: load_backup(env).is_some(),
    }
}

/// Opens Windows 11 Settings → Apps → Default apps directly on Snip's page so the user can assign
/// `ms-screenclip` and `ms-screensketch` via Windows' official UI.
pub fn open_default_apps() -> Result<(), String> {
    if !status().applied {
        let _ = apply();
    }
    if !open_checked("ms-settings:defaultapps?registeredAppUser=Snip") && !open_checked("ms-settings:defaultapps") {
        return Err("couldn't open Windows Default Apps settings".into());
    }
    Ok(())
}

/// Removes Microsoft's Store Snipping Tool (`Microsoft.ScreenSketch`) for the current user (no admin required).
/// Reversible at any time from the Microsoft Store.
pub fn remove_windows_snipping_tool() -> Result<DefaultSnipStatus, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let out = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "Get-AppxPackage -Name Microsoft.ScreenSketch | Remove-AppxPackage",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("couldn't run PowerShell: {e}"))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "couldn't remove Windows Snipping Tool".into()
        } else {
            err
        });
    }
    Ok(status())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    struct ScratchEnv {
        env: Env,
        root: String,
    }

    impl ScratchEnv {
        fn new(label: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let root = format!("Software\\SnipTest\\{label}-{}-{n}", std::process::id());
            let env = Env {
                software_root: format!("{root}\\Software"),
                keyboard_key: format!("{root}\\Keyboard"),
                live_shell: false,
            };
            Self { env, root }
        }
    }

    impl Drop for ScratchEnv {
        fn drop(&mut self) {
            delete_tree(HKEY_CURRENT_USER, &self.root);
        }
    }

    #[test]
    fn apply_registers_all_entries_and_restore_cleans_up_when_empty_before() {
        let s = ScratchEnv::new("clean");
        let exe = PathBuf::from(r"C:\Tools\Snip\snip.exe");

        let before = status_in(&s.env, &exe);
        assert!(!before.applied);
        assert!(!before.has_backup);

        let after = apply_in(&s.env, &exe).unwrap();
        assert!(after.applied);
        assert!(after.screenclip_default);
        assert!(after.screensketch_default);
        assert!(after.app_path_registered);
        assert!(after.windows_print_screen_disabled);
        assert!(after.has_backup);
        assert_eq!(after.registered_exe.as_deref(), Some(r"C:\Tools\Snip\snip.exe"));
        assert_eq!(
            read_sz(HKEY_CURRENT_USER, &s.env.registered_apps(), APP_REG_NAME),
            Some(s.env.capabilities())
        );
        assert_eq!(
            read_sz(HKEY_CURRENT_USER, &format!("{}\\URLAssociations", s.env.capabilities()), "ms-screenclip").as_deref(),
            Some(PROGID_SCREENCLIP)
        );
        assert_eq!(
            read_sz(HKEY_CURRENT_USER, &format!("{}\\URLAssociations", s.env.capabilities()), "ms-screensketch").as_deref(),
            Some(PROGID_SCREENSKETCH)
        );
        assert_eq!(
            read_dword(HKEY_CURRENT_USER, &s.env.keyboard_key, "PrintScreenKeyForSnippingEnabled"),
            Some(0)
        );

        // Re-applying with a moved exe updates paths without losing the original empty backup.
        let moved = PathBuf::from(r"C:\Users\Demo\AppData\Local\Programs\Snip\snip.exe");
        let moved_st = apply_in(&s.env, &moved).unwrap();
        assert!(moved_st.applied);
        assert_eq!(moved_st.registered_exe.as_deref(), Some(r"C:\Users\Demo\AppData\Local\Programs\Snip\snip.exe"));

        // Restore removes everything cleanly.
        let restored = restore_in(&s.env, &moved).unwrap();
        assert!(!restored.applied);
        assert!(!restored.screenclip_default);
        assert!(!restored.screensketch_default);
        assert!(!restored.app_path_registered);
        assert!(!restored.windows_print_screen_disabled);
        assert!(!restored.has_backup);
        assert!(read_sz(HKEY_CURRENT_USER, &s.env.registered_apps(), APP_REG_NAME).is_none());
        assert!(!key_exists(HKEY_CURRENT_USER, &s.env.classes("ms-screenclip")));
        assert!(!key_exists(HKEY_CURRENT_USER, &s.env.classes("ms-screensketch")));
        assert!(!key_exists(HKEY_CURRENT_USER, &s.env.app_paths("SnippingTool.exe")));
        assert!(read_dword(HKEY_CURRENT_USER, &s.env.keyboard_key, "PrintScreenKeyForSnippingEnabled").is_none());
    }

    #[test]
    fn restore_puts_back_preexisting_values_and_ignores_legacy_snip_command() {
        let s = ScratchEnv::new("preserve");
        let exe = PathBuf::from(r"C:\Tools\Snip\snip.exe");

        // Pre-existing Windows PrintScreen = 1, pre-existing ms-screensketch URL Protocol stub,
        // and a legacy Snip ms-screenclip command (which should NOT be restored as "Windows").
        let kb = create_key(HKEY_CURRENT_USER, &s.env.keyboard_key).unwrap();
        set_dword(&kb, "PrintScreenKeyForSnippingEnabled", 1).unwrap();
        let sk = create_key(HKEY_CURRENT_USER, &s.env.classes("ms-screensketch")).unwrap();
        set_sz(&sk, "URL Protocol", "").unwrap();
        let old_sc = create_key(HKEY_CURRENT_USER, &format!("{}\\shell\\open\\command", s.env.classes("ms-screenclip"))).unwrap();
        set_sz(&old_sc, "", r#""C:\Old\snip.exe" "%1""#).unwrap();

        apply_in(&s.env, &exe).unwrap();
        assert_eq!(read_dword(HKEY_CURRENT_USER, &s.env.keyboard_key, "PrintScreenKeyForSnippingEnabled"), Some(0));

        restore_in(&s.env, &exe).unwrap();
        assert_eq!(read_dword(HKEY_CURRENT_USER, &s.env.keyboard_key, "PrintScreenKeyForSnippingEnabled"), Some(1));
        assert!(key_exists(HKEY_CURRENT_USER, &s.env.classes("ms-screensketch")));
        assert_eq!(read_sz(HKEY_CURRENT_USER, &s.env.classes("ms-screensketch"), "URL Protocol").as_deref(), Some(""));
        assert!(read_sz(HKEY_CURRENT_USER, &format!("{}\\shell\\open\\command", s.env.classes("ms-screensketch")), "").is_none());
        // Legacy Snip command on ms-screenclip was removed rather than restored.
        assert!(read_sz(HKEY_CURRENT_USER, &format!("{}\\shell\\open\\command", s.env.classes("ms-screenclip")), "").is_none());
    }

    #[test]
    fn split_resource_packages_do_not_count_as_installed_snipping_tool() {
        assert!(!is_real_screen_sketch_package(
            "Microsoft.ScreenSketch_11.2605.36.0_neutral_split.scale-125_8wekyb3d8bbwe"
        ));
        assert!(!is_real_screen_sketch_package(
            "Microsoft.ScreenSketch_11.2605.36.0_neutral_~_8wekyb3d8bbwe"
        ));
        assert!(is_real_screen_sketch_package(
            "Microsoft.ScreenSketch_11.2605.38.0_x64__8wekyb3d8bbwe"
        ));
    }
}
