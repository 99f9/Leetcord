//! Lock-free, zero-allocation 48 kHz real-time stereo DSP chain for Leetcord Phoenix Stereo.
//!
//! Runs directly on the audio thread inside `opus_encode_float`:
//!   1. 80 Hz 2nd-order Butterworth High-Pass Filter (rumble removal)
//!   2. Stereo-linked smooth Noise Gate (attack / hold / release)
//!   3. 3-Band Biquad EQ (Low Shelf 120 Hz · Peaking 1200 Hz · High Shelf 6000 Hz)
//!   4. Haas Mono-to-Stereo Widener (0..20 ms delay line)
//!   5. Swap L/R · L/R Pan Balance · Mid/Side Stereo Width (0%..200%)
//!   6. Stereo-linked 3:1 Voice Compressor (threshold -18 dBFS, +3 dB makeup)
//!   7. Smooth ramped dB Gain Booster (-12..+30 dB) + Soft Limiter or Hard Clip Overdrive

use core::f32::consts::PI;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::config::{LeetcordConfig, GATE_OFF_DB, MAX_EQ_DB, MAX_HAAS_MS, MIN_EQ_DB};

const SAMPLE_RATE: f32 = 48_000.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HotDspConfig {
    pub stereo_width: u16,
    pub balance: i16,
    pub haas_ms: u8,
    pub eq_bass_db: i8,
    pub eq_mid_db: i8,
    pub eq_treble_db: i8,
    pub gate_db: i16,
    pub swap_lr: bool,
    pub hpf_enabled: bool,
    pub compressor: bool,
    pub hard_clip: bool,
}

static HOT_DSP: AtomicU64 = AtomicU64::new(0);

impl HotDspConfig {
    pub fn pack(cfg: &LeetcordConfig) -> u64 {
        let w = (cfg.stereo_width.min(200) as u64) & 0x1FF;
        let bal = ((cfg.stereo_balance.clamp(-100, 100) + 100) as u64) & 0x1FF;
        let haas = (cfg.stereo_haas_ms.min(MAX_HAAS_MS) as u64) & 0x1F;
        let bass = ((cfg.stereo_eq_bass_db.clamp(MIN_EQ_DB, MAX_EQ_DB) + 12) as u64) & 0x1F;
        let mid = ((cfg.stereo_eq_mid_db.clamp(MIN_EQ_DB, MAX_EQ_DB) + 12) as u64) & 0x1F;
        let treb = ((cfg.stereo_eq_treble_db.clamp(MIN_EQ_DB, MAX_EQ_DB) + 12) as u64) & 0x1F;
        let gate = ((cfg.stereo_gate_db.clamp(GATE_OFF_DB, -15) - GATE_OFF_DB) as u64) & 0x7F;

        let mut bits = w
            | (bal << 9)
            | (haas << 18)
            | (bass << 23)
            | (mid << 28)
            | (treb << 33)
            | (gate << 38);
        if cfg.stereo_swap_lr {
            bits |= 1 << 45;
        }
        if cfg.stereo_hpf {
            bits |= 1 << 46;
        }
        if cfg.stereo_compressor {
            bits |= 1 << 47;
        }
        if cfg.stereo_hard_clip {
            bits |= 1 << 48;
        }
        bits
    }

    pub fn store_from(cfg: &LeetcordConfig) {
        HOT_DSP.store(Self::pack(cfg), Ordering::Release);
    }

    #[inline]
    pub fn load() -> Self {
        let bits = HOT_DSP.load(Ordering::Relaxed);
        if bits == 0 {
            return Self::default_passthrough();
        }
        Self::unpack(bits)
    }

    #[inline]
    pub fn unpack(bits: u64) -> Self {
        Self {
            stereo_width: (bits & 0x1FF) as u16,
            balance: (((bits >> 9) & 0x1FF) as i16) - 100,
            haas_ms: ((bits >> 18) & 0x1F) as u8,
            eq_bass_db: (((bits >> 23) & 0x1F) as i8) - 12,
            eq_mid_db: (((bits >> 28) & 0x1F) as i8) - 12,
            eq_treble_db: (((bits >> 33) & 0x1F) as i8) - 12,
            gate_db: (((bits >> 38) & 0x7F) as i16) + GATE_OFF_DB,
            swap_lr: (bits & (1 << 45)) != 0,
            hpf_enabled: (bits & (1 << 46)) != 0,
            compressor: (bits & (1 << 47)) != 0,
            hard_clip: (bits & (1 << 48)) != 0,
        }
    }

    #[inline]
    pub const fn default_passthrough() -> Self {
        Self {
            stereo_width: 100,
            balance: 0,
            haas_ms: 0,
            eq_bass_db: 0,
            eq_mid_db: 0,
            eq_treble_db: 0,
            gate_db: GATE_OFF_DB,
            swap_lr: false,
            hpf_enabled: false,
            compressor: false,
            hard_clip: false,
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.stereo_width != 100
            || self.balance != 0
            || self.haas_ms > 0
            || self.eq_bass_db != 0
            || self.eq_mid_db != 0
            || self.eq_treble_db != 0
            || self.gate_db > GATE_OFF_DB
            || self.swap_lr
            || self.hpf_enabled
            || self.compressor
            || self.hard_clip
    }
}

#[derive(Clone, Copy)]
struct BiquadCoeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl BiquadCoeffs {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    fn highpass(freq_hz: f32, q: f32) -> Self {
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn low_shelf(freq_hz: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 * 0.5 * ((a + 1.0 / a) * (1.0 / 0.9 - 1.0) + 2.0).max(0.0).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn peaking(freq_hz: f32, q: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn high_shelf(freq_hz: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 * 0.5 * ((a + 1.0 / a) * (1.0 / 0.9 - 1.0) + 2.0).max(0.0).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

#[derive(Clone, Copy)]
struct StereoBiquad {
    c: BiquadCoeffs,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl StereoBiquad {
    const fn new() -> Self {
        Self {
            c: BiquadCoeffs::identity(),
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let yl = self.c.b0 * l + self.z1_l;
        self.z1_l = self.c.b1 * l - self.c.a1 * yl + self.z2_l;
        self.z2_l = self.c.b2 * l - self.c.a2 * yl;

        let yr = self.c.b0 * r + self.z1_r;
        self.z1_r = self.c.b1 * r - self.c.a1 * yr + self.z2_r;
        self.z2_r = self.c.b2 * r - self.c.a2 * yr;

        (yl, yr)
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }
}

pub struct DspState {
    hpf: StereoBiquad,
    eq_low: StereoBiquad,
    eq_mid: StereoBiquad,
    eq_high: StereoBiquad,
    hpf_initialized: bool,
    last_bass: i8,
    last_mid: i8,
    last_treble: i8,
    gate_gain: f32,
    gate_hold_samples: u32,
    comp_env: f32,
    haas_buf: [f32; 1024],
    haas_pos: usize,
}

pub struct FrameProcessResult {
    pub clipped: bool,
    pub gate_closed: bool,
}

impl DspState {
    pub const fn new() -> Self {
        Self {
            hpf: StereoBiquad::new(),
            eq_low: StereoBiquad::new(),
            eq_mid: StereoBiquad::new(),
            eq_high: StereoBiquad::new(),
            hpf_initialized: false,
            last_bass: 0,
            last_mid: 0,
            last_treble: 0,
            gate_gain: 1.0,
            gate_hold_samples: 0,
            comp_env: 0.0,
            haas_buf: [0.0; 1024],
            haas_pos: 0,
        }
    }

    fn sync_filters(&mut self, dsp: &HotDspConfig) {
        if dsp.hpf_enabled && !self.hpf_initialized {
            self.hpf.c = BiquadCoeffs::highpass(80.0, 0.7071);
            self.hpf.reset();
            self.hpf_initialized = true;
        }
        if dsp.eq_bass_db != self.last_bass {
            self.eq_low.c = BiquadCoeffs::low_shelf(120.0, dsp.eq_bass_db as f32);
            if dsp.eq_bass_db == 0 {
                self.eq_low.reset();
            }
            self.last_bass = dsp.eq_bass_db;
        }
        if dsp.eq_mid_db != self.last_mid {
            self.eq_mid.c = BiquadCoeffs::peaking(1200.0, 1.0, dsp.eq_mid_db as f32);
            if dsp.eq_mid_db == 0 {
                self.eq_mid.reset();
            }
            self.last_mid = dsp.eq_mid_db;
        }
        if dsp.eq_treble_db != self.last_treble {
            self.eq_high.c = BiquadCoeffs::high_shelf(6000.0, dsp.eq_treble_db as f32);
            if dsp.eq_treble_db == 0 {
                self.eq_high.reset();
            }
            self.last_treble = dsp.eq_treble_db;
        }
    }

    pub fn process_frame(
        &mut self,
        src: &[f32],
        dst: &mut [f32],
        frames: usize,
        dsp: &HotDspConfig,
        prev_gain: f32,
        target_gain: f32,
    ) -> FrameProcessResult {
        self.sync_filters(dsp);

        let use_hpf = dsp.hpf_enabled;
        let use_bass = dsp.eq_bass_db != 0;
        let use_mid = dsp.eq_mid_db != 0;
        let use_treble = dsp.eq_treble_db != 0;
        let use_gate = dsp.gate_db > GATE_OFF_DB;
        let gate_thresh = if use_gate {
            10.0f32.powf((dsp.gate_db as f32) / 20.0)
        } else {
            0.0
        };
        let gate_close_thresh = gate_thresh * 0.72;
        let haas_delay = (dsp.haas_ms as usize * 48).min(960);

        let width_scale = (dsp.stereo_width as f32) / 100.0;
        let use_width = dsp.stereo_width != 100;
        let (bal_l, bal_r) = if dsp.balance < 0 {
            (1.0f32, 1.0 + (dsp.balance as f32) / 100.0)
        } else if dsp.balance > 0 {
            (1.0 - (dsp.balance as f32) / 100.0, 1.0f32)
        } else {
            (1.0f32, 1.0f32)
        };
        let use_bal = dsp.balance != 0;

        let ramping = (target_gain - prev_gain).abs() > 1e-4;
        let gain_step = if ramping {
            (target_gain - prev_gain) / (frames.max(1) as f32)
        } else {
            0.0
        };
        let mut g = if ramping { prev_gain } else { target_gain };

        const GATE_ATTACK: f32 = 0.007;
        const GATE_RELEASE: f32 = 0.00018;
        const GATE_HOLD_SAMPLES: u32 = 3840;
        const COMP_THRESH: f32 = 0.1259;
        const COMP_ATTACK: f32 = 0.0042;
        const COMP_RELEASE: f32 = 0.00026;
        const COMP_MAKEUP: f32 = 1.4125;

        let mut clipped = false;
        let mut gate_closed_samples = 0usize;

        for i in 0..frames {
            let mut l = src[i * 2];
            let mut r = src[i * 2 + 1];

            if use_hpf {
                (l, r) = self.hpf.process(l, r);
            }
            if use_gate {
                let amp = l.abs().max(r.abs());
                if amp >= gate_thresh {
                    self.gate_hold_samples = GATE_HOLD_SAMPLES;
                    self.gate_gain += (1.0 - self.gate_gain) * GATE_ATTACK;
                } else if self.gate_hold_samples > 0 {
                    if amp >= gate_close_thresh {
                        self.gate_hold_samples = GATE_HOLD_SAMPLES;
                    } else {
                        self.gate_hold_samples -= 1;
                    }
                    self.gate_gain += (1.0 - self.gate_gain) * GATE_ATTACK;
                } else {
                    self.gate_gain *= 1.0 - GATE_RELEASE;
                    if self.gate_gain < 1e-4 {
                        self.gate_gain = 0.0;
                    }
                }
                l *= self.gate_gain;
                r *= self.gate_gain;
                if self.gate_gain < 0.05 {
                    gate_closed_samples += 1;
                }
            } else {
                self.gate_gain = 1.0;
            }
            if use_bass {
                (l, r) = self.eq_low.process(l, r);
            }
            if use_mid {
                (l, r) = self.eq_mid.process(l, r);
            }
            if use_treble {
                (l, r) = self.eq_high.process(l, r);
            }
            if haas_delay > 0 {
                self.haas_buf[self.haas_pos] = r;
                let read_pos = (self.haas_pos + 1024 - haas_delay) & 1023;
                let delayed_r = self.haas_buf[read_pos];
                self.haas_pos = (self.haas_pos + 1) & 1023;
                r = delayed_r * 0.85 + r * 0.15;
            }
            if dsp.swap_lr {
                core::mem::swap(&mut l, &mut r);
            }
            if use_width {
                let mid = 0.5 * (l + r);
                let side = 0.5 * (l - r) * width_scale;
                l = mid + side;
                r = mid - side;
            }
            if use_bal {
                l *= bal_l;
                r *= bal_r;
            }
            if dsp.compressor {
                let peak = l.abs().max(r.abs());
                let coeff = if peak > self.comp_env {
                    COMP_ATTACK
                } else {
                    COMP_RELEASE
                };
                self.comp_env += (peak - self.comp_env) * coeff;
                let comp_gain = if self.comp_env > COMP_THRESH {
                    (COMP_THRESH / self.comp_env).powf(0.6667) * COMP_MAKEUP
                } else {
                    COMP_MAKEUP
                };
                l *= comp_gain;
                r *= comp_gain;
            }

            g += gain_step;
            l *= g;
            r *= g;

            if dsp.hard_clip {
                if l.abs() > 1.0 {
                    l = l.clamp(-1.0, 1.0);
                    clipped = true;
                }
                if r.abs() > 1.0 {
                    r = r.clamp(-1.0, 1.0);
                    clipped = true;
                }
            } else {
                let (sl, cl) = soft_limit(l);
                let (sr, cr) = soft_limit(r);
                l = sl;
                r = sr;
                if cl || cr {
                    clipped = true;
                }
            }

            dst[i * 2] = l;
            dst[i * 2 + 1] = r;
        }

        FrameProcessResult {
            clipped,
            gate_closed: use_gate && gate_closed_samples > frames / 2,
        }
    }
}

#[inline]
pub fn soft_limit(v: f32) -> (f32, bool) {
    let a = v.abs();
    if a <= 0.985 {
        (v, false)
    } else {
        (
            v.signum() * (0.985 + 0.015 * ((a - 0.985) / 0.015).tanh()),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_dsp_pack_unpack_round_trip() {
        let mut cfg = LeetcordConfig::default();
        cfg.stereo_width = 165;
        cfg.stereo_balance = -40;
        cfg.stereo_haas_ms = 12;
        cfg.stereo_eq_bass_db = 7;
        cfg.stereo_eq_mid_db = -5;
        cfg.stereo_eq_treble_db = 9;
        cfg.stereo_gate_db = -34;
        cfg.stereo_swap_lr = true;
        cfg.stereo_hpf = true;
        cfg.stereo_compressor = true;
        cfg.stereo_hard_clip = true;

        let u = HotDspConfig::unpack(HotDspConfig::pack(&cfg));
        assert_eq!(u.stereo_width, 165);
        assert_eq!(u.balance, -40);
        assert_eq!(u.haas_ms, 12);
        assert_eq!(u.eq_bass_db, 7);
        assert_eq!(u.eq_mid_db, -5);
        assert_eq!(u.eq_treble_db, 9);
        assert_eq!(u.gate_db, -34);
        assert!(u.swap_lr && u.hpf_enabled && u.compressor && u.hard_clip);
    }

    #[test]
    fn width_zero_collapses_to_mono_and_swap_swaps() {
        let mut state = DspState::new();
        let src = [0.6f32, -0.2, 0.4, 0.0, 0.2, 0.8, -0.5, 0.5];
        let mut dst = [0.0f32; 8];

        let mut dsp = HotDspConfig::default_passthrough();
        dsp.stereo_width = 0;
        state.process_frame(&src, &mut dst, 4, &dsp, 1.0, 1.0);
        for i in 0..4 {
            assert!((dst[i * 2] - dst[i * 2 + 1]).abs() < 1e-6);
        }

        let mut dsp_swap = HotDspConfig::default_passthrough();
        dsp_swap.swap_lr = true;
        state.process_frame(&src, &mut dst, 4, &dsp_swap, 1.0, 1.0);
        assert!((dst[0] - (-0.2)).abs() < 1e-6);
        assert!((dst[1] - 0.6).abs() < 1e-6);
    }
}
