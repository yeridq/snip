//! Audio endpoints for the settings: outputs (recorded through loopback) and inputs (microphones).

use windows::core::PWSTR;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};

use crate::util::{ComGuard, Context, Result};

#[derive(Clone, Debug)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

fn list(flow: EDataFlow) -> Result<Vec<AudioDevice>> {
    let _com = ComGuard::mta();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ctx("audio devices")?;
        let default_id = en
            .GetDefaultAudioEndpoint(flow, eConsole)
            .and_then(|d| d.GetId())
            .map(|p| take(p))
            .unwrap_or_default();
        let all = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE).ctx("listing audio devices")?;
        let mut out = Vec::new();
        for i in 0..all.GetCount()? {
            let Ok(d) = all.Item(i) else { continue };
            let Ok(id) = d.GetId().map(|p| take(p)) else { continue };
            let name = d
                .OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                .and_then(|v| PropVariantToStringAlloc(&v))
                .map(|p| take(p))
                .unwrap_or_else(|_| "Audio device".to_string());
            out.push(AudioDevice { is_default: id == default_id, id, name });
        }
        out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
        Ok(out)
    }
}

/// Playback devices (what "PC audio" records).
pub fn outputs() -> Result<Vec<AudioDevice>> {
    list(eRender)
}

/// Recording devices (microphones).
pub fn inputs() -> Result<Vec<AudioDevice>> {
    list(eCapture)
}
