//! Pure timeline logic for the audio tracks.
//!
//! Every track is written as one continuous stream of 48 kHz stereo frames that starts at the recording's
//! first instant. Capture devices deliver packets stamped with the performance counter; the [`Aligner`] puts
//! them on that timeline: tiny jitter is absorbed (the packet is treated as following on), a real gap (a
//! device that went quiet, loopback with nothing playing, a glitch) becomes silence, and overlap is trimmed.
//! So a track never drifts more than `tol` frames from the video, and two tracks can be mixed sample by
//! sample (the [`Mixer`]).

use std::collections::VecDeque;

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

/// Converts a 100 ns duration to frames at [`RATE`] (floor; negative stays negative).
pub fn frames_from_100ns(t: i64) -> i64 {
    (t as i128 * RATE as i128).div_euclid(10_000_000) as i64
}

/// Converts frames at [`RATE`] to 100 ns.
pub fn frames_to_100ns(f: u64) -> i64 {
    (f as i128 * 10_000_000 / RATE as i128) as i64
}

pub struct Aligner {
    written: u64,
    tol: u64,
    limit: Option<u64>,
}

impl Aligner {
    pub fn new(tol_frames: u64) -> Self {
        Aligner { written: 0, tol: tol_frames, limit: None }
    }

    /// Frames emitted so far.
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Nothing at or after `end` (in frames) is emitted any more.
    pub fn set_limit(&mut self, end: u64) {
        self.limit = Some(end);
    }

    fn room(&self) -> u64 {
        match self.limit {
            Some(l) => l.saturating_sub(self.written),
            None => u64::MAX,
        }
    }

    fn silence(&mut self, frames: u64, out: &mut Vec<i16>) {
        let n = frames.min(self.room());
        out.resize(out.len() + n as usize * CHANNELS, 0);
        self.written += n;
    }

    fn append(&mut self, data: &[i16], out: &mut Vec<i16>) {
        let n = ((data.len() / CHANNELS) as u64).min(self.room());
        out.extend_from_slice(&data[..n as usize * CHANNELS]);
        self.written += n;
    }

    /// A captured packet whose first frame belongs at `pos` (frames since the start; may be negative for audio
    /// captured just before it). `data` is interleaved stereo. Output goes to `out`.
    pub fn push(&mut self, pos: i64, data: &[i16], out: &mut Vec<i16>) {
        let n = (data.len() / CHANNELS) as i64;
        if n == 0 {
            return;
        }
        let w = self.written as i64;
        let d = pos - w;
        if d.unsigned_abs() <= self.tol {
            self.append(data, out);
        } else if d < 0 {
            let skip = -d;
            if skip < n {
                self.append(&data[skip as usize * CHANNELS..], out);
            }
        } else {
            self.silence(d as u64, out);
            self.append(data, out);
        }
    }

    /// Silence up to frame `pos` when the device has fallen behind it (no packets arrived).
    pub fn fill_to(&mut self, pos: i64, out: &mut Vec<i16>) {
        if pos > self.written as i64 {
            self.silence(pos as u64 - self.written, out);
        }
    }
}

/// Mixes two continuous tracks that start at the same instant, sample by sample, as far as both have arrived.
#[derive(Default)]
pub struct Mixer {
    a: VecDeque<i16>,
    b: VecDeque<i16>,
}

impl Mixer {
    pub fn push(&mut self, second: bool, samples: &[i16]) {
        if second { &mut self.b } else { &mut self.a }.extend(samples.iter().copied());
    }

    pub fn drain(&mut self, out: &mut Vec<i16>) {
        let n = self.a.len().min(self.b.len());
        out.reserve(n);
        for (x, y) in self.a.drain(..n).zip(self.b.drain(..n)) {
            out.push((x as i32 + y as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, v: i16) -> Vec<i16> {
        vec![v; frames * CHANNELS]
    }

    #[test]
    fn contiguous_packets_pass_through() {
        let mut a = Aligner::new(100);
        let mut out = Vec::new();
        a.push(0, &tone(480, 7), &mut out);
        a.push(480, &tone(480, 7), &mut out);
        assert_eq!(a.written(), 960);
        assert_eq!(out.len(), 960 * CHANNELS);
        assert!(out.iter().all(|&s| s == 7));
    }

    #[test]
    fn jitter_within_tolerance_is_absorbed() {
        let mut a = Aligner::new(100);
        let mut out = Vec::new();
        a.push(0, &tone(480, 1), &mut out);
        a.push(530, &tone(480, 1), &mut out); // 50 frames late: still contiguous
        a.push(900, &tone(480, 1), &mut out); // 60 frames early: still contiguous
        assert_eq!(a.written(), 1440);
        assert!(out.iter().all(|&s| s == 1));
    }

    #[test]
    fn gap_becomes_silence_and_start_offset_too() {
        let mut a = Aligner::new(100);
        let mut out = Vec::new();
        a.push(1000, &tone(10, 5), &mut out); // first packet arrives 1000 frames in
        assert_eq!(a.written(), 1010);
        assert!(out[..1000 * CHANNELS].iter().all(|&s| s == 0));
        assert!(out[1000 * CHANNELS..].iter().all(|&s| s == 5));
    }

    #[test]
    fn overlap_is_trimmed_and_old_packets_dropped() {
        let mut a = Aligner::new(10);
        let mut out = Vec::new();
        a.fill_to(1000, &mut out);
        a.push(900, &tone(200, 3), &mut out); // 100 frames overlap the past
        assert_eq!(a.written(), 1100);
        assert!(out[1000 * CHANNELS..].iter().all(|&s| s == 3));
        let before = out.len();
        a.push(0, &tone(50, 9), &mut out); // entirely in the past
        assert_eq!(out.len(), before);
    }

    #[test]
    fn negative_positions_skip_pre_roll() {
        let mut a = Aligner::new(10);
        let mut out = Vec::new();
        a.push(-100, &tone(300, 4), &mut out);
        assert_eq!(a.written(), 200);
    }

    #[test]
    fn limit_caps_output_exactly() {
        let mut a = Aligner::new(10);
        let mut out = Vec::new();
        a.set_limit(500);
        a.push(0, &tone(480, 1), &mut out);
        a.push(480, &tone(480, 1), &mut out);
        a.fill_to(10_000, &mut out);
        assert_eq!(a.written(), 500);
        assert_eq!(out.len(), 500 * CHANNELS);
    }

    #[test]
    fn mixer_sums_with_saturation() {
        let mut m = Mixer::default();
        let mut out = Vec::new();
        m.push(false, &[1000, 30000, -30000]);
        m.drain(&mut out);
        assert!(out.is_empty());
        m.push(true, &[1, 30000]);
        m.drain(&mut out);
        assert_eq!(out, vec![1001, i16::MAX]);
        m.push(true, &[-30000]);
        m.drain(&mut out);
        assert_eq!(out, vec![1001, i16::MAX, i16::MIN]);
    }

    #[test]
    fn frame_conversions_round_trip() {
        assert_eq!(frames_from_100ns(10_000_000), 48_000);
        assert_eq!(frames_from_100ns(-1), -1);
        assert_eq!(frames_to_100ns(48_000), 10_000_000);
    }
}
