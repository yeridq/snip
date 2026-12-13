//! The encoders, driven directly: the GPU's H.264/HEVC encoder (an asynchronous Media Foundation transform fed
//! with NV12 textures) and the Windows AAC encoder for each audio track. Both hand out compressed packets, so
//! one encoding can feed a file and the instant-replay buffer at the same time.

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Arc;

use parking_lot::Mutex;
use windows::core::{implement, Interface, Ref, GUID, PWSTR};
use windows::Win32::Foundation::{E_NOTIMPL, LUID, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};

use crate::align::{frames_to_100ns, CHANNELS, RATE};
use crate::gpu::{Gpu, Slots};
use crate::mux::MuxMsg;
use crate::util::{Context, Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
}

/// One compressed frame of a stream on the session clock (100 ns; 0 = the session's first frame).
#[derive(Clone, Debug)]
pub struct Packet {
    pub time: i64,
    pub dur: i64,
    pub key: bool,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct EncoderInfo {
    pub name: String,
    pub hardware: bool,
}

/// Media Foundation for the current thread's work (reference counted by Windows).
pub struct MfLife;

impl MfLife {
    pub fn start() -> Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.ctx("MFStartup")?;
        Ok(MfLife)
    }
}

impl Drop for MfLife {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

pub(crate) fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

pub(crate) unsafe fn attributes(n: u32) -> Result<IMFAttributes> {
    let mut a = None;
    MFCreateAttributes(&mut a, n).ctx("MFCreateAttributes")?;
    Ok(a.ok_or("no attributes")?)
}

/// A media type as bytes, so it can travel between threads (Media Foundation objects stay on theirs).
pub(crate) unsafe fn type_blob(t: &IMFMediaType) -> Result<Vec<u8>> {
    let n = MFGetAttributesAsBlobSize(t).ctx("media type size")?;
    let mut buf = vec![0u8; n as usize];
    MFGetAttributesAsBlob(t, &mut buf).ctx("media type")?;
    Ok(buf)
}

pub(crate) unsafe fn type_from_blob(b: &[u8]) -> Result<IMFMediaType> {
    let t = MFCreateMediaType()?;
    MFInitAttributesFromBlob(&t, b).ctx("media type from bytes")?;
    Ok(t)
}

unsafe fn string_attr(a: &IMFAttributes, key: &GUID) -> Option<String> {
    let mut p = PWSTR::null();
    let mut n = 0u32;
    a.GetAllocatedString(key, &mut p, &mut n).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

fn var_u32(v: u32) -> VARIANT {
    let mut var = VARIANT::default();
    unsafe {
        let inner = &mut *var.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = v;
    }
    var
}

fn var_bool(v: bool) -> VARIANT {
    let mut var = VARIANT::default();
    unsafe {
        let inner = &mut *var.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = if v { VARIANT_TRUE } else { VARIANT_FALSE };
    }
    var
}

unsafe fn set_color(t: &IMFMediaType) -> Result<()> {
    t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
    t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
    t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
    t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
    Ok(())
}

// ── video ────────────────────────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
pub struct VideoSetup {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub codec: Codec,
}

/// The hardware encoders for the GPU the device runs on, best first.
unsafe fn find_encoder(codec: Codec, luid: LUID) -> Result<(IMFActivate, EncoderInfo)> {
    let subtype = match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
    };
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    let by_adapter = attributes(1)?;
    let luid_bytes = std::slice::from_raw_parts(&luid as *const LUID as *const u8, std::mem::size_of::<LUID>());
    by_adapter.SetBlob(&MFT_ENUM_ADAPTER_LUID, luid_bytes)?;
    let mut found = MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &by_adapter, &mut list, &mut n)
        .is_ok()
        && n > 0;
    if !found {
        if !list.is_null() {
            CoTaskMemFree(Some(list as *const _));
            list = std::ptr::null_mut();
        }
        n = 0;
        found = MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &mut list, &mut n).is_ok() && n > 0;
    }
    if !found || list.is_null() {
        return Err("this PC has no hardware video encoder for this format".into());
    }
    let mut chosen = None;
    for item in std::slice::from_raw_parts_mut(list, n as usize).iter_mut() {
        let a = item.take();
        if chosen.is_none() {
            chosen = a;
        }
    }
    CoTaskMemFree(Some(list as *const _));
    let activate = chosen.ok_or("no video encoder")?;
    let name = string_attr(&activate, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_else(|| "Hardware encoder".into());
    Ok((activate, EncoderInfo { name, hardware: true }))
}

/// The GPU encoder, set up and streaming. Lives on one thread.
pub struct VideoEncoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    api: Option<ICodecAPI>,
    activate: IMFActivate,
    _manager: IMFDXGIDeviceManager,
    provides_samples: bool,
    out_cb: u32,
    scratch_sample: Option<IMFSample>,
    default_dur: i64,
    pub info: EncoderInfo,
}

impl VideoEncoder {
    pub fn create(gpu: &Gpu, s: &VideoSetup) -> Result<VideoEncoder> {
        unsafe {
            let mut token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager).ctx("MFCreateDXGIDeviceManager")?;
            let manager: IMFDXGIDeviceManager = manager.ok_or("no device manager")?;
            manager.ResetDevice(&gpu.device, token).ctx("ResetDevice")?;

            let (activate, info) = find_encoder(s.codec, gpu.luid)?;
            let transform: IMFTransform = activate.ActivateObject().ctx("starting the video encoder")?;
            let attrs = transform.GetAttributes().ctx("encoder attributes")?;
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
                return Err("the video encoder is not a hardware (asynchronous) encoder".into());
            }
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).ctx("unlocking the encoder")?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .ctx("handing the GPU to the encoder")?;

            // Rate control before the types (some encoders only take it then), the rest is best effort.
            let api: Option<ICodecAPI> = transform.cast().ok();
            if let Some(api) = &api {
                let set = |g: &GUID, v: VARIANT| {
                    let _ = api.SetValue(g, &v);
                };
                set(&CODECAPI_AVEncCommonRateControlMode, var_u32(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32));
                set(&CODECAPI_AVEncCommonMeanBitRate, var_u32(s.bitrate));
                set(&CODECAPI_AVEncCommonMaxBitRate, var_u32(s.bitrate.saturating_mul(3) / 2));
                // A key frame every 2 s: a clip starts at most 2 s before the moment asked for.
                set(&CODECAPI_AVEncMPVGOPSize, var_u32(s.fps * 2));
                // No B-frames: frames come out in order (clips can be cut at any key frame) and the encoder
                // holds fewer input textures.
                set(&CODECAPI_AVEncMPVDefaultBPictureCount, var_u32(0));
                set(&CODECAPI_AVLowLatencyMode, var_bool(true));
                // Lower value = faster / lower-latency hardware preset (0..100). Keeps 120–240 fps smooth
                // without choking the hardware encoder or stalling heavy games.
                let qvs = if s.fps >= 120 { 20u32 } else { 50u32 };
                set(&CODECAPI_AVEncCommonQualityVsSpeed, var_u32(qvs));
            }

            let subtype = match s.codec {
                Codec::H264 => MFVideoFormat_H264,
                Codec::Hevc => MFVideoFormat_HEVC,
            };
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, s.bitrate)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, pack(s.width, s.height))?;
            out.SetUINT64(&MF_MT_FRAME_RATE, pack(s.fps, 1))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            let profile = match s.codec {
                Codec::H264 => eAVEncH264VProfile_High.0 as u32,
                Codec::Hevc => eAVEncH265VProfile_Main_420_8.0 as u32,
            };
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)?;
            set_color(&out)?;
            transform.SetOutputType(0, &out, 0).ctx("the video encoder refused this size / frame rate")?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, pack(s.width, s.height))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, pack(s.fps, 1))?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            set_color(&input)?;
            transform.SetInputType(0, &input, 0).ctx("the video encoder refused the NV12 input")?;

            let si = transform.GetOutputStreamInfo(0).ctx("encoder output info")?;
            let provides = si.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).ctx("encoder begin")?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).ctx("encoder start")?;
            let events: IMFMediaEventGenerator = transform.cast().ctx("encoder events")?;
            Ok(VideoEncoder {
                transform,
                events,
                api,
                activate,
                _manager: manager,
                provides_samples: provides,
                out_cb: si.cbSize.max(1 << 20),
                scratch_sample: None,
                default_dur: 10_000_000 / s.fps.max(1) as i64,
                info,
            })
        }
    }

    /// The encoder's output type with everything a file needs (the sequence header once known).
    fn output_type(&self) -> Result<Vec<u8>> {
        unsafe {
            let t = self.transform.GetOutputCurrentType(0).ctx("encoder output type")?;
            type_blob(&t)
        }
    }

    fn force_key(&self) {
        if let Some(api) = &self.api {
            unsafe {
                let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &var_u32(1));
            }
        }
    }

    /// One output sample, plus whether the output stream format changed (so the caller re-reads `output_type()`).
    unsafe fn take_output(&mut self) -> Result<Option<(Packet, bool)>> {
        let mut tries = 0;
        let mut stream_changed = false;
        let sample = loop {
            let mine = if self.provides_samples {
                None
            } else {
                let s = match self.scratch_sample.take() {
                    Some(s) => {
                        if let Ok(b) = s.GetBufferByIndex(0) {
                            let _ = b.SetCurrentLength(0);
                        }
                        s
                    }
                    None => {
                        let s = MFCreateSample()?;
                        s.AddBuffer(&MFCreateMemoryBuffer(self.out_cb)?)?;
                        s
                    }
                };
                Some(s)
            };
            let mut buf = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(mine),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = self.transform.ProcessOutput(0, &mut buf, &mut status);
            let sample = ManuallyDrop::take(&mut buf[0].pSample);
            drop(ManuallyDrop::take(&mut buf[0].pEvents));
            match r {
                Ok(()) => break sample,
                // The format got its final details (e.g. the sequence header): take it and ask again.
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE && tries < 3 => {
                    if !self.provides_samples {
                        self.scratch_sample = sample;
                    }
                    tries += 1;
                    stream_changed = true;
                    let t = self.transform.GetOutputAvailableType(0, 0).ctx("new encoder output type")?;
                    self.transform.SetOutputType(0, &t, 0).ctx("new encoder output type")?;
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    if !self.provides_samples {
                        self.scratch_sample = sample;
                    }
                    return Ok(None);
                }
                Err(e) => {
                    if !self.provides_samples {
                        self.scratch_sample = sample;
                    }
                    return Err(Error::from(e));
                }
            }
        };
        let Some(sample) = sample else { return Ok(None) };
        let time = sample.GetSampleTime().unwrap_or(0);
        let dur = sample.GetSampleDuration().unwrap_or(self.default_dur);
        let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).map(|v| v != 0).unwrap_or(false);
        let b = sample.ConvertToContiguousBuffer().ctx("encoded frame")?;
        let mut p = std::ptr::null_mut();
        let mut len = 0u32;
        b.Lock(&mut p, None, Some(&mut len)).ctx("encoded frame")?;
        let data = std::slice::from_raw_parts(p, len as usize).to_vec();
        let _ = b.Unlock();
        if !self.provides_samples {
            self.scratch_sample = Some(sample);
        }
        Ok(Some((Packet { time, dur, key, data }, stream_changed)))
    }

    fn shutdown(&self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.transform.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// Hands an encoder input texture back to the converter once Media Foundation released the sample.
#[implement(IMFAsyncCallback)]
struct SlotRelease {
    slot: usize,
    slots: Arc<Slots>,
}

impl IMFAsyncCallback_Impl for SlotRelease_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Invoke(&self, _result: Ref<IMFAsyncResult>) -> windows::core::Result<()> {
        self.slots.give_back(self.slot);
        Ok(())
    }
}

unsafe fn video_sample(tex: &ID3D11Texture2D, release: &IMFAsyncCallback, time: i64, dur: i64) -> Result<IMFSample> {
    let tracked = MFCreateTrackedSample()?;
    let sample: IMFSample = tracked.cast()?;
    let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
    if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
        if let Ok(len) = b2.GetContiguousLength() {
            buffer.SetCurrentLength(len)?;
        }
    }
    sample.AddBuffer(&buffer)?;
    sample.SetSampleTime(time)?;
    sample.SetSampleDuration(dur)?;
    tracked.SetAllocator(release, None::<&windows::core::IUnknown>)?;
    Ok(sample)
}

pub enum VideoIn {
    Frame { slot: usize, time: i64, dur: i64 },
    /// No more frames: drain the encoder and end.
    Stop,
}

pub struct VideoThread {
    pub targets: Vec<ID3D11Texture2D>,
    pub slots: Arc<Slots>,
    pub queued: Arc<AtomicUsize>,
    pub out: SyncSender<MuxMsg>,
    pub force_key: Arc<AtomicBool>,
    pub error: Arc<Mutex<Option<String>>>,
}

/// The encoder's thread: answers the encoder's requests for input with the pacer's frames and passes every
/// compressed frame on. Ends after draining once the pacer sends `Stop` (or hangs up).
pub fn run_video(mut enc: VideoEncoder, rx: Receiver<VideoIn>, t: VideoThread) {
    let fail = |e: Error| {
        log::error!("video encoder: {e}");
        let mut slot = t.error.lock();
        if slot.is_none() {
            *slot = Some(e.0);
        }
    };
    let releases: Vec<IMFAsyncCallback> =
        (0..t.slots.len()).map(|slot| SlotRelease { slot, slots: t.slots.clone() }.into()).collect();
    let mut draining = false;
    let mut sent_type: Option<Vec<u8>> = None;
    let mut need_type = true;
    loop {
        let ev = match unsafe { enc.events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) } {
            Ok(e) => e,
            Err(e) => {
                fail(Error::from(e));
                break;
            }
        };
        let kind = unsafe { ev.GetType() }.unwrap_or(0);
        if kind == METransformNeedInput.0 as u32 {
            if draining {
                continue;
            }
            match rx.recv() {
                Ok(VideoIn::Frame { slot, time, dur }) => {
                    t.queued.fetch_sub(1, Ordering::AcqRel);
                    if t.force_key.swap(false, Ordering::AcqRel) {
                        enc.force_key();
                    }
                    // The sample hands the slot back when the encoder lets go of it (also on failure).
                    let r = unsafe { video_sample(&t.targets[slot], &releases[slot], time, dur) }
                        .and_then(|s| unsafe { enc.transform.ProcessInput(0, &s, 0) }.ctx("encoding a frame"));
                    if let Err(e) = r {
                        fail(e);
                        draining = true;
                        unsafe {
                            let _ = enc.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                            let _ = enc.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
                        }
                    }
                }
                Ok(VideoIn::Stop) | Err(_) => {
                    draining = true;
                    unsafe {
                        let _ = enc.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                        let _ = enc.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
                    }
                }
            }
        } else if kind == METransformHaveOutput.0 as u32 {
            match unsafe { enc.take_output() } {
                Ok(Some((p, stream_changed))) => {
                    // Only re-serialize the output IMFMediaType initially or when the encoder signals a stream change.
                    if need_type || stream_changed {
                        if let Ok(blob) = enc.output_type() {
                            if sent_type.as_ref() != Some(&blob) {
                                let _ = t.out.send(MuxMsg::VideoFormat(blob.clone()));
                                sent_type = Some(blob);
                            }
                            need_type = false;
                        }
                    }
                    if t.out.send(MuxMsg::Video(p)).is_err() {
                        break;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    fail(e);
                    break;
                }
            }
        } else if kind == METransformDrainComplete.0 as u32 {
            break;
        }
    }
    enc.shutdown();
}

/// Loads the encoder once (so the first recording starts fast) and says which one the GPU offers.
pub fn probe(gpu: &Gpu, codec: Codec) -> Result<EncoderInfo> {
    let _mf = MfLife::start()?;
    let enc = VideoEncoder::create(gpu, &VideoSetup { width: 640, height: 360, fps: 30, bitrate: 1_000_000, codec })?;
    let info = enc.info.clone();
    enc.shutdown();
    drop(enc);
    // and the AAC encoder's DLL
    let _ = AacEncoder::new();
    Ok(info)
}

// ── audio ────────────────────────────────────────────────────────────────────────────────────────────────

/// {93AF0C51-2275-45d2-A35B-F2BA21CAED00}: the Windows AAC encoder.
const CLSID_AAC_ENCODER: GUID = GUID::from_u128(0x93af0c51_2275_45d2_a35b_f2ba21caed00);
/// AAC frames are 1024 samples.
const AAC_FRAME: u64 = 1024;

/// 48 kHz stereo 16-bit PCM -> AAC-LC 192 kbps, raw frames (one per packet).
pub struct AacEncoder {
    transform: IMFTransform,
    pub out_type: Vec<u8>,
    provides: bool,
    cb: u32,
    frames_out: u64,
}

impl AacEncoder {
    pub fn new() -> Result<AacEncoder> {
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_AAC_ENCODER, None, CLSCTX_INPROC_SERVER).ctx("the AAC encoder")?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, (CHANNELS * 2) as u32)?;
            input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * (CHANNELS as u32) * 2)?;
            input.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?; // 192 kbps
            out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?; // raw AAC frames (what MP4 stores)
            out.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;

            // The Windows AAC encoder wants its input type first; try the other order too.
            if transform.SetInputType(0, &input, 0).is_ok() {
                transform.SetOutputType(0, &out, 0).ctx("the AAC encoder refused the output format")?;
            } else {
                transform.SetOutputType(0, &out, 0).ctx("the AAC encoder refused the output format")?;
                transform.SetInputType(0, &input, 0).ctx("the AAC encoder refused the audio format")?;
            }
            let cur = transform.GetOutputCurrentType(0).ctx("AAC output type")?;
            let out_type = type_blob(&cur)?;
            let si = transform.GetOutputStreamInfo(0).ctx("AAC output info")?;
            let provides = si.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            Ok(AacEncoder { transform, out_type, provides, cb: si.cbSize.max(4096), frames_out: 0 })
        }
    }

    /// Feeds PCM (contiguous with the previous call) and appends the AAC frames that came out.
    pub fn encode(&mut self, pcm: &[i16], time: i64, out: &mut Vec<Packet>) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        unsafe {
            let bytes = (pcm.len() * 2) as u32;
            let buffer = MFCreateMemoryBuffer(bytes)?;
            let mut p = std::ptr::null_mut();
            buffer.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, p, bytes as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(frames_to_100ns((pcm.len() / CHANNELS) as u64))?;
            loop {
                match self.transform.ProcessInput(0, &sample, 0) {
                    Ok(()) => break,
                    Err(e) if e.code() == MF_E_NOTACCEPTING => self.drain(out)?,
                    Err(e) => return Err(Error::from(e)),
                }
            }
            self.drain(out)
        }
    }

    /// Whatever is still inside (the end of the stream).
    pub fn flush(&mut self, out: &mut Vec<Packet>) -> Result<()> {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            self.drain(out)
        }
    }

    unsafe fn drain(&mut self, out: &mut Vec<Packet>) -> Result<()> {
        loop {
            let mine = if self.provides {
                None
            } else {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.cb)?)?;
                Some(s)
            };
            let mut buf = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(mine),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = self.transform.ProcessOutput(0, &mut buf, &mut status);
            let sample = ManuallyDrop::take(&mut buf[0].pSample);
            drop(ManuallyDrop::take(&mut buf[0].pEvents));
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) => return Err(Error::from(e)),
            }
            let Some(sample) = sample else { return Ok(()) };
            let b = sample.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            b.Lock(&mut p, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(p, len as usize).to_vec();
            let _ = b.Unlock();
            if data.is_empty() {
                continue;
            }
            // Frame n holds samples n*1024.. of a track that starts at 0 and never has gaps.
            let time = frames_to_100ns(self.frames_out * AAC_FRAME);
            let dur = frames_to_100ns((self.frames_out + 1) * AAC_FRAME) - time;
            self.frames_out += 1;
            out.push(Packet { time, dur, key: true, data });
        }
    }
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}
