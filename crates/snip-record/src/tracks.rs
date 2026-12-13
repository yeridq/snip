//! MP4 multi-track inspection, lossless remuxing (video + chosen subset of audio tracks, zero re-encoding),
//! lossless `.m4a` audio track extraction, and decoded `.wav` audio track export — all via Windows Media Foundation.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Media::MediaFoundation::*;

use crate::align::{CHANNELS, RATE};
use crate::encoder::{attributes, MfLife};
use crate::util::{wide, ComGuard, Context, Error, Result};

#[derive(Clone, Debug)]
pub struct RemuxStats {
    pub bytes: u64,
    pub audio_tracks: usize,
}

struct Discovered {
    video: Option<(u32, IMFMediaType)>,
    audio: Vec<(u32, IMFMediaType)>,
}

unsafe fn open_reader(path: &Path) -> Result<IMFSourceReader> {
    let attrs = attributes(2)?;
    let _ = attrs.SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 1);
    let _ = attrs.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 0);
    let p = wide(&path.to_string_lossy());
    MFCreateSourceReaderFromURL(PCWSTR(p.as_ptr()), &attrs).ctx("opening the MP4 file")
}

unsafe fn discover(reader: &IMFSourceReader) -> Result<Discovered> {
    let mut video = None;
    let mut audio = Vec::new();
    for idx in 0..64u32 {
        let mt = match reader.GetNativeMediaType(idx, 0) {
            Ok(t) => t,
            Err(e) if e.code() == MF_E_INVALIDSTREAMNUMBER => break,
            Err(_) => break,
        };
        let Ok(major) = mt.GetGUID(&MF_MT_MAJOR_TYPE) else { continue };
        if major == MFMediaType_Video && video.is_none() {
            video = Some((idx, mt));
        } else if major == MFMediaType_Audio {
            audio.push((idx, mt));
        }
    }
    Ok(Discovered { video, audio })
}

unsafe fn create_mp4_writer(path: &Path) -> Result<IMFSinkWriter> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let attrs = attributes(3)?;
    attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
    attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
    let p = wide(&path.to_string_lossy());
    let file = MFCreateFile(MF_ACCESSMODE_READWRITE, MF_OPENMODE_DELETE_IF_EXIST, MF_FILEFLAGS_NONE, PCWSTR(p.as_ptr()))
        .ctx("creating the output file")?;
    let ext = wide(".mp4");
    MFCreateSinkWriterFromURL(PCWSTR(ext.as_ptr()), &file, &attrs).ctx("starting the MP4 writer")
}

/// Unique temp path in the same folder so the final rename is atomic on the same drive.
fn temp_path(dst: &Path) -> PathBuf {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let stem = dst.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
    let ext = dst.extension().map(|e| e.to_string_lossy()).unwrap_or_default();
    let tag = format!("{}-{:x}", std::process::id(), crate::util::now_100ns() as u64);
    if ext.is_empty() {
        parent.join(format!(".{stem}.{tag}.tmp"))
    } else {
        parent.join(format!(".{stem}.{tag}.tmp.{ext}"))
    }
}

/// Renames `tmp` over `dst`, retrying briefly if Windows holds a transient reader lock.
fn replace_file(tmp: &Path, dst: &Path) -> Result<()> {
    for attempt in 0..8 {
        match std::fs::rename(tmp, dst) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 7 && e.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(e) => {
                let _ = std::fs::remove_file(tmp);
                return Err(Error(format!("saving {}: {e}", dst.display())));
            }
        }
    }
    unreachable!()
}

/// Returns how many audio tracks an MP4 file contains.
pub fn probe_audio_tracks(path: &Path) -> Result<usize> {
    let _com = ComGuard::mta();
    let _mf = MfLife::start()?;
    unsafe {
        let reader = open_reader(path)?;
        Ok(discover(&reader)?.audio.len())
    }
}

/// Losslessly remuxes `src` to `dst`, keeping the video stream and ONLY the 0-based audio tracks listed in
/// `keep_audio` (in the order given). `keep_audio = &[]` writes a silent MP4. Zero video/audio re-encoding.
/// `dst` may equal `src` (written to a sibling temp file and atomically renamed after closing the reader).
pub fn remux_mp4(src: &Path, dst: &Path, keep_audio: &[usize]) -> Result<RemuxStats> {
    write_mp4(src, dst, Some(keep_audio), None)
}

/// Decode before the in-point so a cut between keyframes starts on a playable frame.
/// Re-encode just the selected video as H.264. Keep all selected AAC streams separate.
pub fn trim_mp4(src: &Path, dst: &Path, start_ms: u64, end_ms: u64, tracks: Option<&[usize]>) -> Result<RemuxStats> {
    if start_ms >= end_ms || end_ms > i64::MAX as u64 / 10_000 || src == dst || dst.exists() {
        return Err("choose a valid trim range and a new file".into());
    }
    write_mp4(src, dst, tracks, Some((start_ms as i64 * 10_000, end_ms as i64 * 10_000)))
}

unsafe fn trim_types(reader: &IMFSourceReader, idx: u32, native: &IMFMediaType) -> Result<(IMFMediaType, IMFMediaType)> {
    let decoded = MFCreateMediaType()?;
    decoded.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    decoded.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
    reader.SetCurrentMediaType(idx, None, &decoded).ctx("decoding video for trimming")?;
    let input = reader.GetCurrentMediaType(idx)?;
    let output = MFCreateMediaType()?;
    output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
    output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    for key in [MF_MT_FRAME_SIZE, MF_MT_FRAME_RATE] {
        output.SetUINT64(&key, input.GetUINT64(&key).or_else(|_| native.GetUINT64(&key))?)?;
    }
    output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, input.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).unwrap_or((1 << 32) | 1))?;
    let bitrate = native.GetUINT32(&MF_MT_AVG_BITRATE).unwrap_or(12_000_000);
    output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate.clamp(4_000_000, 100_000_000))?;
    Ok((input, output))
}

fn write_mp4(src: &Path, dst: &Path, keep_audio: Option<&[usize]>, range: Option<(i64, i64)>) -> Result<RemuxStats> {
    let _com = ComGuard::mta();
    let _mf = MfLife::start()?;
    let tmp = temp_path(dst);

    let r = (|| -> Result<usize> {
        unsafe {
            let reader = open_reader(src)?;
            let streams = discover(&reader)?;
            let Some((vid_src, vid_mt)) = streams.video else {
                return Err("this file has no video track".into());
            };

            // Validate and deduplicate requested audio indices, preserving caller order.
            let mut chosen: Vec<(u32, IMFMediaType)> = Vec::new();
            let mut seen = Vec::new();
            let all: Vec<_> = (0..streams.audio.len()).collect();
            for &idx in keep_audio.unwrap_or(&all) {
                if seen.contains(&idx) {
                    continue;
                }
                let entry = streams
                    .audio
                    .get(idx)
                    .ok_or_else(|| Error(format!("audio track {} does not exist in this video", idx + 1)))?;
                seen.push(idx);
                chosen.push(entry.clone());
            }

            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).ctx("selecting streams")?;
            reader.SetStreamSelection(vid_src, true).ctx("selecting video track")?;
            for (a_src, _) in &chosen {
                reader.SetStreamSelection(*a_src, true).ctx("selecting audio track")?;
            }

            let writer = create_mp4_writer(&tmp)?;
            let mut map: HashMap<u32, u32> = HashMap::new();

            let (input, output) = if range.is_some() {
                trim_types(&reader, vid_src, &vid_mt)?
            } else {
                (vid_mt.clone(), vid_mt)
            };
            let vid_dst = writer.AddStream(&output).ctx("adding video track")?;
            writer.SetInputMediaType(vid_dst, &input, None).ctx("setting video format")?;
            map.insert(vid_src, vid_dst);

            for (i, (a_src, a_mt)) in chosen.iter().enumerate() {
                let a_dst = writer.AddStream(a_mt).ctx(&format!("adding audio track {}", i + 1))?;
                writer.SetInputMediaType(a_dst, a_mt, None).ctx("setting audio format")?;
                map.insert(*a_src, a_dst);
            }

            writer.BeginWriting().ctx("starting MP4 write")?;

            let mut ended: HashMap<u32, bool> = map.keys().map(|&k| (k, false)).collect();
            let mut first_ts: HashMap<u32, Option<i64>> = HashMap::new();
            let mut wrote_video = false;

            while ended.values().any(|&done| !done) {
                let mut actual = 0u32;
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample: Option<IMFSample> = None;
                reader
                    .ReadSample(
                        MF_SOURCE_READER_ANY_STREAM.0 as u32,
                        0,
                        Some(&mut actual),
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample),
                    )
                    .ctx("reading MP4 packets")?;
                if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    if let Some(slot) = ended.get_mut(&actual) {
                        *slot = true;
                    }
                    // If Media Foundation returned ENDOFSTREAM on an unselected/aggregate stream with no sample,
                    // break if no more samples can arrive.
                    if sample.is_none() && !map.contains_key(&actual) {
                        break;
                    }
                }
                if let Some(sample) = sample {
                    if let Some(&dst_stream) = map.get(&actual) {
                        if let Some((start, end)) = range {
                            if ts >= end {
                                ended.insert(actual, true);
                                continue;
                            }
                            let duration = sample.GetSampleDuration()?.max(1);
                            let until = ts.saturating_add(duration);
                            if actual == vid_src {
                                // Include only the portion of the current frame visible within [start, end).
                                if until <= start { continue; }
                                sample.SetSampleDuration(until.min(end) - ts.max(start))?;
                                wrote_video = true;
                            } else if ts < start || until > end {
                                // Compressed AAC packets cannot be split. Never include audio outside the cut.
                                continue;
                            }
                            sample.SetSampleTime((ts - start).max(0))?;
                            let _ = sample.DeleteItem(&MFSampleExtension_DecodeTimestamp);
                        } else {
                            let base = *first_ts.entry(actual).or_insert_with(|| if ts < 0 { Some(ts) } else { None });
                            if let Some(offset) = base {
                                let _ = sample.SetSampleTime((ts - offset).max(0));
                            }
                        }
                        writer.WriteSample(dst_stream, &sample).ctx("writing MP4 packets")?;
                    }
                }
            }

            if range.is_some() && !wrote_video {
                return Err("no video frames in the selected range".into());
            }
            writer.Finalize().ctx("finishing the MP4 file")?;
            Ok(chosen.len())
        }
    })();

    let audio_tracks = match r {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };

    replace_file(&tmp, dst)?;
    let bytes = std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    Ok(RemuxStats { bytes, audio_tracks })
}

/// Extracts ALL audio tracks of `src` into `dst_dir/track_0.m4a`, `track_1.m4a`, … in a SINGLE audio-only pass
/// (video packets are skipped completely, zero re-encoding).
pub fn extract_all_audio_m4a(src: &Path, dst_dir: &Path) -> Result<Vec<PathBuf>> {
    let _com = ComGuard::mta();
    let _mf = MfLife::start()?;
    std::fs::create_dir_all(dst_dir).map_err(|e| Error(format!("{}: {e}", dst_dir.display())))?;

    let mut pairs: Vec<(PathBuf, PathBuf)> = Vec::new();
    let r = (|| -> Result<()> {
        unsafe {
            let reader = open_reader(src)?;
            let streams = discover(&reader)?;
            if streams.audio.is_empty() {
                return Ok(());
            }

            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).ctx("deselecting streams")?;

            let mut writers: HashMap<u32, (IMFSinkWriter, u32)> = HashMap::new();
            let mut ended: HashMap<u32, bool> = HashMap::new();
            for (i, (a_src, a_mt)) in streams.audio.iter().enumerate() {
                reader.SetStreamSelection(*a_src, true).ctx("selecting audio track")?;
                let final_path = dst_dir.join(format!("track_{i}.m4a"));
                let tmp = temp_path(&final_path);
                pairs.push((tmp.clone(), final_path));
                let w = create_mp4_writer(&tmp)?;
                let out_s = w.AddStream(a_mt).ctx("adding audio track")?;
                w.SetInputMediaType(out_s, a_mt, None).ctx("setting audio format")?;
                w.BeginWriting().ctx("starting audio write")?;
                writers.insert(*a_src, (w, out_s));
                ended.insert(*a_src, false);
            }

            let mut first_neg: HashMap<u32, Option<i64>> = HashMap::new();
            while ended.values().any(|&done| !done) {
                let mut actual = 0u32;
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample: Option<IMFSample> = None;
                reader
                    .ReadSample(
                        MF_SOURCE_READER_ANY_STREAM.0 as u32,
                        0,
                        Some(&mut actual),
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample),
                    )
                    .ctx("reading audio packets")?;
                if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    if let Some(slot) = ended.get_mut(&actual) {
                        *slot = true;
                    }
                    if sample.is_none() && !writers.contains_key(&actual) {
                        break;
                    }
                }
                if let Some(sample) = sample {
                    if let Some((w, out_s)) = writers.get(&actual) {
                        let base = *first_neg.entry(actual).or_insert_with(|| if ts < 0 { Some(ts) } else { None });
                        if let Some(offset) = base {
                            let _ = sample.SetSampleTime((ts - offset).max(0));
                        }
                        w.WriteSample(*out_s, &sample).ctx("writing audio packet")?;
                    }
                }
            }

            for (_, (w, _)) in writers.drain() {
                w.Finalize().ctx("finishing audio track")?;
            }
            Ok(())
        }
    })();

    if let Err(e) = r {
        for (tmp, _) in &pairs {
            let _ = std::fs::remove_file(tmp);
        }
        return Err(e);
    }

    let mut out = Vec::with_capacity(pairs.len());
    for (tmp, final_path) in pairs {
        replace_file(&tmp, &final_path)?;
        out.push(final_path);
    }
    Ok(out)
}

/// Losslessly extracts a single 0-based audio track from `src` into `dst` (`.m4a`).
pub fn extract_audio_m4a(src: &Path, dst: &Path, audio_index: usize) -> Result<()> {
    let _com = ComGuard::mta();
    let _mf = MfLife::start()?;
    let tmp = temp_path(dst);

    let r = (|| -> Result<()> {
        unsafe {
            let reader = open_reader(src)?;
            let streams = discover(&reader)?;
            let (a_src, a_mt) = streams
                .audio
                .get(audio_index)
                .ok_or_else(|| Error(format!("audio track {} does not exist in this video", audio_index + 1)))?
                .clone();

            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).ctx("deselecting streams")?;
            reader.SetStreamSelection(a_src, true).ctx("selecting audio track")?;

            let writer = create_mp4_writer(&tmp)?;
            let out_s = writer.AddStream(&a_mt).ctx("adding audio track")?;
            writer.SetInputMediaType(out_s, &a_mt, None).ctx("setting audio format")?;
            writer.BeginWriting().ctx("starting audio write")?;

            let mut neg_offset: Option<i64> = None;
            loop {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample: Option<IMFSample> = None;
                reader
                    .ReadSample(a_src, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
                    .ctx("reading audio packets")?;
                if let Some(sample) = sample {
                    if neg_offset.is_none() && ts < 0 {
                        neg_offset = Some(ts);
                    }
                    if let Some(offset) = neg_offset {
                        let _ = sample.SetSampleTime((ts - offset).max(0));
                    }
                    writer.WriteSample(out_s, &sample).ctx("writing audio packet")?;
                }
                if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    break;
                }
            }

            writer.Finalize().ctx("finishing audio file")?;
            Ok(())
        }
    })();

    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    replace_file(&tmp, dst)
}

/// Decodes a single 0-based audio track from `src` into an uncompressed 16-bit PCM `.wav` file.
pub fn extract_audio_wav(src: &Path, dst: &Path, audio_index: usize) -> Result<()> {
    let _com = ComGuard::mta();
    let _mf = MfLife::start()?;
    if let Some(dir) = dst.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = temp_path(dst);

    let r = (|| -> Result<()> {
        unsafe {
            let reader = open_reader(src)?;
            let streams = discover(&reader)?;
            let (a_src, _) = streams
                .audio
                .get(audio_index)
                .ok_or_else(|| Error(format!("audio track {} does not exist in this video", audio_index + 1)))?
                .clone();

            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).ctx("deselecting streams")?;
            reader.SetStreamSelection(a_src, true).ctx("selecting audio track")?;

            let pcm = MFCreateMediaType()?;
            pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
            pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
            reader.SetCurrentMediaType(a_src, None, &pcm).ctx("decoding audio to PCM")?;

            let actual = reader.GetCurrentMediaType(a_src).ctx("reading PCM format")?;
            let sr = actual.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(RATE);
            let ch = actual.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(CHANNELS as u32) as u16;
            let bits = actual.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(16) as u16;

            let file = File::create(&tmp).map_err(|e| Error(format!("creating WAV: {e}")))?;
            let mut w = BufWriter::new(file);
            // Placeholder 44-byte RIFF WAVE header.
            w.write_all(&[0u8; 44]).map_err(|e| Error(format!("writing WAV header: {e}")))?;
            let mut data_bytes: u64 = 0;

            loop {
                let mut flags = 0u32;
                let mut sample: Option<IMFSample> = None;
                reader.ReadSample(a_src, 0, None, Some(&mut flags), None, Some(&mut sample)).ctx("decoding audio")?;
                if let Some(sample) = sample {
                    let buf = sample.ConvertToContiguousBuffer().ctx("reading PCM buffer")?;
                    let mut ptr = std::ptr::null_mut();
                    let mut len = 0u32;
                    buf.Lock(&mut ptr, None, Some(&mut len)).ctx("locking PCM buffer")?;
                    let slice = std::slice::from_raw_parts(ptr, len as usize);
                    let write_res = w.write_all(slice);
                    let _ = buf.Unlock();
                    write_res.map_err(|e| Error(format!("writing WAV data: {e}")))?;
                    data_bytes += len as u64;
                }
                if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    break;
                }
            }

            w.flush().map_err(|e| Error(format!("flushing WAV: {e}")))?;
            let mut file = w.into_inner().map_err(|e| Error(format!("finishing WAV: {e}")))?;
            let data_u32 = data_bytes.min(u32::MAX as u64 - 36) as u32;
            let riff_u32 = 36u32.saturating_add(data_u32);
            let block_align = ch * (bits / 8);
            let byte_rate = sr * block_align as u32;

            let mut hdr = Vec::with_capacity(44);
            hdr.extend_from_slice(b"RIFF");
            hdr.extend_from_slice(&riff_u32.to_le_bytes());
            hdr.extend_from_slice(b"WAVE");
            hdr.extend_from_slice(b"fmt ");
            hdr.extend_from_slice(&16u32.to_le_bytes());
            hdr.extend_from_slice(&1u16.to_le_bytes()); // PCM
            hdr.extend_from_slice(&ch.to_le_bytes());
            hdr.extend_from_slice(&sr.to_le_bytes());
            hdr.extend_from_slice(&byte_rate.to_le_bytes());
            hdr.extend_from_slice(&block_align.to_le_bytes());
            hdr.extend_from_slice(&bits.to_le_bytes());
            hdr.extend_from_slice(b"data");
            hdr.extend_from_slice(&data_u32.to_le_bytes());

            file.seek(SeekFrom::Start(0)).map_err(|e| Error(format!("seeking WAV: {e}")))?;
            file.write_all(&hdr).map_err(|e| Error(format!("finalizing WAV header: {e}")))?;
            file.flush().map_err(|e| Error(format!("flushing WAV: {e}")))?;
            Ok(())
        }
    })();

    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    replace_file(&tmp, dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::frames_to_100ns;
    use crate::encoder::{AacEncoder, Packet};
    use std::f32::consts::PI;

    fn sine_pcm(freq: f32, secs: f32) -> Vec<i16> {
        let frames = (RATE as f32 * secs) as usize;
        let mut out = Vec::with_capacity(frames * CHANNELS);
        for i in 0..frames {
            let v = ((2.0 * PI * freq * i as f32 / RATE as f32).sin() * 0.4 * 32767.0).round() as i16;
            out.push(v);
            out.push(v);
        }
        out
    }

    /// Writes a real 3-track audio MP4 via MF SinkWriter + AacEncoder (and optionally video via software/hardware if available).
    fn write_three_track_audio_mp4(path: &Path) {
        let _com = ComGuard::mta();
        let _mf = MfLife::start().unwrap();
        let freqs = [330.0_f32, 440.0, 660.0];
        let mut encs = [AacEncoder::new().unwrap(), AacEncoder::new().unwrap(), AacEncoder::new().unwrap()];
        let mut pkts: [Vec<Packet>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for i in 0..3 {
            let pcm = sine_pcm(freqs[i], 0.6);
            encs[i].encode(&pcm, 0, &mut pkts[i]).unwrap();
            encs[i].flush(&mut pkts[i]).unwrap();
            assert!(!pkts[i].is_empty());
        }
        unsafe {
            let w = create_mp4_writer(path).unwrap();
            let mut streams = Vec::new();
            for enc in &encs {
                let mt = crate::encoder::type_from_blob(&enc.out_type).unwrap();
                let s = w.AddStream(&mt).unwrap();
                w.SetInputMediaType(s, &mt, None).unwrap();
                streams.push(s);
            }
            w.BeginWriting().unwrap();
            for (i, list) in pkts.iter().enumerate() {
                for p in list {
                    let b = MFCreateMemoryBuffer(p.data.len() as u32).unwrap();
                    let mut ptr = std::ptr::null_mut();
                    b.Lock(&mut ptr, None, None).unwrap();
                    std::ptr::copy_nonoverlapping(p.data.as_ptr(), ptr, p.data.len());
                    b.Unlock().unwrap();
                    b.SetCurrentLength(p.data.len() as u32).unwrap();
                    let sample = MFCreateSample().unwrap();
                    sample.AddBuffer(&b).unwrap();
                    sample.SetSampleTime(p.time).unwrap();
                    sample.SetSampleDuration(p.dur).unwrap();
                    sample.SetUINT32(&MFSampleExtension_CleanPoint, 1).unwrap();
                    w.WriteSample(streams[i], &sample).unwrap();
                }
            }
            w.Finalize().unwrap();
        }
        let _ = frames_to_100ns(1);
    }

    #[test]
    fn extract_m4a_and_wav_from_three_track_mp4() {
        let dir = std::env::temp_dir().join(format!("snip-tracks-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src = dir.join("three.mp4");
        write_three_track_audio_mp4(&src);

        assert_eq!(probe_audio_tracks(&src).unwrap(), 3);

        // Single-pass extraction of all 3 tracks to .m4a
        let cache = dir.join("cache");
        let extracted = extract_all_audio_m4a(&src, &cache).unwrap();
        assert_eq!(extracted.len(), 3);
        for p in &extracted {
            assert!(p.exists());
            assert_eq!(probe_audio_tracks(p).unwrap(), 1);
            assert!(std::fs::metadata(p).unwrap().len() > 1000);
        }

        // Single track .m4a export
        let single_m4a = dir.join("mic.m4a");
        extract_audio_m4a(&src, &single_m4a, 2).unwrap();
        assert_eq!(probe_audio_tracks(&single_m4a).unwrap(), 1);

        // Single track .wav decode export
        let wav = dir.join("pc.wav");
        extract_audio_wav(&src, &wav, 1).unwrap();
        let bytes = std::fs::read(&wav).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        // ~0.6s * 48000 * 2 ch * 2 bytes ≈ 115,200 bytes
        assert!(bytes.len() > 80_000, "wav too small: {}", bytes.len());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes a real H.264 video + 3 AAC audio tracks MP4 using Media Foundation SinkWriter.
    fn write_video_plus_three_audio_mp4(path: &Path) {
        let _com = ComGuard::mta();
        let _mf = MfLife::start().unwrap();
        let freqs = [330.0_f32, 440.0, 660.0];
        let mut encs = [AacEncoder::new().unwrap(), AacEncoder::new().unwrap(), AacEncoder::new().unwrap()];
        let mut pkts: [Vec<Packet>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for i in 0..3 {
            let pcm = sine_pcm(freqs[i], 0.5);
            encs[i].encode(&pcm, 0, &mut pkts[i]).unwrap();
            encs[i].flush(&mut pkts[i]).unwrap();
        }
        unsafe {
            let w = create_mp4_writer(path).unwrap();
            let v_out = MFCreateMediaType().unwrap();
            v_out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            v_out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).unwrap();
            v_out.SetUINT32(&MF_MT_AVG_BITRATE, 500_000).unwrap();
            v_out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).unwrap();
            v_out.SetUINT64(&MF_MT_FRAME_SIZE, crate::encoder::pack(320, 180)).unwrap();
            v_out.SetUINT64(&MF_MT_FRAME_RATE, crate::encoder::pack(30, 1)).unwrap();
            v_out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, crate::encoder::pack(1, 1)).unwrap();
            let v_stream = w.AddStream(&v_out).unwrap();

            let v_in = MFCreateMediaType().unwrap();
            v_in.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            v_in.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).unwrap();
            v_in.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).unwrap();
            v_in.SetUINT64(&MF_MT_FRAME_SIZE, crate::encoder::pack(320, 180)).unwrap();
            v_in.SetUINT64(&MF_MT_FRAME_RATE, crate::encoder::pack(30, 1)).unwrap();
            v_in.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, crate::encoder::pack(1, 1)).unwrap();
            w.SetInputMediaType(v_stream, &v_in, None).unwrap();

            let mut a_streams = Vec::new();
            for enc in &encs {
                let mt = crate::encoder::type_from_blob(&enc.out_type).unwrap();
                let s = w.AddStream(&mt).unwrap();
                w.SetInputMediaType(s, &mt, None).unwrap();
                a_streams.push(s);
            }
            w.BeginWriting().unwrap();

            let frame_bytes = 320 * 180 * 4;
            let dur = 10_000_000i64 / 30;
            for f in 0..15i64 {
                let b = MFCreateMemoryBuffer(frame_bytes as u32).unwrap();
                let mut ptr = std::ptr::null_mut();
                b.Lock(&mut ptr, None, None).unwrap();
                std::ptr::write_bytes(ptr, (f * 15) as u8, frame_bytes);
                b.Unlock().unwrap();
                b.SetCurrentLength(frame_bytes as u32).unwrap();
                let s = MFCreateSample().unwrap();
                s.AddBuffer(&b).unwrap();
                s.SetSampleTime(f * dur).unwrap();
                s.SetSampleDuration(dur).unwrap();
                w.WriteSample(v_stream, &s).unwrap();
            }
            for (i, list) in pkts.iter().enumerate() {
                for p in list {
                    let b = MFCreateMemoryBuffer(p.data.len() as u32).unwrap();
                    let mut ptr = std::ptr::null_mut();
                    b.Lock(&mut ptr, None, None).unwrap();
                    std::ptr::copy_nonoverlapping(p.data.as_ptr(), ptr, p.data.len());
                    b.Unlock().unwrap();
                    b.SetCurrentLength(p.data.len() as u32).unwrap();
                    let s = MFCreateSample().unwrap();
                    s.AddBuffer(&b).unwrap();
                    s.SetSampleTime(p.time).unwrap();
                    s.SetSampleDuration(p.dur).unwrap();
                    s.SetUINT32(&MFSampleExtension_CleanPoint, 1).unwrap();
                    w.WriteSample(a_streams[i], &s).unwrap();
                }
            }
            w.Finalize().unwrap();
        }
    }

    #[test]
    fn trim_between_keyframes_keeps_audio_and_original() {
        let dir = std::env::temp_dir().join(format!("snip-trim-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("original.mp4");
        let dst = dir.join("cut.mp4");
        write_video_plus_three_audio_mp4(&src);
        let before = std::fs::read(&src).unwrap();
        assert!(trim_mp4(&src, &dst, 400, 100, None).is_err());
        assert!(trim_mp4(&src, &src, 100, 400, None).is_err());
        assert!(trim_mp4(&src, &dst, 800, 900, None).is_err());
        assert!(!dst.exists());
        let st = trim_mp4(&src, &dst, 105, 405, Some(&[0, 2])).unwrap();
        assert_eq!(st.audio_tracks, 2);
        assert_eq!(probe_audio_tracks(&dst).unwrap(), 2);
        assert_eq!(std::fs::read(&src).unwrap(), before);
        {
            let _com = ComGuard::mta();
            let _mf = MfLife::start().unwrap();
            unsafe {
                let r = open_reader(&dst).unwrap();
                let (idx, mt) = discover(&r).unwrap().video.unwrap();
                trim_types(&r, idx, &mt).unwrap();
                let mut end = 0;
                loop {
                    let (mut flags, mut ts, mut sample) = (0, 0, None);
                    r.ReadSample(idx, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).unwrap();
                    if let Some(s) = sample {
                        if end == 0 { assert!(ts.abs() < 10000, "first frame at {ts}"); }
                        end = ts + s.GetSampleDuration().unwrap();
                    }
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 { break; }
                }
                assert!((end - 3_000_000).abs() < 340_000, "video end {end}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn remux_mp4_selects_subsets_silent_and_in_place() {
        let dir = std::env::temp_dir().join(format!("snip-remux-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src = dir.join("orig.mp4");
        write_video_plus_three_audio_mp4(&src);
        assert_eq!(probe_audio_tracks(&src).unwrap(), 3);

        // Keep only track 1 (PC audio)
        let one = dir.join("one.mp4");
        let st1 = remux_mp4(&src, &one, &[1]).unwrap();
        assert_eq!(st1.audio_tracks, 1);
        assert!(st1.bytes > 1000);
        assert_eq!(probe_audio_tracks(&one).unwrap(), 1);

        // Keep tracks 1 and 2 (PC audio + Mic)
        let two = dir.join("two.mp4");
        let st2 = remux_mp4(&src, &two, &[1, 2]).unwrap();
        assert_eq!(st2.audio_tracks, 2);
        assert_eq!(probe_audio_tracks(&two).unwrap(), 2);

        // Keep 0 audio tracks (silent video)
        let silent = dir.join("silent.mp4");
        let st0 = remux_mp4(&src, &silent, &[]).unwrap();
        assert_eq!(st0.audio_tracks, 0);
        assert!(st0.bytes > 500);
        assert_eq!(probe_audio_tracks(&silent).unwrap(), 0);

        // In-place remux (src == dst)
        let st_in = remux_mp4(&src, &src, &[2]).unwrap();
        assert_eq!(st_in.audio_tracks, 1);
        assert_eq!(probe_audio_tracks(&src).unwrap(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
