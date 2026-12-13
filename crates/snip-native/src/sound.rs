//! Short sounds for when Snip shouldn't draw anything (a fullscreen game is in front): recording started or
//! stopped, clip saved, something failed. Made here as tiny WAVs and played asynchronously by Windows.

use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Start = 0,
    Stop = 1,
    Clip = 2,
}

const RATE: u32 = 44_100;

/// A soft bell-like note: quick attack, exponential decay.
fn tone(out: &mut Vec<i16>, freq: f32, secs: f32, gain: f32) {
    let n = (RATE as f32 * secs) as usize;
    let w = std::f32::consts::TAU * freq;
    for i in 0..n {
        let t = i as f32 / RATE as f32;
        let env = (t / 0.004).min(1.0) * (-(t / secs) * 4.5).exp();
        let s = (w * t).sin() * 0.85 + (2.0 * w * t).sin() * 0.15;
        out.push((s * env * gain * 32767.0) as i16);
    }
}

fn silence(out: &mut Vec<i16>, secs: f32) {
    out.extend(std::iter::repeat(0).take((RATE as f32 * secs) as usize));
}

/// 16-bit mono PCM in a RIFF/WAVE container.
pub fn wav(samples: &[i16]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // mono
    v.extend_from_slice(&RATE.to_le_bytes());
    v.extend_from_slice(&(RATE * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

fn make(cue: Cue) -> Vec<u8> {
    let mut s = Vec::new();
    match cue {
        // rising: G5 -> C6
        Cue::Start => {
            tone(&mut s, 784.0, 0.09, 0.2);
            silence(&mut s, 0.015);
            tone(&mut s, 1046.5, 0.16, 0.2);
        }
        // falling: C6 -> G5
        Cue::Stop => {
            tone(&mut s, 1046.5, 0.09, 0.2);
            silence(&mut s, 0.015);
            tone(&mut s, 784.0, 0.16, 0.2);
        }
        // a quick bright chirp: E6 -> A6
        Cue::Clip => {
            tone(&mut s, 1318.5, 0.06, 0.18);
            tone(&mut s, 1760.0, 0.14, 0.18);
        }
    }
    wav(&s)
}

pub fn play(cue: Cue) {
    static WAVS: OnceLock<[Vec<u8>; 3]> = OnceLock::new();
    let w = WAVS.get_or_init(|| [make(Cue::Start), make(Cue::Stop), make(Cue::Clip)]);
    unsafe {
        let _ = PlaySoundW(PCWSTR(w[cue as usize].as_ptr() as *const u16), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_is_well_formed() {
        let w = make(Cue::Clip);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        let data = u32::from_le_bytes([w[40], w[41], w[42], w[43]]) as usize;
        assert_eq!(w.len(), 44 + data);
        assert!(data > 10_000 && data < 40_000, "{data}");
    }
}
