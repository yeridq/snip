//! Real-time per-source audio processing (48 kHz stereo 16-bit PCM):
//! mono mixdown, 80 Hz high-pass rumble filter, bass/treble shelving EQ,
//! hysteresis noise gate, smoothed volume/gain (0..200%), and peak limiter.
//! Zero allocations on the audio path.

use std::f32::consts::{FRAC_1_SQRT_2, PI};

use crate::align::{CHANNELS, RATE};

/// Minimum reported meter level in dBFS.
pub const FLOOR_DB: f32 = -60.0;

/// Per-source audio edits applied live during capture and previewed by the audio monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioFx {
    /// Linear gain multiplier: 0.0 (mute) ..= 2.0 (+6 dB boost). Default 1.0 (100%).
    pub volume: f32,
    /// Mix stereo to mono (same signal in both channels).
    pub mono: bool,
    /// Noise gate open threshold in dBFS (-60..=-10), or None when off.
    pub noise_gate_db: Option<f32>,
    /// 80 Hz high-pass filter (cuts desk rumble, wind, low hum).
    pub high_pass: bool,
    /// Low-shelf bass adjustment at 120 Hz (-12..=12 dB).
    pub bass_db: f32,
    /// High-shelf treble adjustment at 6000 Hz (-12..=12 dB).
    pub treble_db: f32,
    /// Soft peak limiter to prevent harsh clipping when boosting or shouting.
    pub limiter: bool,
}

impl Default for AudioFx {
    fn default() -> Self {
        Self {
            volume: 1.0,
            mono: false,
            noise_gate_db: None,
            high_pass: false,
            bass_db: 0.0,
            treble_db: 0.0,
            limiter: false,
        }
    }
}

impl AudioFx {
    pub fn clamped(self) -> Self {
        Self {
            volume: self.volume.clamp(0.0, 2.0),
            mono: self.mono,
            noise_gate_db: self.noise_gate_db.map(|db| db.clamp(-60.0, -10.0)),
            high_pass: self.high_pass,
            bass_db: self.bass_db.clamp(-12.0, 12.0),
            treble_db: self.treble_db.clamp(-12.0, 12.0),
            limiter: self.limiter,
        }
    }

    pub fn is_identity(&self) -> bool {
        (self.volume - 1.0).abs() < 1e-4
            && !self.mono
            && self.noise_gate_db.is_none()
            && !self.high_pass
            && self.bass_db.abs() < 0.05
            && self.treble_db.abs() < 0.05
            && !self.limiter
    }
}

/// Level reading from a processed block of audio (used by the Settings live meter).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioLevel {
    /// Pre-FX input peak in dBFS (-60..=0).
    pub raw_db: f32,
    /// Post-FX output peak in dBFS (-60..=0).
    pub peak_db: f32,
    /// Output reached >= -0.5 dBFS (near digital full scale).
    pub clipping: bool,
    /// Noise gate is enabled and currently closed (suppressing quiet signal).
    pub gated: bool,
}

impl Default for AudioLevel {
    fn default() -> Self {
        Self { raw_db: FLOOR_DB, peak_db: FLOOR_DB, clipping: false, gated: false }
    }
}

#[inline]
pub fn linear_to_db(amp: f32) -> f32 {
    if amp <= 1e-5 {
        FLOOR_DB
    } else {
        (20.0 * amp.log10()).clamp(FLOOR_DB, 0.0)
    }
}

#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Stereo Direct-Form-II Transposed biquad filter.
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
}

impl Biquad {
    fn identity() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: [0.0; 2], z2: [0.0; 2] }
    }

    fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }

    /// 2nd-order Butterworth high-pass filter (RBJ Audio EQ Cookbook).
    fn high_pass(freq_hz: f32, sample_rate: f32) -> Self {
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b0 = ((1.0 + cos_w0) * 0.5) / a0;
        let b1 = -(1.0 + cos_w0) / a0;
        let b2 = ((1.0 + cos_w0) * 0.5) / a0;
        let a1 = (-2.0 * cos_w0) / a0;
        let a2 = (1.0 - alpha) / a0;
        Self { b0, b1, b2, a1, a2, z1: [0.0; 2], z2: [0.0; 2] }
    }

    /// Low-shelf filter (RBJ Audio EQ Cookbook, shelf slope S = 0.7).
    fn low_shelf(freq_hz: f32, gain_db: f32, sample_rate: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let slope = 0.7_f32;
        let alpha = sin_w0 * 0.5 * ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let b0 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        let b1 = (2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        let b2 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        let a1 = (-2.0 * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        let a2 = ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
        Self { b0, b1, b2, a1, a2, z1: [0.0; 2], z2: [0.0; 2] }
    }

    /// High-shelf filter (RBJ Audio EQ Cookbook, shelf slope S = 0.7).
    fn high_shelf(freq_hz: f32, gain_db: f32, sample_rate: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let slope = 0.7_f32;
        let alpha = sin_w0 * 0.5 * ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let b0 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        let b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        let b2 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        let a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        let a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
        Self { b0, b1, b2, a1, a2, z1: [0.0; 2], z2: [0.0; 2] }
    }

    fn set_coeffs(&mut self, other: Biquad) {
        self.b0 = other.b0;
        self.b1 = other.b1;
        self.b2 = other.b2;
        self.a1 = other.a1;
        self.a2 = other.a2;
    }

    #[inline]
    fn tick(&mut self, ch: usize, x: f32) -> f32 {
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        y
    }
}

/// Stateful stereo DSP chain for one audio source (48 kHz).
pub struct AudioProcessor {
    hpf: Biquad,
    bass: Biquad,
    treble: Biquad,
    last_bass_db: f32,
    last_treble_db: f32,
    was_hpf: bool,
    /// Smoothed linear volume multiplier to avoid zipper noise when dragging sliders.
    cur_gain: f32,
    /// Noise gate state.
    gate_env: f32,
    gate_open: bool,
    gate_hold: u32,
    gate_gain: f32,
    /// Peak limiter envelope.
    lim_env: f32,
}

impl Default for AudioProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioProcessor {
    pub fn new() -> Self {
        let sr = RATE as f32;
        Self {
            hpf: Biquad::high_pass(80.0, sr),
            bass: Biquad::identity(),
            treble: Biquad::identity(),
            last_bass_db: 0.0,
            last_treble_db: 0.0,
            was_hpf: false,
            cur_gain: 1.0,
            gate_env: 0.0,
            gate_open: false,
            gate_hold: 0,
            gate_gain: 1.0,
            lim_env: 0.0,
        }
    }

    /// Processes interleaved 48 kHz stereo PCM in-place and returns the block's level reading.
    pub fn process(&mut self, samples: &mut [i16], fx: AudioFx) -> AudioLevel {
        let fx = fx.clamped();
        if samples.is_empty() {
            return AudioLevel {
                raw_db: FLOOR_DB,
                peak_db: FLOOR_DB,
                clipping: false,
                gated: fx.noise_gate_db.is_some() && !self.gate_open,
            };
        }

        // Fast bypass when everything is at defaults and gain/gate have already settled.
        if fx.is_identity() && (self.cur_gain - 1.0).abs() < 1e-4 && (self.gate_gain - 1.0).abs() < 1e-4 {
            let mut peak = 0i32;
            for &s in samples.iter() {
                peak = peak.max((s as i32).abs());
            }
            let norm = peak as f32 / 32768.0;
            let db = linear_to_db(norm);
            return AudioLevel { raw_db: db, peak_db: db, clipping: norm >= 0.944, gated: false };
        }

        let sr = RATE as f32;
        if fx.high_pass != self.was_hpf {
            self.hpf.reset();
            self.was_hpf = fx.high_pass;
        }
        if (fx.bass_db - self.last_bass_db).abs() >= 0.05 {
            self.bass.set_coeffs(Biquad::low_shelf(120.0, fx.bass_db, sr));
            self.last_bass_db = fx.bass_db;
            if fx.bass_db.abs() < 0.05 {
                self.bass.reset();
            }
        }
        if (fx.treble_db - self.last_treble_db).abs() >= 0.05 {
            self.treble.set_coeffs(Biquad::high_shelf(6000.0, fx.treble_db, sr));
            self.last_treble_db = fx.treble_db;
            if fx.treble_db.abs() < 0.05 {
                self.treble.reset();
            }
        }

        let use_bass = fx.bass_db.abs() >= 0.05;
        let use_treble = fx.treble_db.abs() >= 0.05;

        // Time constants at 48 kHz.
        const GAIN_SMOOTH: f32 = 0.004; // ~5 ms ramp
        const GATE_ENV_ATK: f32 = 0.02; // ~1 ms peak attack
        const GATE_ENV_REL: f32 = 0.0005; // ~40 ms peak release
        const GATE_HOLD_SAMPLES: u32 = (RATE as f32 * 0.09) as u32; // 90 ms hold
        const GATE_OPEN_STEP: f32 = 1.0 / (RATE as f32 * 0.004); // 4 ms fade-in
        const GATE_CLOSE_STEP: f32 = 1.0 / (RATE as f32 * 0.14); // 140 ms fade-out

        // Peak limiter constants: threshold -2.5 dBFS (0.75), ceiling -0.5 dBFS (0.944).
        const LIM_THRESH: f32 = 0.75;
        const LIM_CEIL: f32 = 0.944;
        const LIM_ATK: f32 = 0.04; // ~0.5 ms
        const LIM_REL: f32 = 0.00035; // ~60 ms

        let gate_thresholds = fx.noise_gate_db.map(|db| (db_to_linear(db), db_to_linear(db - 4.0)));

        let mut raw_peak = 0.0_f32;
        let mut out_peak = 0.0_f32;

        for frame in samples.chunks_exact_mut(CHANNELS) {
            let mut l = frame[0] as f32 / 32768.0;
            let mut r = frame[1] as f32 / 32768.0;
            raw_peak = raw_peak.max(l.abs().max(r.abs()));

            if fx.mono {
                let m = 0.5 * (l + r);
                l = m;
                r = m;
            }
            if fx.high_pass {
                l = self.hpf.tick(0, l);
                r = self.hpf.tick(1, r);
            }
            if use_bass {
                l = self.bass.tick(0, l);
                r = self.bass.tick(1, r);
            }
            if use_treble {
                l = self.treble.tick(0, l);
                r = self.treble.tick(1, r);
            }

            if let Some((open_th, close_th)) = gate_thresholds {
                let lvl = l.abs().max(r.abs());
                if lvl > self.gate_env {
                    self.gate_env += (lvl - self.gate_env) * GATE_ENV_ATK;
                } else {
                    self.gate_env += (lvl - self.gate_env) * GATE_ENV_REL;
                }
                if self.gate_env >= open_th {
                    self.gate_open = true;
                    self.gate_hold = GATE_HOLD_SAMPLES;
                } else if self.gate_open {
                    if self.gate_env >= close_th {
                        self.gate_hold = GATE_HOLD_SAMPLES;
                    } else if self.gate_hold > 0 {
                        self.gate_hold -= 1;
                    } else {
                        self.gate_open = false;
                    }
                }
                if self.gate_open {
                    self.gate_gain = (self.gate_gain + GATE_OPEN_STEP).min(1.0);
                } else {
                    self.gate_gain = (self.gate_gain - GATE_CLOSE_STEP).max(0.0);
                }
                l *= self.gate_gain;
                r *= self.gate_gain;
            } else {
                self.gate_open = true;
                self.gate_gain = (self.gate_gain + GATE_OPEN_STEP).min(1.0);
                if self.gate_gain < 1.0 {
                    l *= self.gate_gain;
                    r *= self.gate_gain;
                }
            }

            self.cur_gain += (fx.volume - self.cur_gain) * GAIN_SMOOTH;
            l *= self.cur_gain;
            r *= self.cur_gain;

            if fx.limiter {
                let p = l.abs().max(r.abs());
                if p > self.lim_env {
                    self.lim_env += (p - self.lim_env) * LIM_ATK;
                } else {
                    self.lim_env += (p - self.lim_env) * LIM_REL;
                }
                if self.lim_env > LIM_THRESH {
                    // Soft-knee gain reduction mapping [LIM_THRESH .. inf) smoothly below LIM_CEIL.
                    let over = self.lim_env - LIM_THRESH;
                    let headroom = LIM_CEIL - LIM_THRESH;
                    let target = LIM_THRESH + headroom * (over / (over + headroom));
                    let g = target / self.lim_env;
                    l *= g;
                    r *= g;
                }
                // Brickwall safety soft-clip just below 0 dBFS for sudden transients.
                l = soft_ceil(l, LIM_CEIL);
                r = soft_ceil(r, LIM_CEIL);
            } else {
                self.lim_env *= 0.999;
            }

            let lc = l.clamp(-1.0, 1.0);
            let rc = r.clamp(-1.0, 1.0);
            out_peak = out_peak.max(lc.abs().max(rc.abs()));

            frame[0] = (lc * 32767.0).round() as i16;
            frame[1] = (rc * 32767.0).round() as i16;
        }

        AudioLevel {
            raw_db: linear_to_db(raw_peak),
            peak_db: linear_to_db(out_peak),
            clipping: out_peak >= 0.944, // >= -0.5 dBFS
            gated: fx.noise_gate_db.is_some() && !self.gate_open,
        }
    }
}

#[inline]
fn soft_ceil(x: f32, ceil: f32) -> f32 {
    let a = x.abs();
    if a <= ceil {
        x
    } else {
        let over = a - ceil;
        let room = 0.99 - ceil;
        let mapped = ceil + room * (over / (over + room));
        mapped.copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq_hz: f32, frames: usize, amp: f32) -> Vec<i16> {
        let mut out = Vec::with_capacity(frames * CHANNELS);
        for i in 0..frames {
            let v = ((2.0 * PI * freq_hz * i as f32 / RATE as f32).sin() * amp * 32767.0).round() as i16;
            out.push(v);
            out.push(v);
        }
        out
    }

    fn rms(samples: &[i16]) -> f32 {
        let sum: f64 = samples.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum();
        (sum / samples.len().max(1) as f64).sqrt() as f32
    }

    #[test]
    fn identity_leaves_samples_unchanged() {
        let orig = sine(440.0, 4800, 0.4);
        let mut buf = orig.clone();
        let mut proc = AudioProcessor::new();
        let lvl = proc.process(&mut buf, AudioFx::default());
        assert_eq!(buf, orig);
        assert!((lvl.peak_db - linear_to_db(0.4)).abs() < 0.3);
        assert!(!lvl.clipping && !lvl.gated);
    }

    #[test]
    fn volume_scales_and_boosts_cleanly() {
        let mut proc = AudioProcessor::new();
        let mut quiet = sine(1000.0, 9600, 0.4);
        proc.process(&mut quiet, AudioFx { volume: 0.5, ..Default::default() });
        // Measure tail after gain ramp settles.
        let r = rms(&quiet[4800 * 2..]);
        let expected = 0.2 * FRAC_1_SQRT_2;
        assert!((r - expected).abs() < 0.01, "got {r} expected {expected}");

        let mut boosted = sine(1000.0, 9600, 0.25);
        proc.process(&mut boosted, AudioFx { volume: 2.0, ..Default::default() });
        let r2 = rms(&boosted[4800 * 2..]);
        let expected2 = 0.5 * FRAC_1_SQRT_2;
        assert!((r2 - expected2).abs() < 0.01, "got {r2} expected {expected2}");
    }

    #[test]
    fn mono_centers_left_only_signal() {
        let mut proc = AudioProcessor::new();
        let mut buf = vec![0i16; 2000 * CHANNELS];
        for f in buf.chunks_exact_mut(CHANNELS) {
            f[0] = 16_000;
            f[1] = 0;
        }
        proc.process(&mut buf, AudioFx { mono: true, ..Default::default() });
        let last = &buf[buf.len() - 2..];
        assert_eq!(last[0], last[1]);
        assert!((last[0] - 8_000).abs() <= 2);
    }

    #[test]
    fn noise_gate_mutes_quiet_and_passes_loud() {
        let mut proc = AudioProcessor::new();
        let fx = AudioFx { noise_gate_db: Some(-30.0), ..Default::default() };
        // Very quiet (-50 dB) for 300 ms -> gated closed.
        let mut quiet = sine(440.0, 14_400, db_to_linear(-50.0));
        let lvl_q = proc.process(&mut quiet, fx);
        assert!(lvl_q.gated);
        assert!(rms(&quiet[12_000 * 2..]) < 1e-4);

        // Loud (-12 dB) for 100 ms -> opens gate quickly.
        let mut loud = sine(440.0, 4800, db_to_linear(-12.0));
        let lvl_l = proc.process(&mut loud, fx);
        assert!(!lvl_l.gated);
        assert!(rms(&loud[2400 * 2..]) > 0.15);
    }

    #[test]
    fn high_pass_and_eq_shape_spectrum() {
        let mut proc = AudioProcessor::new();
        let fx_hp = AudioFx { high_pass: true, ..Default::default() };
        let mut low = sine(30.0, 24_000, 0.5);
        let mut mid = sine(1000.0, 24_000, 0.5);
        proc.process(&mut low, fx_hp);
        proc.process(&mut mid, fx_hp);
        assert!(rms(&low[12_000 * 2..]) < rms(&mid[12_000 * 2..]) * 0.25);

        let mut proc_eq = AudioProcessor::new();
        let mut bass_tone = sine(60.0, 24_000, 0.2);
        let before = rms(&bass_tone[12_000 * 2..]);
        proc_eq.process(&mut bass_tone, AudioFx { bass_db: 9.0, ..Default::default() });
        let after = rms(&bass_tone[12_000 * 2..]);
        assert!(after > before * 2.0, "bass boost: {before} -> {after}");

        let mut proc_tr = AudioProcessor::new();
        let mut treble_tone = sine(10_000.0, 24_000, 0.2);
        let before_t = rms(&treble_tone[12_000 * 2..]);
        proc_tr.process(&mut treble_tone, AudioFx { treble_db: 9.0, ..Default::default() });
        let after_t = rms(&treble_tone[12_000 * 2..]);
        assert!(after_t > before_t * 2.0, "treble boost: {before_t} -> {after_t}");
    }

    #[test]
    fn limiter_prevents_hard_clipping() {
        let mut proc = AudioProcessor::new();
        let mut hot = sine(440.0, 9600, 0.9);
        proc.process(&mut hot, AudioFx { volume: 2.0, limiter: true, ..Default::default() });
        let max_sample = hot[2400 * 2..].iter().map(|s| (*s as i32).abs()).max().unwrap_or(0);
        // Should stay gracefully under digital full scale (32767) instead of flat-topping at 32767.
        assert!(max_sample < 32_500, "limiter peak was {max_sample}");
        assert!(max_sample > 26_000, "limiter over-squashed to {max_sample}");
    }
}
