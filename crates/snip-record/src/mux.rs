//! Where the compressed streams go: one thread that AAC-encodes the audio tracks, keeps the instant-replay
//! buffer and writes the MP4 of a recording when one is running.
//!
//! The replay buffer is a ring of keyframe-bounded GOP segments. Only the newest GOP (the one being filled) lives
//! in RAM; every sealed one goes to a single ring file on disk, written unbuffered by a background-priority
//! thread, so the system file cache never holds it either. At 1080p240 "ultra" a 60 s buffer is ~370 MB: kept in
//! RAM it pushed games and apps into the page file on a 16 GB PC. Saving a clip snapshots immutable `Arc` GOP
//! segments in microseconds (the ring never overwrites what a snapshot still reads) and muxes them into an MP4 on a
//! background-priority thread (low CPU and low I/O priority), without re-encoding anything.

use std::collections::VecDeque;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_NO_BUFFERING, FILE_SHARE_DELETE,
    FILE_SHARE_READ,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
    THREAD_PRIORITY_BELOW_NORMAL,
};

use crate::encoder::{attributes, type_from_blob, AacEncoder, MfLife, Packet};
use crate::util::{wide, ComGuard, Context, Error, Result};

pub enum MuxMsg {
    /// The video encoder's output type (as bytes), before its first frame and whenever it changes.
    VideoFormat(Vec<u8>),
    Video(Packet),
    /// PCM of one audio track (48 kHz stereo), contiguous from the session's start.
    Audio { track: u32, time: i64, data: Vec<i16> },
    /// Start writing a file at the next key frame at or after `from` (session clock).
    StartFile { path: PathBuf, from: i64 },
    /// End the file at `at` once every stream has reached it; answers with what was written.
    StopFile { at: i64, reply: Sender<Result<FileStats>> },
    /// Save the buffer's last `seconds` as an MP4; answers when written.
    SaveClip { seconds: u32, path: PathBuf, reply: Sender<Result<ClipStats>> },
    /// The session ends: flush the encoders, finish the file.
    Finish,
}

#[derive(Debug, Clone, Default)]
pub struct FileStats {
    pub path: PathBuf,
    pub duration: i64,
    pub frames: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ClipStats {
    pub path: PathBuf,
    pub duration: i64,
    pub frames: u64,
    pub bytes: u64,
}

pub struct MuxSetup {
    pub audio_tracks: u32,
    pub replay: Option<(PathBuf, u64)>, // ring file folder, nominal byte budget
    pub error: Arc<Mutex<Option<String>>>,
    /// Recording-file-only failure (e.g. disk full on the recordings drive): stops the recording without
    /// tearing down an otherwise healthy instant-replay session.
    pub file_error: Arc<Mutex<Option<String>>>,
    /// How much of the buffer a clip saved now would hold (ms), for the app.
    pub buffered_ms: Arc<AtomicU64>,
    pub replay_seconds: u32,
}

// ── the replay ring (GOP segments: the newest in RAM, the rest in one unbuffered file, lock-free snapshots) ───

/// Unbuffered file I/O works in whole sectors: offsets, lengths and buffer addresses are multiples of this.
const ALIGN: usize = 4096;
/// Ring file reads and writes go in pieces of this size (the size of the aligned bounce buffer).
const IO_CHUNK: usize = 1 << 20;
/// Most sealed GOPs kept in RAM when the file can't take them (no file, disk full, or the disk far behind):
/// the oldest seconds go first beyond this.
const RAM_CEILING: usize = 128 * 1024 * 1024;
/// Defensive ceiling for a single open GOP if an encoder fails to emit keyframes.
const MAX_OPEN_GOP_BYTES: usize = 32 * 1024 * 1024;

fn align_up(n: u64) -> u64 {
    n.div_ceil(ALIGN as u64) * ALIGN as u64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketMeta {
    /// 0 = video, 1.. = audio track + 1
    pub stream: u8,
    pub time: i64,
    pub dur: i64,
    pub key: bool,
    pub off: u32,
    pub len: u32,
}

/// Zeroed memory at a sector-aligned address, as unbuffered I/O needs; grows on demand.
struct AlignedBuf {
    ptr: std::ptr::NonNull<u8>,
    cap: usize,
}

// Plain memory, used by one thread at a time.
unsafe impl Send for AlignedBuf {}

impl AlignedBuf {
    fn new() -> AlignedBuf {
        AlignedBuf { ptr: std::ptr::NonNull::dangling(), cap: 0 }
    }

    fn layout(cap: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(cap, ALIGN).expect("aligned buffer layout")
    }

    /// The first `len` bytes.
    fn get(&mut self, len: usize) -> &mut [u8] {
        if len > self.cap {
            self.release();
            let cap = align_up(len as u64) as usize;
            let layout = Self::layout(cap);
            let p = unsafe { std::alloc::alloc_zeroed(layout) };
            self.ptr = std::ptr::NonNull::new(p).unwrap_or_else(|| std::alloc::handle_alloc_error(layout));
            self.cap = cap;
        }
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), len) }
    }

    fn release(&mut self) {
        if self.cap > 0 {
            unsafe { std::alloc::dealloc(self.ptr.as_ptr(), Self::layout(self.cap)) };
            self.ptr = std::ptr::NonNull::dangling();
            self.cap = 0;
        }
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        self.release();
    }
}

/// The session's replay file. Unbuffered (`FILE_FLAG_NO_BUFFERING`): replay data never sits in the system file
/// cache, which would take RAM from games just as an in-RAM buffer does. Windows deletes it when the last handle
/// closes, also after a crash.
struct RingFile {
    file: std::fs::File,
}

impl RingFile {
    fn create(dir: &Path) -> std::io::Result<RingFile> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("replay-{}-{}.bin", std::process::id(), crate::util::now_100ns() as u64));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_READ.0 | GENERIC_WRITE.0 | DELETE.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0)
            .custom_flags(FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_DELETE_ON_CLOSE.0)
            .attributes(FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0)
            .open(path)?;
        Ok(RingFile { file })
    }

    /// Writes `data` at `off` (sector-aligned), padded with zeros to whole sectors.
    fn write(&self, off: u64, data: &[u8], bounce: &mut AlignedBuf) -> std::io::Result<()> {
        for (i, piece) in data.chunks(IO_CHUNK).enumerate() {
            let buf = bounce.get(align_up(piece.len() as u64) as usize);
            buf[..piece.len()].copy_from_slice(piece);
            buf[piece.len()..].fill(0);
            let mut at = off + (i * IO_CHUNK) as u64;
            let mut rest: &[u8] = buf;
            while !rest.is_empty() {
                let n = self.file.seek_write(rest, at)?;
                if n == 0 {
                    return Err(std::io::ErrorKind::WriteZero.into());
                }
                rest = &rest[n..];
                at += n as u64;
            }
        }
        Ok(())
    }

    /// Reads `len` bytes at `off` (sector-aligned) that `write` put there.
    fn read(&self, off: u64, len: usize, bounce: &mut AlignedBuf) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let piece = (len - out.len()).min(IO_CHUNK);
            let at = off + out.len() as u64;
            let buf = bounce.get(align_up(piece as u64) as usize);
            let mut got = 0;
            while got < buf.len() {
                let n = self.file.seek_read(&mut buf[got..], at + got as u64)?;
                if n == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                got += n;
            }
            out.extend_from_slice(&buf[..piece]);
        }
        Ok(out)
    }
}

/// Where a sealed GOP's bytes are.
enum Store {
    Ram(Arc<Vec<u8>>),
    Disk { file: Arc<RingFile>, off: u64 },
}

pub struct Gop {
    /// Sealing order (older GOPs have smaller numbers).
    seq: u64,
    pub start_time: i64,
    pub has_key: bool,
    pub meta: Vec<PacketMeta>,
    len: usize,
    store: Mutex<Store>,
}

/// A GOP's bytes: shared from RAM, or read back from the ring file.
enum GopBytes {
    Shared(Arc<Vec<u8>>),
    Read(Vec<u8>),
}

impl std::ops::Deref for GopBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            GopBytes::Shared(v) => v,
            GopBytes::Read(v) => v,
        }
    }
}

impl Gop {
    /// What this GOP holds in RAM (0 once it is in the ring file).
    fn ram_bytes(&self) -> usize {
        match &*self.store.lock() {
            Store::Ram(_) => self.len,
            Store::Disk { .. } => 0,
        }
    }

    fn bytes(&self, bounce: &mut AlignedBuf) -> std::io::Result<GopBytes> {
        let (file, off) = match &*self.store.lock() {
            Store::Ram(v) => return Ok(GopBytes::Shared(v.clone())),
            Store::Disk { file, off } => (file.clone(), *off),
        };
        file.read(off, self.len, bounce).map(GopBytes::Read)
    }
}

#[derive(Default)]
struct OpenGop {
    start_time: Option<i64>,
    has_key: bool,
    meta: Vec<PacketMeta>,
    data: Vec<u8>,
}

impl OpenGop {
    fn push(&mut self, stream: u8, p: &Packet) {
        let Ok(off) = u32::try_from(self.data.len()) else { return };
        let Ok(len) = u32::try_from(p.data.len()) else { return };
        if self.start_time.is_none() {
            self.start_time = Some(p.time);
        }
        self.data.extend_from_slice(&p.data);
        self.meta.push(PacketMeta { stream, time: p.time, dur: p.dur, key: p.key, off, len });
    }

    fn into_gop(self, seq: u64) -> Arc<Gop> {
        Arc::new(Gop {
            seq,
            start_time: self.start_time.unwrap_or(0),
            has_key: self.has_key,
            meta: self.meta,
            len: self.data.len(),
            store: Mutex::new(Store::Ram(Arc::new(self.data))),
        })
    }

    fn snapshot(&self) -> Arc<Gop> {
        Arc::new(Gop {
            seq: u64::MAX,
            start_time: self.start_time.unwrap_or(0),
            has_key: self.has_key,
            meta: self.meta.clone(),
            len: self.data.len(),
            store: Mutex::new(Store::Ram(Arc::new(self.data.clone()))),
        })
    }
}

/// Immutable snapshot of the GOPs covering a clip request. Because every GOP is an `Arc`, the live replay
/// buffer can keep recording and evicting freely while `save_clip` writes the MP4 in the background.
pub struct ClipSnapshot {
    pub start_time: i64,
    pub end_time: i64,
    /// Optional GOP immediately preceding the start keyframe, consulted ONLY for boundary audio packets
    /// with `time >= start_time` that arrived right before the video keyframe.
    pub prev_audio_gop: Option<Arc<Gop>>,
    pub gops: Vec<Arc<Gop>>,
}

enum Job {
    Write { gop: Arc<Gop>, off: u64 },
    /// Answers once everything sent before it is done.
    #[cfg(test)]
    Sync(Sender<()>),
}

/// The ring file's thread: writes sealed GOPs at background CPU, I/O and memory priority, then lets their RAM go.
fn write_gops(file: Arc<RingFile>, jobs: Receiver<Job>, closing: Arc<AtomicBool>) {
    let _bg = BackgroundIo::enter();
    let mut bounce = AlignedBuf::new();
    let mut warned = false;
    for job in jobs {
        match job {
            Job::Write { gop, off } => {
                // Left the buffer before its turn and no clip holds it: nothing to keep.
                if closing.load(Ordering::Acquire) || Arc::strong_count(&gop) == 1 {
                    continue;
                }
                let data = match &*gop.store.lock() {
                    Store::Ram(v) => v.clone(),
                    Store::Disk { .. } => continue,
                };
                match file.write(off, &data, &mut bounce) {
                    Ok(()) => *gop.store.lock() = Store::Disk { file: file.clone(), off },
                    Err(e) => {
                        if !warned {
                            warned = true;
                            log::warn!("instant replay file: {e}; the newest seconds stay in RAM");
                        }
                    }
                }
            }
            #[cfg(test)]
            Job::Sync(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// A part of the ring file and the GOP stored there (dead once nothing holds the GOP: the part is free again).
struct Region {
    off: u64,
    len: u64,
    gop: Weak<Gop>,
}

impl Region {
    fn overlaps(&self, off: u64, len: u64) -> bool {
        self.off < off + len && off < self.off + self.len
    }
}

struct Disk {
    /// The file is used as a ring of this many bytes (it goes past it only while a clip being saved holds the start).
    cap: u64,
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    closing: Arc<AtomicBool>,
    /// Parts of the file in use, oldest first.
    regions: VecDeque<Region>,
    /// Where the next GOP goes.
    head: u64,
    /// End of the furthest part ever used: nothing lives past it.
    high: u64,
}

/// Instant-replay buffer organized as keyframe-bounded GOP segments. The newest seconds that aren't written yet
/// stay in RAM (normally just the GOP being filled and the one being written); everything older is in the ring
/// file, read back only when a clip is saved.
pub struct Ring {
    seconds: u32,
    ram_ceiling: usize,
    sealed: VecDeque<Arc<Gop>>,
    current: OpenGop,
    next_seq: u64,
    newest_video_end: Option<i64>,
    /// None when the ring file couldn't be made: the buffer stays in RAM, capped at `ram_ceiling`.
    disk: Option<Disk>,
}

impl Ring {
    /// `nominal_cap`: the ring file's size, the buffer's seconds at the session's bitrate with a margin (see
    /// `replay_bytes`). A bitrate spike beyond it costs the oldest seconds, never a broken clip.
    pub fn create(dir: &Path, seconds: u32, nominal_cap: u64) -> Ring {
        Self::with_limits(dir, seconds, nominal_cap.max(64 * 1024 * 1024), RAM_CEILING)
    }

    fn with_limits(dir: &Path, seconds: u32, cap: u64, ram_ceiling: usize) -> Ring {
        let disk = match RingFile::create(dir) {
            Ok(file) => {
                let file = Arc::new(file);
                let (tx, rx) = channel();
                let closing = Arc::new(AtomicBool::new(false));
                let c = closing.clone();
                match std::thread::Builder::new().name("snip-replay-file".into()).spawn(move || write_gops(file, rx, c)) {
                    Ok(thread) => Some(Disk {
                        cap: align_up(cap.max(ALIGN as u64)),
                        jobs: Some(tx),
                        thread: Some(thread),
                        closing,
                        regions: VecDeque::new(),
                        head: 0,
                        high: 0,
                    }),
                    Err(e) => {
                        log::warn!("instant replay file thread: {e}; keeping the buffer in RAM");
                        None
                    }
                }
            }
            Err(e) => {
                log::warn!("instant replay file in {}: {e}; keeping the buffer in RAM", dir.display());
                None
            }
        };
        Ring {
            seconds: seconds.max(1),
            ram_ceiling,
            sealed: VecDeque::new(),
            current: OpenGop::default(),
            next_seq: 0,
            newest_video_end: None,
            disk,
        }
    }

    pub fn push(&mut self, stream: u8, p: &Packet) {
        if p.data.is_empty() {
            return;
        }
        if stream == 0 && p.key {
            if !self.current.meta.is_empty() {
                if self.current.has_key {
                    self.seal();
                } else {
                    // Pre-keyframe audio packets: carry forward any that belong at or after this first keyframe.
                    let prev = std::mem::take(&mut self.current);
                    let mut next = OpenGop { start_time: Some(p.time), has_key: true, ..Default::default() };
                    for m in prev.meta {
                        if m.stream != 0 && m.time >= p.time {
                            let slice = &prev.data[m.off as usize..(m.off + m.len) as usize];
                            next.push(m.stream, &Packet { time: m.time, dur: m.dur, key: m.key, data: slice.to_vec() });
                        }
                    }
                    self.current = next;
                    self.current.push(0, p);
                    self.newest_video_end = Some(self.newest_video_end.map_or(p.time + p.dur, |v| v.max(p.time + p.dur)));
                    return;
                }
            }
            self.current.has_key = true;
            self.current.start_time = Some(p.time);
        }

        self.current.push(stream, p);
        if stream == 0 {
            self.newest_video_end = Some(self.newest_video_end.map_or(p.time + p.dur, |v| v.max(p.time + p.dur)));
        }

        // Defensive ceiling if an encoder goes unusually long without emitting a keyframe.
        if self.current.data.len() >= MAX_OPEN_GOP_BYTES {
            self.seal();
        }
    }

    /// Closes the GOP being filled: into the buffer, and on its way to the ring file.
    fn seal(&mut self) {
        // The next GOP will be about as big: room for it up front instead of growing (and copying) step by step.
        let room = (self.current.data.len() + self.current.data.len() / 4).min(MAX_OPEN_GOP_BYTES);
        let open = std::mem::replace(&mut self.current, OpenGop { data: Vec::with_capacity(room), ..Default::default() });
        let gop = open.into_gop(self.next_seq);
        self.next_seq += 1;
        self.sealed.push_back(gop.clone());
        self.prune();
        self.place(&gop);
        self.cap_ram();
    }

    /// Keeps the latest keyframe at or before (newest - seconds), plus 1 preceding GOP so boundary audio packets
    /// arriving right before that keyframe are always intact.
    fn prune(&mut self) {
        let Some(end) = self.newest_video_end else { return };
        let want = end - self.seconds as i64 * 10_000_000;
        let last_key_before_want = self
            .sealed
            .iter()
            .enumerate()
            .filter(|(_, g)| g.has_key && g.start_time <= want)
            .map(|(i, _)| i)
            .last();
        if let Some(keep_key) = last_key_before_want {
            for _ in 0..keep_key.saturating_sub(1) {
                self.sealed.pop_front();
            }
        }
    }

    /// Finds the GOP a part of the ring file and hands it to the writer.
    fn place(&mut self, gop: &Arc<Gop>) {
        let Some(disk) = self.disk.as_mut() else { return };
        let need = align_up(gop.len as u64);
        let mut off = if disk.head + need > disk.cap { 0 } else { disk.head };
        // What still lives there: GOPs of the buffer leave it now (with everything older, so the buffer never
        // has a hole). If a clip being saved (or the writer) still reads that part, go past the end instead.
        let mut evict_through = None;
        let mut held = false;
        for r in disk.regions.iter().filter(|r| r.overlaps(off, need)) {
            let Some(g) = r.gop.upgrade() else { continue };
            let in_ring = self.sealed.front().is_some_and(|f| g.seq >= f.seq);
            if Arc::strong_count(&g) > 1 + in_ring as usize {
                held = true;
            }
            if in_ring {
                evict_through = evict_through.max(Some(g.seq));
            }
        }
        if held {
            off = disk.high;
        } else if let Some(seq) = evict_through {
            while self.sealed.front().is_some_and(|g| g.seq <= seq) {
                self.sealed.pop_front();
            }
        }
        disk.regions.retain(|r| r.gop.strong_count() > 0 && !r.overlaps(off, need));
        disk.regions.push_back(Region { off, len: need, gop: Arc::downgrade(gop) });
        disk.head = off + need;
        disk.high = disk.high.max(off + need);
        if let Some(jobs) = &disk.jobs {
            let _ = jobs.send(Job::Write { gop: gop.clone(), off });
        }
    }

    /// Sealed GOPs still in RAM (no file, disk full, or the disk far behind) never take more than `ram_ceiling`.
    fn cap_ram(&mut self) {
        let mut ram: usize = self.sealed.iter().map(|g| g.ram_bytes()).sum();
        while ram > self.ram_ceiling && self.sealed.len() > 1 {
            if let Some(g) = self.sealed.pop_front() {
                ram = ram.saturating_sub(g.ram_bytes());
            }
        }
    }

    /// O(1) buffered duration in ms (capped at `seconds`).
    pub fn buffered_ms(&self, seconds: u32) -> u64 {
        let Some(end) = self.newest_video_end else { return 0 };
        let first_key = self
            .sealed
            .iter()
            .find(|g| g.has_key)
            .map(|g| g.start_time)
            .or_else(|| self.current.has_key.then_some(self.current.start_time).flatten());
        let Some(start) = first_key else { return 0 };
        (((end - start).max(0) / 10_000) as u64).min(seconds as u64 * 1000)
    }

    /// Snapshots the last `seconds` starting on an exact video keyframe. Zero copies of sealed GOPs.
    pub fn clip(&self, seconds: u32) -> Option<ClipSnapshot> {
        let end_time = self.newest_video_end?;
        let mut all: Vec<Arc<Gop>> = Vec::with_capacity(self.sealed.len() + 1);
        for g in &self.sealed {
            all.push(g.clone());
        }
        if !self.current.meta.is_empty() {
            all.push(self.current.snapshot());
        }
        if all.is_empty() {
            return None;
        }
        let want = end_time - seconds as i64 * 10_000_000;
        let start_idx = all
            .iter()
            .enumerate()
            .filter(|(_, g)| g.has_key && g.start_time <= want)
            .map(|(i, _)| i)
            .last()
            .or_else(|| all.iter().position(|g| g.has_key))?;
        let start_time = all[start_idx].start_time;
        let prev_audio_gop = if start_idx > 0 { Some(all[start_idx - 1].clone()) } else { None };
        let gops = all.split_off(start_idx);
        Some(ClipSnapshot { start_time, end_time, prev_audio_gop, gops })
    }

    #[cfg(test)]
    fn sync(&self) {
        if let Some(jobs) = self.disk.as_ref().and_then(|d| d.jobs.as_ref()) {
            let (tx, rx) = channel();
            let _ = jobs.send(Job::Sync(tx));
            let _ = rx.recv();
        }
    }

    #[cfg(test)]
    fn ram_bytes(&self) -> usize {
        self.sealed.iter().map(|g| g.ram_bytes()).sum()
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        if let Some(d) = self.disk.as_mut() {
            d.closing.store(true, Ordering::Release);
            d.jobs = None; // the writer skips what is still queued and ends
            if let Some(t) = d.thread.take() {
                let _ = t.join();
            }
        }
    }
}

/// Removes replay files left behind by a crash (both legacy `replay-*.bin` and spilled `seg-*.bin`).
pub fn clean_replay_dir(dir: &Path) {
    let me_old = format!("replay-{}-", std::process::id());
    let me_seg = format!("seg-{}-", std::process::id());
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_stale_old = name.starts_with("replay-") && name.ends_with(".bin") && !name.starts_with(&me_old);
            let is_stale_seg = name.starts_with("seg-") && name.ends_with(".bin") && !name.starts_with(&me_seg);
            if is_stale_old || is_stale_seg {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

// ── MP4 writing (no encoding: the packets go in as they are) ───────────────────────────────────────────────

struct Mp4 {
    writer: IMFSinkWriter,
    video: u32,
    audio: Vec<u32>,
}

impl Mp4 {
    unsafe fn create(path: &Path, video: &[u8], audio: &[Vec<u8>]) -> Result<Mp4> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let attrs = attributes(3)?;
        attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        // The index stays at the end of the file (as with OBS): players and Discord are fine with it.
        let p = wide(&path.to_string_lossy());
        let file = MFCreateFile(MF_ACCESSMODE_READWRITE, MF_OPENMODE_DELETE_IF_EXIST, MF_FILEFLAGS_NONE, PCWSTR(p.as_ptr()))
            .ctx("creating the MP4 file")?;
        let ext = wide(".mp4");
        let writer = MFCreateSinkWriterFromURL(PCWSTR(ext.as_ptr()), &file, &attrs).ctx("starting the MP4 writer")?;
        let vt = type_from_blob(video)?;
        let v = writer.AddStream(&vt).ctx("adding the video track")?;
        writer.SetInputMediaType(v, &vt, None).ctx("the MP4 writer refused the video")?;
        let mut a = Vec::new();
        for (i, blob) in audio.iter().enumerate() {
            let at = type_from_blob(blob)?;
            let s = writer.AddStream(&at).ctx(&format!("adding audio track {}", i + 1))?;
            writer.SetInputMediaType(s, &at, None).ctx("the MP4 writer refused the audio")?;
            a.push(s);
        }
        writer.BeginWriting().ctx("BeginWriting")?;
        Ok(Mp4 { writer, video: v, audio: a })
    }

    unsafe fn write(&self, stream: u32, data: &[u8], time: i64, dur: i64, key: bool) -> Result<()> {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut p = std::ptr::null_mut();
        buffer.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(dur)?;
        if key {
            sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
        }
        self.writer.WriteSample(stream, &sample).ctx("writing the MP4")
    }

    unsafe fn finish(self) -> Result<()> {
        self.writer.Finalize().ctx("finishing the MP4 file")
    }
}

/// Lowers both CPU scheduling priority and Windows disk/memory I/O priority so saving a clip never stutters a game.
struct BackgroundIo(bool);

impl BackgroundIo {
    fn enter() -> Self {
        unsafe {
            let th = GetCurrentThread();
            if SetThreadPriority(th, THREAD_MODE_BACKGROUND_BEGIN).is_ok() {
                BackgroundIo(true)
            } else {
                let _ = SetThreadPriority(th, THREAD_PRIORITY_BELOW_NORMAL);
                BackgroundIo(false)
            }
        }
    }
}

impl Drop for BackgroundIo {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
            }
        }
    }
}

/// A recording being written live.
struct FileOut {
    mp4: Mp4,
    path: PathBuf,
    start: i64,
    frames: u64,
    video_end: i64,
    stop: Option<(i64, Instant, Sender<Result<FileStats>>)>,
    /// Per stream (0 = video, 1.. = audio): a packet reaching the stop time has come in.
    reached: Vec<bool>,
    failed: Option<Error>,
}

/// Saves a clip from an immutable `ClipSnapshot` on a background-priority thread.
fn save_clip(snap: ClipSnapshot, path: PathBuf, video: Vec<u8>, audio: Vec<Vec<u8>>) -> Result<ClipStats> {
    let _bg = BackgroundIo::enter();
    let _com = ComGuard::mta();
    let _mf = MfLife::start()?;
    if snap.gops.is_empty() {
        return Err("the clip buffer is still empty".into());
    }
    let t0 = snap.start_time;
    let mp4 = unsafe { Mp4::create(&path, &video, &audio)? };
    let mut frames = 0u64;
    let mut end = 0i64;
    let mut last_ts = vec![-1i64; 1 + audio.len()];
    let mut bounce = AlignedBuf::new();
    let read_err = |x: std::io::Error| Error(format!("reading the clip buffer: {x}"));

    let mut write_pkt = |m: &PacketMeta, bytes: &[u8]| -> Result<()> {
        if m.time < t0 {
            return Ok(());
        }
        if m.stream != 0 && m.time > snap.end_time {
            return Ok(());
        }
        let s_idx = m.stream as usize;
        let stream = if m.stream == 0 {
            mp4.video
        } else {
            match mp4.audio.get(s_idx - 1) {
                Some(&s) => s,
                None => return Ok(()),
            }
        };
        let ts = (m.time - t0).max(0);
        if let Some(prev) = last_ts.get_mut(s_idx) {
            if ts <= *prev {
                return Ok(());
            }
            *prev = ts;
        }
        let slice = &bytes[m.off as usize..(m.off + m.len) as usize];
        unsafe { mp4.write(stream, slice, ts, m.dur, m.key)? };
        if m.stream == 0 {
            frames += 1;
            end = end.max(ts + m.dur);
        }
        Ok(())
    };

    let r = (|| -> Result<()> {
        // Any boundary audio packets that arrived right before the starting video keyframe.
        if let Some(prev) = &snap.prev_audio_gop {
            let has_boundary = prev.meta.iter().any(|m| m.stream != 0 && m.time >= t0 && m.time <= snap.end_time);
            if has_boundary {
                let bytes = prev.bytes(&mut bounce).map_err(read_err)?;
                for m in &prev.meta {
                    if m.stream != 0 {
                        write_pkt(m, &*bytes)?;
                    }
                }
            }
        }
        for gop in &snap.gops {
            let bytes = gop.bytes(&mut bounce).map_err(read_err)?;
            for m in &gop.meta {
                write_pkt(m, &*bytes)?;
            }
        }
        Ok(())
    })();
    let fin = unsafe { mp4.finish() };
    if let Err(e) = r.and(fin) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok(ClipStats { path, duration: end, frames, bytes })
}

// ── the thread ─────────────────────────────────────────────────────────────────────────────────────────────

/// Audio packets kept to start a file at a video key frame that arrives after them (3 s).
const RECENT: i64 = 30_000_000;
/// How long a stopping file waits for the slowest stream to reach the stop time.
const STOP_WAIT: Duration = Duration::from_millis(2500);

pub fn run(setup: MuxSetup, rx: Receiver<MuxMsg>, ready: Sender<Result<()>>) -> Option<FileStats> {
    let _com = ComGuard::mta();
    let _mf = match MfLife::start() {
        Ok(m) => m,
        Err(e) => {
            let _ = ready.send(Err(e));
            return None;
        }
    };
    let mut aac = Vec::new();
    for _ in 0..setup.audio_tracks {
        match AacEncoder::new() {
            Ok(a) => aac.push(a),
            Err(e) => {
                let _ = ready.send(Err(e));
                return None;
            }
        }
    }
    let audio_types: Vec<Vec<u8>> = aac.iter().map(|a| a.out_type.clone()).collect();
    let mut ring = setup.replay.as_ref().map(|(dir, cap)| Ring::create(dir, setup.replay_seconds, *cap));
    let _ = ready.send(Ok(()));

    let fail_session = |e: &Error| {
        log::error!("mux: {e}");
        let mut slot = setup.error.lock();
        if slot.is_none() {
            *slot = Some(e.0.clone());
        }
    };
    let fail_file = |e: &Error| {
        log::error!("mux: {e}");
        let mut slot = setup.file_error.lock();
        if slot.is_none() {
            *slot = Some(e.0.clone());
        }
    };
    let tracks = setup.audio_tracks as usize;
    let mut video_type: Option<Vec<u8>> = None;
    let mut recent: Vec<VecDeque<Packet>> = vec![VecDeque::new(); tracks];
    let mut pending: Option<(PathBuf, i64)> = None;
    let mut pending_stop: Option<(i64, Instant, Sender<Result<FileStats>>)> = None;
    let mut file: Option<FileOut> = None;
    let mut done: Option<FileStats> = None;
    let mut out = Vec::new();

    // Writes one packet to the live file (if any and it is past its start, before its stop).
    fn to_file(f: &mut FileOut, stream: u8, p: &Packet) -> Result<()> {
        if let Some((at, _, _)) = &f.stop {
            if p.time + p.dur >= *at {
                if let Some(r) = f.reached.get_mut(stream as usize) {
                    *r = true;
                }
            }
            if p.time >= *at {
                return Ok(());
            }
        }
        if f.failed.is_some() || p.time < f.start {
            return Ok(());
        }
        let id = if stream == 0 { f.mp4.video } else { f.mp4.audio[stream as usize - 1] };
        unsafe { f.mp4.write(id, &p.data, p.time - f.start, p.dur, p.key) }?;
        if stream == 0 {
            f.frames += 1;
            f.video_end = f.video_end.max(p.time + p.dur);
        }
        Ok(())
    }

    fn finish_file(f: FileOut) -> Result<FileStats> {
        let stats = FileStats {
            path: f.path.clone(),
            duration: (f.video_end - f.start).max(0),
            frames: f.frames,
            bytes: 0,
        };
        let err = f.failed;
        let r = unsafe { f.mp4.finish() };
        let bytes = std::fs::metadata(&stats.path).map(|m| m.len()).unwrap_or(0);
        if let Some(e) = err {
            if stats.frames == 0 {
                let _ = std::fs::remove_file(&stats.path);
                return Err(e);
            }
            return Ok(FileStats { bytes, ..stats });
        }
        r.map(|_| FileStats { bytes, ..stats })
    }

    loop {
        let msg = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(MuxMsg::Finish),
        };
        let mut finishing = false;
        match msg {
            None => {}
            Some(MuxMsg::VideoFormat(t)) => video_type = Some(t),
            Some(MuxMsg::Video(p)) => {
                if let Some(r) = ring.as_mut() {
                    r.push(0, &p);
                    setup.buffered_ms.store(r.buffered_ms(setup.replay_seconds), Ordering::Relaxed);
                }
                // A file waiting for its first key frame starts here, with the audio from that moment.
                if file.is_none() && p.key {
                    if let (Some((path, from)), Some(vt)) = (&pending, &video_type) {
                        if p.time >= *from - 10_000_000 {
                            match unsafe { Mp4::create(path, vt, &audio_types) } {
                                Ok(mp4) => {
                                    let mut f = FileOut {
                                        mp4,
                                        path: path.clone(),
                                        start: p.time,
                                        frames: 0,
                                        video_end: p.time,
                                        stop: pending_stop.take(),
                                        reached: vec![false; tracks + 1],
                                        failed: None,
                                    };
                                    for (i, q) in recent.iter().enumerate() {
                                        for a in q.iter().filter(|a| a.time >= p.time) {
                                            if let Err(e) = to_file(&mut f, i as u8 + 1, a) {
                                                fail_file(&e);
                                                f.failed = Some(e);
                                            }
                                        }
                                    }
                                    file = Some(f);
                                }
                                Err(e) => {
                                    fail_file(&e);
                                    if let Some((_, _, reply)) = pending_stop.take() {
                                        let _ = reply.send(Err(e));
                                    }
                                }
                            }
                            pending = None;
                        }
                    }
                }
                if let Some(f) = file.as_mut() {
                    if let Err(e) = to_file(f, 0, &p) {
                        fail_file(&e);
                        f.failed = Some(e);
                    }
                }
            }
            Some(MuxMsg::Audio { track, time, data }) => {
                let t = track as usize;
                if let Some(enc) = aac.get_mut(t) {
                    out.clear();
                    if let Err(e) = enc.encode(&data, time, &mut out) {
                        fail_session(&e);
                    }
                    for p in out.drain(..) {
                        if let Some(r) = ring.as_mut() {
                            r.push(t as u8 + 1, &p);
                        }
                        if let Some(f) = file.as_mut() {
                            if let Err(e) = to_file(f, t as u8 + 1, &p) {
                                fail_file(&e);
                                f.failed = Some(e);
                            }
                        }
                        let q = &mut recent[t];
                        q.push_back(p);
                        let newest = q.back().map(|x| x.time).unwrap_or(0);
                        while q.front().map(|x| newest - x.time > RECENT).unwrap_or(false) {
                            q.pop_front();
                        }
                    }
                }
            }
            Some(MuxMsg::StartFile { path, from }) => {
                *setup.file_error.lock() = None;
                pending_stop = None;
                pending = Some((path, from));
            }
            Some(MuxMsg::StopFile { at, reply }) => match file.as_mut() {
                Some(f) => f.stop = Some((at, Instant::now(), reply)),
                None if pending.is_some() => {
                    pending_stop = Some((at, Instant::now(), reply));
                }
                None => {
                    let msg = setup.file_error.lock().clone().unwrap_or_else(|| "the recording had not started yet".into());
                    let _ = reply.send(Err(Error(msg)));
                }
            },
            Some(MuxMsg::SaveClip { seconds, path, reply }) => match (&ring, &video_type) {
                (Some(r), Some(vt)) => match r.clip(seconds) {
                    Some(snap) => {
                        let (vt, at) = (vt.clone(), audio_types.clone());
                        let spawned = std::thread::Builder::new().name("snip-clip".into()).spawn(move || {
                            let _ = reply.send(save_clip(snap, path, vt, at));
                        });
                        if let Err(e) = spawned {
                            log::error!("clip thread: {e}");
                        }
                    }
                    None => {
                        let _ = reply.send(Err("the clip buffer is still empty".into()));
                    }
                },
                (None, _) => {
                    let _ = reply.send(Err("instant replay is off".into()));
                }
                (_, None) => {
                    let _ = reply.send(Err("the clip buffer is still empty".into()));
                }
            },
            Some(MuxMsg::Finish) => finishing = true,
        }

        if finishing {
            // The last audio inside the AAC encoders.
            for (t, enc) in aac.iter_mut().enumerate() {
                out.clear();
                let _ = enc.flush(&mut out);
                for p in out.drain(..) {
                    if let Some(f) = file.as_mut() {
                        let _ = to_file(f, t as u8 + 1, &p);
                    }
                }
            }
            if let Some((_, _, reply)) = pending_stop.take() {
                let _ = reply.send(Err("the recording ended before its first frame".into()));
            }
            if let Some(f) = file.take() {
                let reply = f.stop.as_ref().map(|(_, _, r)| r.clone());
                let r = finish_file(f);
                if let Some(reply) = reply {
                    let _ = reply.send(r.clone());
                }
                match r {
                    Ok(s) => done = Some(s),
                    Err(e) => fail_file(&e),
                }
            }
            break;
        }

        // If a pending recording was stopped before its first keyframe arrived and waited too long, bail cleanly.
        if let Some((_, since, _)) = &pending_stop {
            if since.elapsed() > STOP_WAIT {
                pending = None;
                if let Some((_, _, reply)) = pending_stop.take() {
                    let _ = reply.send(Err("the recording had not started yet".into()));
                }
            }
        }

        // A stopping file ends once video and every audio track got to the stop time (or waited long enough).
        let ready_to_close = file
            .as_ref()
            .and_then(|f| f.stop.as_ref().map(|(_, since, _)| (*since, f)))
            .map(|(since, f)| f.failed.is_some() || f.reached.iter().all(|&r| r) || since.elapsed() > STOP_WAIT)
            .unwrap_or(false);
        if ready_to_close {
            if let Some(mut f) = file.take() {
                let (_, _, reply) = f.stop.take().expect("checked");
                let _ = reply.send(finish_file(f));
            }
        }
    }
    drop(ring);
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(time: i64, len: usize, key: bool) -> Packet {
        Packet { time, dur: 166_666, key, data: vec![((time / 166_666) & 0xFF) as u8; len] }
    }

    fn files_in(dir: &Path) -> usize {
        std::fs::read_dir(dir).map(|rd| rd.count()).unwrap_or(0)
    }

    /// Every packet of the snapshot reads back as `pkt` / the audio test packets wrote it.
    fn assert_intact(snap: &ClipSnapshot) {
        let mut bounce = AlignedBuf::new();
        for g in &snap.gops {
            let bytes = g.bytes(&mut bounce).unwrap();
            assert_eq!(bytes.len(), g.len);
            for m in &g.meta {
                let slice = &bytes[m.off as usize..(m.off + m.len) as usize];
                if m.stream == 0 {
                    assert!(slice.iter().all(|&x| x == ((m.time / 166_666) & 0xFF) as u8), "video packet at {}", m.time);
                } else {
                    assert!(slice.iter().all(|&x| x == 42), "audio packet at {}", m.time);
                }
            }
        }
    }

    #[test]
    fn ring_keeps_only_the_newest_gop_in_ram_and_reads_back_intact() {
        let dir = std::env::temp_dir().join(format!("snip-ring-disk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut r = Ring::create(&dir, 5, 10_000_000);
        // 20 s of 60 fps video (key every 2 s) and audio on track 1.
        for i in 0..1200i64 {
            r.push(0, &pkt(i * 166_666, 200, i % 120 == 0));
            if i % 6 == 0 {
                r.push(1, &Packet { time: i * 166_666 + 5, dur: 213_333, key: true, data: vec![42; 32] });
            }
        }
        r.sync();
        // Every sealed GOP went to the one ring file; RAM holds only the GOP being filled.
        assert_eq!(r.ram_bytes(), 0);
        assert_eq!(files_in(&dir), 1);
        let snap = r.clip(5).unwrap();
        assert_eq!(snap.start_time, snap.gops[0].start_time);
        assert!(snap.gops[0].has_key);
        assert!(snap.end_time - snap.start_time >= 5 * 10_000_000);
        assert!(snap.end_time - snap.start_time <= 7 * 10_000_000);
        for g in &snap.gops {
            for m in &g.meta {
                assert!(m.time >= snap.start_time || m.stream != 0);
            }
        }
        assert_intact(&snap);
        assert_eq!(r.buffered_ms(5), 5000);
        // Windows deletes the file once the ring and every snapshot let go of it.
        drop(r);
        assert_eq!(files_in(&dir), 1, "a snapshot still reads it");
        drop(snap);
        assert_eq!(files_in(&dir), 0, "leftover ring file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clip_being_saved_survives_the_file_wrapping_around() {
        let dir = std::env::temp_dir().join(format!("snip-ring-wrap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // 1 s GOPs of 60 x 200 bytes (3 sectors each): a 64 KB file holds 5 of them, so it wraps every 5 s.
        let mut r = Ring::with_limits(&dir, 4, 64 * 1024, RAM_CEILING);
        for i in 0..600i64 {
            r.push(0, &pkt(i * 166_666, 200, i % 60 == 0));
        }
        r.sync();
        let snap = r.clip(4).unwrap();
        assert!(snap.gops.len() >= 4);
        // 20 more seconds: the ring file wraps around 4 times while the clip is "being saved".
        for i in 600..1800i64 {
            r.push(0, &pkt(i * 166_666, 200, i % 60 == 0));
        }
        r.sync();
        assert_intact(&snap);
        // The new GOPs went past the end of the file instead of piling up in RAM, and read back intact too.
        assert_eq!(r.ram_bytes(), 0);
        let newest = r.clip(4).unwrap();
        assert_intact(&newest);
        drop(newest);
        drop(snap);
        // With the clip saved, the ring wraps inside its 64 KB again and stays readable. (A GOP a second, as in
        // real time: a GOP the writer hasn't reached yet is never overwritten either.)
        for i in 1800..2400i64 {
            r.push(0, &pkt(i * 166_666, 200, i % 60 == 0));
            if i % 60 == 0 {
                r.sync();
            }
        }
        r.sync();
        let disk = r.disk.as_ref().unwrap();
        assert!(disk.head <= 64 * 1024, "head {}", disk.head);
        let snap = r.clip(4).unwrap();
        assert!(snap.end_time - snap.start_time >= 4 * 10_000_000);
        assert_intact(&snap);
        drop(snap);
        drop(r);
        assert_eq!(files_in(&dir), 0, "leftover ring file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_ring_file_the_buffer_stays_in_ram_under_the_ceiling() {
        // A file where the folder should go: no ring file can be made there.
        let blocker = std::env::temp_dir().join(format!("snip-ring-blocked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&blocker);
        std::fs::write(&blocker, b"not a folder").unwrap();
        let mut r = Ring::with_limits(&blocker.join("replay"), 60, 64 * 1024 * 1024, 50_000);
        assert!(r.disk.is_none());
        for i in 0..1200i64 {
            r.push(0, &pkt(i * 166_666, 200, i % 60 == 0));
        }
        assert!(r.ram_bytes() <= 50_000, "ram {}", r.ram_bytes());
        let snap = r.clip(60).unwrap();
        assert!(snap.gops.len() >= 3);
        assert_intact(&snap);
        let _ = std::fs::remove_file(&blocker);
    }

    #[test]
    fn clip_handles_audio_arriving_before_start_keyframe_without_negative_timestamps() {
        let dir = std::env::temp_dir().join(format!("snip-ring-audio-{}", std::process::id()));
        let mut r = Ring::create(&dir, 5, 10_000_000);
        // GOP 1 at t = 0..2s, with an audio packet at t = 2.005s arriving right BEFORE GOP 2's keyframe at t = 2.000s.
        r.push(0, &pkt(0, 100, true));
        r.push(0, &pkt(10_000_000, 100, false));
        r.push(1, &Packet { time: 20_050_000, dur: 213_333, key: true, data: vec![7; 16] });
        // GOP 2 starts at t = 2.000s, runs to t = 7.000s.
        r.push(0, &pkt(20_000_000, 100, true));
        r.push(0, &pkt(70_000_000, 100, false));
        let snap = r.clip(5).unwrap();
        assert_eq!(snap.start_time, 20_000_000);
        // The boundary audio packet at 20.05s is preserved in prev_audio_gop with non-negative offset!
        let prev = snap.prev_audio_gop.as_ref().unwrap();
        let boundary: Vec<_> = prev.meta.iter().filter(|m| m.stream == 1 && m.time >= snap.start_time).collect();
        assert_eq!(boundary.len(), 1);
        assert_eq!(boundary[0].time - snap.start_time, 50_000);
        drop(snap);
        drop(r);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
