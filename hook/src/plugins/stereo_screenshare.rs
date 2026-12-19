//! Leetcord Built-in Plugin: Stereo Screenshare Audio
//!
//! Production lock-free stereo & high-bitrate audio enhancement for Discord Project
//! Phoenix GoLive / Screenshare streams (`discord_media_core.dll`):
//!
//!   - **Strict GoLive Isolation**: Only attaches to native GoLive screenshare encoders
//!     (`Conn::set_codecs` `stereo_send == 1` -> `OpusEncoder::new` `stereo_enum == 1`),
//!     leaving Voice Mic and Voice Message encoders completely untouched.
//!   - **Live Opus Optimization**: Enforces 2ch stereo, `OPUS_APPLICATION_AUDIO`,
//!     configurable bitrate (`Native` / `128k`..`510k`), `CBR`, `CELT-only`,
//!     `OPUS_SIGNAL_MUSIC`, Fullband (`20 kHz`), `DTX=0`, `complexity=10`, `24-bit` LSB,
//!     and optional `FEC=0`, with instant mid-stream re-application.
//!   - **Zero-Allocation Lock-Free Stream DSP**: Optional soft-limited stream gain trim
//!     (`-6..+12 dB`) and Mid/Side stereo width (`50%..150%`), bypassed with zero work at
//!     neutral settings (`0 dB`, `100%`).
//!   - **Live Stereo Monitor & L/R Check Tone**: Lock-free L/R separation readout and
//!     optional 1.5s `440 Hz` (L) / `660 Hz` (R) verification tone.

#![allow(dead_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::config::LeetcordConfig;

// ============================================================================
// libopus CTL Constants & Quality Presets
// ============================================================================

pub mod opus {
    pub const OPUS_APPLICATION_AUDIO: i32 = 2049;
    pub const OPUS_SET_BITRATE: i32 = 4002;
    pub const OPUS_SET_MAX_BANDWIDTH: i32 = 4004;
    pub const OPUS_SET_VBR: i32 = 4006;
    pub const OPUS_SET_BANDWIDTH: i32 = 4008;
    pub const OPUS_SET_COMPLEXITY: i32 = 4010;
    pub const OPUS_SET_INBAND_FEC: i32 = 4012;
    pub const OPUS_SET_DTX: i32 = 4016;
    pub const OPUS_SET_FORCE_CHANNELS: i32 = 4022;
    pub const OPUS_SET_SIGNAL: i32 = 4024;
    pub const OPUS_SET_LSB_DEPTH: i32 = 4036;
    pub const OPUS_SET_FORCE_MODE: i32 = 11002;

    pub const OPUS_AUTO: usize = (-1000isize) as usize;
    pub const OPUS_BANDWIDTH_FULLBAND: usize = 1105;
    pub const OPUS_SIGNAL_MUSIC: usize = 3002;
    pub const MODE_CELT_ONLY: usize = 1002;
}

pub const BITRATE_PRESETS: [u32; 6] = [0, 128, 192, 256, 320, 510];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreensharePreset {
    Balanced,
    Studio,
    Max510k,
}

impl ScreensharePreset {
    pub const ALL: [ScreensharePreset; 3] = [
        ScreensharePreset::Balanced,
        ScreensharePreset::Studio,
        ScreensharePreset::Max510k,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Balanced => "Balanced 192k",
            Self::Studio => "Studio 320k",
            Self::Max510k => "Max 510k",
        }
    }

    pub fn apply(self, cfg: &mut LeetcordConfig) {
        match self {
            Self::Balanced => {
                cfg.ss_stereo_bitrate_kbps = 192;
                cfg.ss_stereo_cbr = false;
                cfg.ss_stereo_celt = false;
                cfg.ss_stereo_music = true;
                cfg.ss_stereo_fullband = true;
                cfg.ss_stereo_disable_dtx = true;
                cfg.ss_stereo_disable_fec = false;
            }
            Self::Studio => {
                cfg.ss_stereo_bitrate_kbps = 320;
                cfg.ss_stereo_cbr = true;
                cfg.ss_stereo_celt = true;
                cfg.ss_stereo_music = true;
                cfg.ss_stereo_fullband = true;
                cfg.ss_stereo_disable_dtx = true;
                cfg.ss_stereo_disable_fec = false;
            }
            Self::Max510k => {
                cfg.ss_stereo_bitrate_kbps = 510;
                cfg.ss_stereo_cbr = true;
                cfg.ss_stereo_celt = true;
                cfg.ss_stereo_music = true;
                cfg.ss_stereo_fullband = true;
                cfg.ss_stereo_disable_dtx = true;
                cfg.ss_stereo_disable_fec = true;
            }
        }
    }

    pub fn matches(self, cfg: &LeetcordConfig) -> bool {
        match self {
            Self::Balanced => {
                cfg.ss_stereo_bitrate_kbps == 192
                    && !cfg.ss_stereo_cbr
                    && !cfg.ss_stereo_celt
                    && cfg.ss_stereo_music
                    && cfg.ss_stereo_fullband
                    && cfg.ss_stereo_disable_dtx
                    && !cfg.ss_stereo_disable_fec
            }
            Self::Studio => {
                cfg.ss_stereo_bitrate_kbps == 320
                    && cfg.ss_stereo_cbr
                    && cfg.ss_stereo_celt
                    && cfg.ss_stereo_music
                    && cfg.ss_stereo_fullband
                    && cfg.ss_stereo_disable_dtx
                    && !cfg.ss_stereo_disable_fec
            }
            Self::Max510k => {
                cfg.ss_stereo_bitrate_kbps == 510
                    && cfg.ss_stereo_cbr
                    && cfg.ss_stereo_celt
                    && cfg.ss_stereo_music
                    && cfg.ss_stereo_fullband
                    && cfg.ss_stereo_disable_dtx
                    && cfg.ss_stereo_disable_fec
            }
        }
    }
}

// ============================================================================
// Lock-Free Hot Config Snapshot (100% Audio-Thread Safe)
// ============================================================================

static HOT_FLAGS: AtomicU64 = AtomicU64::new(0);
static GAIN_MULT_BITS: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static WIDTH_MULT_BITS: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static CONFIG_GEN: AtomicU64 = AtomicU64::new(1);
static LAST_APPLIED_GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub struct HotScreenshareCfg {
    pub enabled: bool,
    pub bitrate_kbps: u32,
    pub cbr: bool,
    pub celt: bool,
    pub music: bool,
    pub fullband: bool,
    pub disable_dtx: bool,
    pub disable_fec: bool,
    pub gain_mult: f32,
    pub width_mult: f32,
}

impl HotScreenshareCfg {
    pub fn store_from(cfg: &LeetcordConfig) {
        let mut bits: u64 = 0;
        if cfg.ss_stereo_enabled { bits |= 1 << 0; }
        if cfg.ss_stereo_cbr { bits |= 1 << 1; }
        if cfg.ss_stereo_celt { bits |= 1 << 2; }
        if cfg.ss_stereo_music { bits |= 1 << 3; }
        if cfg.ss_stereo_fullband { bits |= 1 << 4; }
        if cfg.ss_stereo_disable_dtx { bits |= 1 << 5; }
        if cfg.ss_stereo_disable_fec { bits |= 1 << 6; }
        let br = if cfg.ss_stereo_bitrate_kbps == 0 {
            0
        } else {
            cfg.ss_stereo_bitrate_kbps.clamp(64, 510)
        };
        bits |= (br as u64) << 16;

        let db = cfg.ss_stereo_gain_db.clamp(-6, 12) as f32;
        let gain_mult = if db == 0.0 { 1.0 } else { 10.0f32.powf(db / 20.0) };
        let width_mult = (cfg.ss_stereo_width.clamp(50, 150) as f32) / 100.0;

        GAIN_MULT_BITS.store(gain_mult.to_bits(), Ordering::Release);
        WIDTH_MULT_BITS.store(width_mult.to_bits(), Ordering::Release);
        HOT_FLAGS.store(bits, Ordering::Release);
        CONFIG_GEN.fetch_add(1, Ordering::AcqRel);
    }

    #[inline]
    pub fn load() -> Self {
        let bits = HOT_FLAGS.load(Ordering::Acquire);
        let enabled = (bits & (1 << 0)) != 0 && !crate::is_critical_update_locked();
        Self {
            enabled,
            cbr: (bits & (1 << 1)) != 0,
            celt: (bits & (1 << 2)) != 0,
            music: (bits & (1 << 3)) != 0,
            fullband: (bits & (1 << 4)) != 0,
            disable_dtx: (bits & (1 << 5)) != 0,
            disable_fec: (bits & (1 << 6)) != 0,
            bitrate_kbps: ((bits >> 16) & 0x3FF) as u32,
            gain_mult: f32::from_bits(GAIN_MULT_BITS.load(Ordering::Relaxed)),
            width_mult: f32::from_bits(WIDTH_MULT_BITS.load(Ordering::Relaxed)),
        }
    }
}

pub fn sync_config(cfg: &LeetcordConfig) {
    HotScreenshareCfg::store_from(cfg);
}

// ============================================================================
// Tracked GoLive Encoder State (Zero Mutexes on Hot Path)
// ============================================================================

const MAX_TRACKED_SS: usize = 8;
static ACTIVE_SS_ENCODER: AtomicUsize = AtomicUsize::new(0);
static TRACKED_SS_ENCODERS: [AtomicUsize; MAX_TRACKED_SS] = {
    const Z: AtomicUsize = AtomicUsize::new(0);
    [Z; MAX_TRACKED_SS]
};
static TRACKED_SS_CURSOR: AtomicUsize = AtomicUsize::new(0);

static LAST_FRAME_SIZE: AtomicU32 = AtomicU32::new(960);
static LAST_FRAME_BYTES: AtomicU32 = AtomicU32::new(0);
static LAST_ENCODE_TICK: AtomicU64 = AtomicU64::new(0);
static LAST_TRUE_STEREO: AtomicBool = AtomicBool::new(false);

// Optional 1.5s L(440Hz)/R(660Hz) verification tone (72_000 frames @ 48 kHz)
static TEST_TONE_SAMPLES_LEFT: AtomicU32 = AtomicU32::new(0);
static TEST_TONE_PHASE: AtomicU32 = AtomicU32::new(0);

#[inline]
fn track_encoder(st: *mut c_void) {
    let addr = st as usize;
    if addr == 0 {
        return;
    }
    ACTIVE_SS_ENCODER.store(addr, Ordering::Release);
    for slot in &TRACKED_SS_ENCODERS {
        if slot.load(Ordering::Acquire) == addr {
            return;
        }
    }
    let idx = TRACKED_SS_CURSOR.fetch_add(1, Ordering::Relaxed) % MAX_TRACKED_SS;
    TRACKED_SS_ENCODERS[idx].store(addr, Ordering::Release);
}

#[inline]
pub fn is_tracked_encoder(st: *mut c_void) -> bool {
    let addr = st as usize;
    if addr == 0 {
        return false;
    }
    // Single-load fast path covers 99.9% of calls while streaming
    if ACTIVE_SS_ENCODER.load(Ordering::Acquire) == addr {
        return true;
    }
    TRACKED_SS_ENCODERS
        .iter()
        .any(|s| s.load(Ordering::Acquire) == addr)
}

/// Arms a 1.5-second 440 Hz (Left) / 660 Hz (Right) stereo check tone into the active stream.
pub fn trigger_stereo_test_tone() {
    TEST_TONE_PHASE.store(0, Ordering::Release);
    TEST_TONE_SAMPLES_LEFT.store(72_000, Ordering::Release);
}

// ============================================================================
// Callbacks Invoked From `stereo.rs` MediaCore Hooks
// ============================================================================

pub type FnOpusEncoderCtl =
    unsafe extern "C" fn(st: *mut c_void, request: i32, arg1: usize, arg2: usize) -> i32;

/// Ensures `OPUS_APPLICATION_AUDIO` and `2ch` when Phoenix creates a GoLive screenshare encoder.
#[inline]
pub fn on_before_golive_create(fs: i32, channels: i32, application: i32) -> (i32, i32) {
    let hot = HotScreenshareCfg::load();
    if hot.enabled && fs == 48_000 {
        (2, opus::OPUS_APPLICATION_AUDIO)
    } else {
        (channels, application)
    }
}

pub unsafe fn on_after_golive_create(st: *mut c_void, fs: i32, ctl_addr: usize) {
    if st.is_null() || fs != 48_000 {
        return;
    }
    track_encoder(st);
    let hot = HotScreenshareCfg::load();
    if hot.enabled && ctl_addr != 0 {
        let ctl: FnOpusEncoderCtl = std::mem::transmute(ctl_addr);
        LAST_APPLIED_GEN.store(CONFIG_GEN.load(Ordering::Acquire), Ordering::Release);
        let applied = apply_ctls(ctl, st, &hot);
        crate::log_line(&format!(
            "[stereo_screenshare] GoLive encoder st={st:?} (48kHz/2ch) -> {applied}"
        ));
    }
}

unsafe fn apply_ctls(
    ctl: FnOpusEncoderCtl,
    st: *mut c_void,
    hot: &HotScreenshareCfg,
) -> String {
    let force_ch = if hot.enabled { 2 } else { opus::OPUS_AUTO };
    let r_ch = ctl(st, opus::OPUS_SET_FORCE_CHANNELS, force_ch, 0);

    let br_bps = if hot.enabled && hot.bitrate_kbps > 0 {
        (hot.bitrate_kbps.clamp(64, 510) as usize) * 1000
    } else {
        128_000
    };
    let r_br = ctl(st, opus::OPUS_SET_BITRATE, br_bps, 0);

    let vbr = if hot.enabled && hot.cbr { 0 } else { 1 };
    let r_vbr = ctl(st, opus::OPUS_SET_VBR, vbr, 0);

    let mode = if hot.enabled && hot.celt {
        opus::MODE_CELT_ONLY
    } else {
        opus::OPUS_AUTO
    };
    let r_mode = ctl(st, opus::OPUS_SET_FORCE_MODE, mode, 0);

    let sig = if hot.enabled && hot.music {
        opus::OPUS_SIGNAL_MUSIC
    } else {
        opus::OPUS_AUTO
    };
    let r_sig = ctl(st, opus::OPUS_SET_SIGNAL, sig, 0);

    let bw = if hot.enabled && hot.fullband {
        opus::OPUS_BANDWIDTH_FULLBAND
    } else {
        opus::OPUS_AUTO
    };
    let r_bw1 = ctl(st, opus::OPUS_SET_MAX_BANDWIDTH, bw, 0);
    let r_bw2 = ctl(st, opus::OPUS_SET_BANDWIDTH, bw, 0);

    let dtx = if hot.enabled && hot.disable_dtx { 0 } else { 1 };
    let r_dtx = ctl(st, opus::OPUS_SET_DTX, dtx, 0);

    let fec = if hot.enabled && hot.disable_fec { 0 } else { 1 };
    let r_fec = ctl(st, opus::OPUS_SET_INBAND_FEC, fec, 0);

    let _ = ctl(st, opus::OPUS_SET_COMPLEXITY, 10, 0);
    let _ = ctl(st, opus::OPUS_SET_LSB_DEPTH, 24, 0);

    format!(
        "ch={}({r_ch}) br={}k({r_br}) cbr={}({r_vbr}) celt={}({r_mode}) music={}({r_sig}) fb={}({r_bw1},{r_bw2}) dtx={dtx}({r_dtx}) fec={fec}({r_fec})",
        if hot.enabled { "2" } else { "auto" },
        br_bps / 1000,
        if vbr == 0 { 1 } else { 0 },
        if mode == opus::MODE_CELT_ONLY { 1 } else { 0 },
        if sig == opus::OPUS_SIGNAL_MUSIC { 1 } else { 0 },
        if bw == opus::OPUS_BANDWIDTH_FULLBAND { 1 } else { 0 },
    )
}

/// Blocks Discord runtime downgrades of stereo/bitrate/mode CTLs on GoLive encoders.
#[inline]
pub fn filter_opus_ctl(st: *mut c_void, request: i32, arg1: usize) -> Option<usize> {
    if !is_tracked_encoder(st) {
        return None;
    }
    let hot = HotScreenshareCfg::load();
    if !hot.enabled {
        return None;
    }
    match request {
        opus::OPUS_SET_BITRATE if hot.bitrate_kbps > 0 => {
            Some((hot.bitrate_kbps.clamp(64, 510) as usize) * 1000)
        }
        opus::OPUS_SET_FORCE_CHANNELS => Some(2),
        opus::OPUS_SET_VBR if hot.cbr => Some(0),
        opus::OPUS_SET_FORCE_MODE if hot.celt => Some(opus::MODE_CELT_ONLY),
        opus::OPUS_SET_SIGNAL if hot.music => Some(opus::OPUS_SIGNAL_MUSIC),
        opus::OPUS_SET_MAX_BANDWIDTH | opus::OPUS_SET_BANDWIDTH if hot.fullband => {
            Some(opus::OPUS_BANDWIDTH_FULLBAND)
        }
        opus::OPUS_SET_DTX if hot.disable_dtx => Some(0),
        opus::OPUS_SET_INBAND_FEC if hot.disable_fec => Some(0),
        opus::OPUS_SET_COMPLEXITY => Some(10),
        opus::OPUS_SET_LSB_DEPTH => Some(24),
        _ => {
            let _ = arg1;
            None
        }
    }
}

/// Smooth soft-limiter above `0.92` to prevent harsh digital clipping when stream gain is boosted.
#[inline]
fn soft_limit(x: f32) -> f32 {
    const THRESH: f32 = 0.92;
    let ax = x.abs();
    if ax <= THRESH {
        x
    } else {
        let over = ax - THRESH;
        let head = 1.0 - THRESH;
        let shaped = THRESH + head * (over / (over + head));
        if x < 0.0 { -shaped } else { shaped }
    }
}

/// Processes GoLive PCM frames lock-free: mid-stream CTL sync, optional Gain/Width DSP,
/// optional L/R check tone, and true-stereo telemetry.
pub unsafe fn on_opus_encode_float(
    st: *mut c_void,
    pcm: *const f32,
    frame_size: i32,
    ctl_addr: usize,
    scratch_buf: &mut [f32; 5760],
) -> Option<*const f32> {
    if !is_tracked_encoder(st) || pcm.is_null() || frame_size <= 0 || frame_size > 2880 {
        return None;
    }

    let hot = HotScreenshareCfg::load();
    if ctl_addr != 0 {
        let gen = CONFIG_GEN.load(Ordering::Acquire);
        if gen != LAST_APPLIED_GEN.load(Ordering::Relaxed) {
            LAST_APPLIED_GEN.store(gen, Ordering::Release);
            let ctl: FnOpusEncoderCtl = std::mem::transmute(ctl_addr);
            let applied = apply_ctls(ctl, st, &hot);
            crate::log_line(&format!("[stereo_screenshare] Live update: {applied}"));
        }
    }

    let frames = frame_size as usize;
    let sample_count = frames * 2;
    let src = std::slice::from_raw_parts(pcm, sample_count);

    let tone_rem = TEST_TONE_SAMPLES_LEFT.load(Ordering::Acquire);
    let need_dsp = hot.enabled
        && ((hot.gain_mult - 1.0).abs() > 1e-4 || (hot.width_mult - 1.0).abs() > 1e-4);

    let (active_slice, replaced): (&[f32], bool) = if tone_rem > 0 {
        let take = tone_rem.min(frames as u32);
        TEST_TONE_SAMPLES_LEFT.store(tone_rem - take, Ordering::Release);
        let mut phase = TEST_TONE_PHASE.load(Ordering::Relaxed);
        let amp = 0.125f32; // -18 dBFS
        for i in 0..frames {
            if (i as u32) < take {
                let t = (phase as f32) / 48_000.0;
                scratch_buf[i * 2] = (t * 440.0 * std::f32::consts::TAU).sin() * amp;
                scratch_buf[i * 2 + 1] = (t * 660.0 * std::f32::consts::TAU).sin() * amp;
                phase = phase.wrapping_add(1);
            } else {
                scratch_buf[i * 2] = src[i * 2];
                scratch_buf[i * 2 + 1] = src[i * 2 + 1];
            }
        }
        TEST_TONE_PHASE.store(phase, Ordering::Relaxed);
        (&scratch_buf[..sample_count], true)
    } else if need_dsp {
        let g = hot.gain_mult;
        let w = hot.width_mult;
        for i in 0..frames {
            let l0 = src[i * 2];
            let r0 = src[i * 2 + 1];
            let mid = 0.5 * (l0 + r0);
            let side = 0.5 * (l0 - r0) * w;
            scratch_buf[i * 2] = soft_limit((mid + side) * g);
            scratch_buf[i * 2 + 1] = soft_limit((mid - side) * g);
        }
        (&scratch_buf[..sample_count], true)
    } else {
        (src, false)
    };

    // Fast stereo separation check (sample stride 4 keeps CPU negligible)
    let mut peak = 0.0f32;
    let mut diff = 0.0f32;
    let mut i = 0usize;
    while i < frames {
        let l = active_slice[i * 2];
        let r = active_slice[i * 2 + 1];
        peak = peak.max(l.abs()).max(r.abs());
        diff = diff.max((l - r).abs());
        i += 4;
    }
    LAST_FRAME_SIZE.store(frame_size as u32, Ordering::Relaxed);
    if peak > 2e-4 {
        LAST_TRUE_STEREO.store(diff > 1e-4 || diff > peak * 0.02, Ordering::Relaxed);
    }

    if replaced {
        Some(scratch_buf.as_ptr())
    } else {
        None
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
}

#[inline]
pub fn on_opus_encode_done(st: *mut c_void, nbytes: i32) {
    if nbytes > 0 && is_tracked_encoder(st) {
        LAST_FRAME_BYTES.store(nbytes as u32, Ordering::Relaxed);
        #[cfg(windows)]
        LAST_ENCODE_TICK.store(unsafe { GetTickCount64() }, Ordering::Release);
    }
}

// ============================================================================
// Live Status Snapshot for UI
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct ScreenshareStats {
    pub stream_active: bool,
    pub true_stereo: bool,
    pub est_kbps: u32,
    pub tone_active: bool,
}

pub fn stats_snapshot() -> ScreenshareStats {
    #[cfg(windows)]
    let now = unsafe { GetTickCount64() };
    #[cfg(not(windows))]
    let now = 0u64;

    let last_tick = LAST_ENCODE_TICK.load(Ordering::Acquire);
    let stream_active = last_tick != 0 && now.saturating_sub(last_tick) < 1500;
    let frame_sz = LAST_FRAME_SIZE.load(Ordering::Relaxed);
    let frame_bytes = LAST_FRAME_BYTES.load(Ordering::Relaxed);
    let est_kbps = if stream_active && frame_sz > 0 {
        ((frame_bytes as u64 * 8 * 48_000) / (frame_sz as u64 * 1000)) as u32
    } else {
        0
    };

    ScreenshareStats {
        stream_active,
        true_stereo: LAST_TRUE_STEREO.load(Ordering::Relaxed),
        est_kbps,
        tone_active: TEST_TONE_SAMPLES_LEFT.load(Ordering::Relaxed) > 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_config_and_presets_round_trip() {
        let mut cfg = LeetcordConfig::default();
        ScreensharePreset::Max510k.apply(&mut cfg);
        assert!(ScreensharePreset::Max510k.matches(&cfg));
        cfg.ss_stereo_gain_db = 6;
        cfg.ss_stereo_width = 125;
        HotScreenshareCfg::store_from(&cfg);
        let hot = HotScreenshareCfg::load();
        assert!(hot.enabled);
        assert_eq!(hot.bitrate_kbps, 510);
        assert!(hot.cbr && hot.celt && hot.music && hot.fullband && hot.disable_dtx && hot.disable_fec);
        assert!((hot.gain_mult - 1.99526).abs() < 0.01);
        assert!((hot.width_mult - 1.25).abs() < 0.001);
    }

    #[test]
    fn soft_limiter_stays_linear_below_threshold_and_bounds_peaks() {
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
        assert!(soft_limit(2.5) < 1.0);
        assert!(soft_limit(-2.5) > -1.0);
    }
}
