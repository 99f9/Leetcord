//! Leetcord Built-in Plugin: Better Screenshare [DEV LAB]
//!
//! Client-side Discord Project Phoenix screenshare override & diagnostics lab.
//! Intercepts Phoenix's CBOR RPC boundary inside `discord_media_core.dll`
//! (`decode_rpc_frame`, dynamically resolved with zero hardcoded RVAs) plus
//! GoLive Opus audio bitrate control (automatically yielded whenever Stereo
//! Screenshare Audio is enabled).
//!
//! Dev Lab Methods (independently toggleable at runtime):
//!   - M1: `set_local_streams` / `set_video_quality` (resolution, fps up to 240, max video bitrate)
//!   - M2: `set_remote_video_sink_wants` (lift viewer pixel/fps/bitrate caps)
//!   - M3: `set_codecs` / `set_video_codec_denylist` (H264 / H265 / AV1 / VP8 / VP9 preference)
//!   - M4: `set_keyframe_interval` (custom keyframe interval in ms)
//!   - M5: `set_screen_capture_settings` / `stage_screen_capture_settings` (HDR capture mode, capture overrides)
//!   - M6: `set_soundshare_source` / `set_soundshare_discard_rear_channels` (custom audio source PID & loopback)
//!   - M7: GoLive `opus_encoder_ctl` audio bitrate (strictly disabled when `ss_stereo_enabled == true`)

#![allow(dead_code)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::config::{LeetcordConfig, VideoCodec};
use crate::detour;
use crate::offsets::PeView;

// ============================================================================
// Constants & Presets
// ============================================================================

pub const MIN_WIDTH: u32 = 320;
pub const MAX_WIDTH: u32 = 7680;
pub const MIN_HEIGHT: u32 = 180;
pub const MAX_HEIGHT: u32 = 4320;
pub const MIN_FPS: u32 = 15;
pub const MAX_FPS: u32 = 240;
pub const MIN_VBITRATE_KBPS: u32 = 500;
pub const MAX_VBITRATE_KBPS: u32 = 30_000;
pub const MIN_ABITRATE_KBPS: u32 = 64;
pub const MAX_ABITRATE_KBPS: u32 = 510;
pub const MAX_KEYFRAME_MS: u32 = 30_000;

pub const RES_PRESETS: [(u32, u32, &str); 4] = [
    (1280, 720, "720p"),
    (1920, 1080, "1080p"),
    (2560, 1440, "1440p"),
    (3840, 2160, "4K"),
];

pub const FPS_PRESETS: [u32; 7] = [30, 60, 90, 120, 144, 165, 240];
pub const VBITRATE_PRESETS_KBPS: [u32; 6] = [2500, 5000, 8000, 10000, 15000, 20000];
pub const ABITRATE_PRESETS_KBPS: [u32; 6] = [96, 128, 192, 256, 320, 510];
pub const KEYFRAME_PRESETS_MS: [u32; 6] = [0, 1000, 2000, 3000, 5000, 10000];

pub const METHOD_M1_STREAMS: u32 = 1 << 0;
pub const METHOD_M2_SINK_WANTS: u32 = 1 << 1;
pub const METHOD_M3_CODEC: u32 = 1 << 2;
pub const METHOD_M4_KEYFRAME: u32 = 1 << 3;
pub const METHOD_M5_CAPTURE_HDR: u32 = 1 << 4;
pub const METHOD_M6_SOUNDSHARE: u32 = 1 << 5;
pub const METHOD_M7_AUDIO_BR: u32 = 1 << 6;
pub const METHOD_ALL: u32 = METHOD_M1_STREAMS
    | METHOD_M2_SINK_WANTS
    | METHOD_M3_CODEC
    | METHOD_M4_KEYFRAME
    | METHOD_M5_CAPTURE_HDR
    | METHOD_M6_SOUNDSHARE
    | METHOD_M7_AUDIO_BR;

pub const METHOD_LIST: [(u32, &str, &str); 7] = [
    (METHOD_M1_STREAMS, "M1", "Streams/Qual"),
    (METHOD_M2_SINK_WANTS, "M2", "SinkWants"),
    (METHOD_M3_CODEC, "M3", "Codec"),
    (METHOD_M4_KEYFRAME, "M4", "Keyframe"),
    (METHOD_M5_CAPTURE_HDR, "M5", "Capture/HDR"),
    (METHOD_M6_SOUNDSHARE, "M6", "Soundshare"),
    (METHOD_M7_AUDIO_BR, "M7", "AudioBR"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BetterScreensharePreset {
    Low720p60,
    Balanced1080p60,
    High1080p60,
    Crisp1440p60,
    Smooth1080p144,
    Max1080p240,
}

impl BetterScreensharePreset {
    pub const ALL: [Self; 6] = [
        Self::Low720p60,
        Self::Balanced1080p60,
        Self::High1080p60,
        Self::Crisp1440p60,
        Self::Smooth1080p144,
        Self::Max1080p240,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Low720p60 => "720p60 · 2.5M",
            Self::Balanced1080p60 => "1080p60 · 5M",
            Self::High1080p60 => "1080p60 · 10M",
            Self::Crisp1440p60 => "1440p60 · 10M",
            Self::Smooth1080p144 => "1080p144 · 10M",
            Self::Max1080p240 => "1080p240 · 15M",
        }
    }

    pub fn params(self) -> (u32, u32, u32, u32) {
        match self {
            Self::Low720p60 => (1280, 720, 60, 2500),
            Self::Balanced1080p60 => (1920, 1080, 60, 5000),
            Self::High1080p60 => (1920, 1080, 60, 10000),
            Self::Crisp1440p60 => (2560, 1440, 60, 10000),
            Self::Smooth1080p144 => (1920, 1080, 144, 10000),
            Self::Max1080p240 => (1920, 1080, 240, 15000),
        }
    }

    pub fn apply(self, cfg: &mut LeetcordConfig) {
        let (w, h, fps, br) = self.params();
        cfg.bs_res_enabled = true;
        cfg.bs_width = w;
        cfg.bs_height = h;
        cfg.bs_fps_enabled = true;
        cfg.bs_fps = fps;
        cfg.bs_vbitrate_enabled = true;
        cfg.bs_vbitrate_kbps = br;
    }

    pub fn matches(self, cfg: &LeetcordConfig) -> bool {
        let (w, h, fps, br) = self.params();
        cfg.bs_res_enabled
            && cfg.bs_width == w
            && cfg.bs_height == h
            && cfg.bs_fps_enabled
            && cfg.bs_fps == fps
            && cfg.bs_vbitrate_enabled
            && cfg.bs_vbitrate_kbps == br
    }
}

// ============================================================================
// Lock-Free Hot Config Snapshot (Audio & RPC Thread Safe)
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct HotBetterScreenshare {
    pub enabled: bool,
    pub res_enabled: bool,
    pub width: u32,
    pub height: u32,
    pub fps_enabled: bool,
    pub fps: u32,
    pub vbitrate_enabled: bool,
    pub vbitrate_kbps: u32,
    pub abitrate_enabled: bool,
    pub abitrate_kbps: u32,
    pub ss_stereo_active: bool,
    pub keyframe_enabled: bool,
    pub keyframe_ms: u32,
    pub codec: VideoCodec,
    pub hdr_enabled: bool,
    pub audio_src_enabled: bool,
    pub audio_src_pid: u32,
    pub audio_loopback: bool,
    pub methods_mask: u32,
    pub verbose_log: bool,
}

static HOT_FLAGS: AtomicU64 = AtomicU64::new(0);
static HOT_RES_PACKED: AtomicU64 = AtomicU64::new((1920u64 << 32) | 1080u64);
static HOT_FPS_BR_PACKED: AtomicU64 = AtomicU64::new((60u64 << 32) | 10000u64);
static HOT_KF_ABR_PACKED: AtomicU64 = AtomicU64::new((2000u64 << 32) | 192u64);
static HOT_PID_MASK_PACKED: AtomicU64 = AtomicU64::new(METHOD_ALL as u64);
static AUDIO_CFG_GEN: AtomicU64 = AtomicU64::new(1);
static LAST_AUDIO_GEN: AtomicU64 = AtomicU64::new(0);

impl HotBetterScreenshare {
    pub fn store_from(cfg: &LeetcordConfig) {
        let mut flags: u64 = 0;
        if cfg.bs_enabled { flags |= 1 << 0; }
        if cfg.bs_res_enabled { flags |= 1 << 1; }
        if cfg.bs_fps_enabled { flags |= 1 << 2; }
        if cfg.bs_vbitrate_enabled { flags |= 1 << 3; }
        if cfg.bs_abitrate_enabled { flags |= 1 << 4; }
        if cfg.ss_stereo_enabled { flags |= 1 << 5; }
        if cfg.bs_keyframe_enabled { flags |= 1 << 6; }
        if cfg.bs_hdr_enabled { flags |= 1 << 7; }
        if cfg.bs_audio_src_enabled { flags |= 1 << 8; }
        if cfg.bs_audio_loopback { flags |= 1 << 9; }
        if cfg.bs_dev_verbose_log { flags |= 1 << 10; }
        flags |= ((cfg.bs_codec as u64) & 0xF) << 16;

        let w = cfg.bs_width.clamp(MIN_WIDTH, MAX_WIDTH);
        let h = cfg.bs_height.clamp(MIN_HEIGHT, MAX_HEIGHT);
        let fps = cfg.bs_fps.clamp(MIN_FPS, MAX_FPS);
        let vbr = cfg.bs_vbitrate_kbps.clamp(MIN_VBITRATE_KBPS, MAX_VBITRATE_KBPS);
        let kf = cfg.bs_keyframe_ms.min(MAX_KEYFRAME_MS);
        let abr = cfg.bs_abitrate_kbps.clamp(MIN_ABITRATE_KBPS, MAX_ABITRATE_KBPS);
        let mask = cfg.bs_dev_methods_mask & METHOD_ALL;

        HOT_RES_PACKED.store(((w as u64) << 32) | (h as u64), Ordering::Release);
        HOT_FPS_BR_PACKED.store(((fps as u64) << 32) | (vbr as u64), Ordering::Release);
        HOT_KF_ABR_PACKED.store(((kf as u64) << 32) | (abr as u64), Ordering::Release);
        HOT_PID_MASK_PACKED.store(((cfg.bs_audio_src_pid as u64) << 32) | (mask as u64), Ordering::Release);
        HOT_FLAGS.store(flags, Ordering::Release);
        AUDIO_CFG_GEN.fetch_add(1, Ordering::AcqRel);
    }

    #[inline]
    pub fn load() -> Self {
        let flags = HOT_FLAGS.load(Ordering::Acquire);
        let res = HOT_RES_PACKED.load(Ordering::Acquire);
        let fps_br = HOT_FPS_BR_PACKED.load(Ordering::Acquire);
        let kf_abr = HOT_KF_ABR_PACKED.load(Ordering::Acquire);
        let pid_mask = HOT_PID_MASK_PACKED.load(Ordering::Acquire);
        let enabled = (flags & (1 << 0)) != 0 && !crate::is_critical_update_locked();
        Self {
            enabled,
            res_enabled: (flags & (1 << 1)) != 0,
            fps_enabled: (flags & (1 << 2)) != 0,
            vbitrate_enabled: (flags & (1 << 3)) != 0,
            abitrate_enabled: (flags & (1 << 4)) != 0,
            ss_stereo_active: (flags & (1 << 5)) != 0,
            keyframe_enabled: (flags & (1 << 6)) != 0,
            hdr_enabled: (flags & (1 << 7)) != 0,
            audio_src_enabled: (flags & (1 << 8)) != 0,
            audio_loopback: (flags & (1 << 9)) != 0,
            verbose_log: (flags & (1 << 10)) != 0,
            codec: VideoCodec::from_u32(((flags >> 16) & 0xF) as u32),
            width: (res >> 32) as u32,
            height: (res & 0xFFFF_FFFF) as u32,
            fps: (fps_br >> 32) as u32,
            vbitrate_kbps: (fps_br & 0xFFFF_FFFF) as u32,
            keyframe_ms: (kf_abr >> 32) as u32,
            abitrate_kbps: (kf_abr & 0xFFFF_FFFF) as u32,
            audio_src_pid: (pid_mask >> 32) as u32,
            methods_mask: (pid_mask & 0xFFFF_FFFF) as u32,
        }
    }

    #[inline]
    pub fn audio_bitrate_override_active(&self) -> bool {
        self.enabled
            && !self.ss_stereo_active
            && self.abitrate_enabled
            && (self.methods_mask & METHOD_M7_AUDIO_BR) != 0
    }
}

pub fn sync_config(cfg: &LeetcordConfig) {
    HotBetterScreenshare::store_from(cfg);
}

// ============================================================================
// Telemetry & Dev Lab Trace Ring Buffer
// ============================================================================

static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
static HOOK_TARGET_RVA: AtomicU32 = AtomicU32::new(0);
static NATIVE_HOOKS_INSTALLED: AtomicU32 = AtomicU32::new(0);
static ORIG_DECODE_RPC_FRAME: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_CODECS: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_LOCAL_STREAMS: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_REMOTE_SINK_WANTS: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_SCREEN_CAPTURE: AtomicUsize = AtomicUsize::new(0);
static ORIG_STAGE_SCREEN_CAPTURE: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_SOUNDSHARE_SOURCE: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_KEYFRAME_INTERVAL: AtomicUsize = AtomicUsize::new(0);

static FRAMES_SEEN: AtomicU64 = AtomicU64::new(0);
static WATCHED_FRAMES: AtomicU64 = AtomicU64::new(0);
static PATCHED_FRAMES: AtomicU64 = AtomicU64::new(0);
static DECODE_ERRORS: AtomicU64 = AtomicU64::new(0);
static AUDIO_BR_APPLIED: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default)]
pub struct TelemetryState {
    pub last_op: String,
    pub last_video_summary: String,
    pub last_codec_summary: String,
    pub last_capture_summary: String,
    pub last_soundshare_summary: String,
    pub trace: VecDeque<String>,
}

static TELEMETRY: OnceLock<Mutex<TelemetryState>> = OnceLock::new();

fn telemetry_lock() -> &'static Mutex<TelemetryState> {
    TELEMETRY.get_or_init(|| Mutex::new(TelemetryState::default()))
}

fn push_trace(line: String) {
    if let Ok(mut t) = telemetry_lock().lock() {
        if t.trace.len() >= 24 {
            t.trace.pop_front();
        }
        t.trace.push_back(line);
    }
}

#[derive(Clone, Debug)]
pub struct BetterScreenshareStats {
    pub hook_active: bool,
    pub native_hooks: u32,
    pub hook_rva: u32,
    pub frames_seen: u64,
    pub watched_frames: u64,
    pub patched_frames: u64,
    pub decode_errors: u64,
    pub audio_br_applied: u64,
    pub last_op: String,
    pub last_video_summary: String,
    pub last_codec_summary: String,
    pub last_capture_summary: String,
    pub last_soundshare_summary: String,
    pub recent_trace: Vec<String>,
}

pub fn stats_snapshot() -> BetterScreenshareStats {
    let (last_op, last_vid, last_cod, last_cap, last_ss, recent_trace) =
        if let Ok(t) = telemetry_lock().lock() {
            (
                t.last_op.clone(),
                t.last_video_summary.clone(),
                t.last_codec_summary.clone(),
                t.last_capture_summary.clone(),
                t.last_soundshare_summary.clone(),
                t.trace.iter().rev().take(8).cloned().collect(),
            )
        } else {
            (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
        };
    BetterScreenshareStats {
        hook_active: HOOK_ACTIVE.load(Ordering::Acquire),
        native_hooks: NATIVE_HOOKS_INSTALLED.load(Ordering::Acquire),
        hook_rva: HOOK_TARGET_RVA.load(Ordering::Relaxed),
        frames_seen: FRAMES_SEEN.load(Ordering::Relaxed),
        watched_frames: WATCHED_FRAMES.load(Ordering::Relaxed),
        patched_frames: PATCHED_FRAMES.load(Ordering::Relaxed),
        decode_errors: DECODE_ERRORS.load(Ordering::Relaxed),
        audio_br_applied: AUDIO_BR_APPLIED.load(Ordering::Relaxed),
        last_op,
        last_video_summary: last_vid,
        last_codec_summary: last_cod,
        last_capture_summary: last_cap,
        last_soundshare_summary: last_ss,
        recent_trace,
    }
}

pub fn clear_trace() {
    if let Ok(mut t) = telemetry_lock().lock() {
        t.trace.clear();
    }
}

pub fn dump_trace_to_log() -> usize {
    let lines: Vec<String> = telemetry_lock()
        .lock()
        .map(|t| t.trace.iter().cloned().collect())
        .unwrap_or_default();
    crate::log_line(&format!(
        "[better_screenshare] === Dev Lab Trace Dump ({} entries, seen={}, watched={}, patched={}, err={}) ===",
        lines.len(),
        FRAMES_SEEN.load(Ordering::Relaxed),
        WATCHED_FRAMES.load(Ordering::Relaxed),
        PATCHED_FRAMES.load(Ordering::Relaxed),
        DECODE_ERRORS.load(Ordering::Relaxed),
    ));
    for line in &lines {
        crate::log_line(&format!("[better_screenshare]   {line}"));
    }
    lines.len()
}

// ============================================================================
// Audio Source Window Picker (Zero-Crate Win32 EnumWindows)
// ============================================================================

#[derive(Clone, Debug)]
pub struct AudioSourceEntry {
    pub pid: u32,
    pub label: String,
}

static AUDIO_SOURCES: OnceLock<Mutex<Vec<AudioSourceEntry>>> = OnceLock::new();

fn audio_sources_lock() -> &'static Mutex<Vec<AudioSourceEntry>> {
    AUDIO_SOURCES.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn cached_audio_sources() -> Vec<AudioSourceEntry> {
    let cur = audio_sources_lock()
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default();
    if cur.is_empty() {
        refresh_audio_sources()
    } else {
        cur
    }
}

#[cfg(windows)]
pub fn refresh_audio_sources() -> Vec<AudioSourceEntry> {
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(
            cb: unsafe extern "system" fn(isize, isize) -> i32,
            lparam: isize,
        ) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindowTextLengthW(hwnd: isize) -> i32;
        fn GetWindowTextW(hwnd: isize, buf: *mut u16, max_count: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn QueryFullProcessImageNameW(
            process: isize,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    struct Ctx {
        self_pid: u32,
        entries: Vec<AudioSourceEntry>,
    }

    unsafe extern "system" fn enum_cb(hwnd: isize, lparam: isize) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let tlen = GetWindowTextLengthW(hwnd);
        if tlen <= 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == ctx.self_pid {
            return 1;
        }
        if ctx.entries.iter().any(|e| e.pid == pid) {
            return 1;
        }

        let mut wbuf = [0u16; 160];
        let copied = GetWindowTextW(hwnd, wbuf.as_mut_ptr(), wbuf.len() as i32);
        if copied <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&wbuf[..copied as usize]).trim().to_string();
        if title.is_empty()
            || title == "Program Manager"
            || title == "Windows Input Experience"
            || title == "Settings"
        {
            return 1;
        }

        // Best-effort exe basename
        let mut exe_name = String::new();
        let h = OpenProcess(0x1000 /* PROCESS_QUERY_LIMITED_INFORMATION */, 0, pid);
        if h != 0 {
            let mut pbuf = [0u16; 260];
            let mut sz = pbuf.len() as u32;
            if QueryFullProcessImageNameW(h, 0, pbuf.as_mut_ptr(), &mut sz) != 0 && sz > 0 {
                let full = String::from_utf16_lossy(&pbuf[..sz as usize]);
                if let Some(base) = full.rsplit(['\\', '/']).next() {
                    exe_name = base.strip_suffix(".exe").unwrap_or(base).to_string();
                }
            }
            CloseHandle(h);
        }

        let short_title = if title.chars().count() > 26 {
            let mut s: String = title.chars().take(25).collect();
            s.push('…');
            s
        } else {
            title
        };
        let label = if !exe_name.is_empty()
            && !short_title
                .to_ascii_lowercase()
                .contains(&exe_name.to_ascii_lowercase())
        {
            format!("{exe_name} — {short_title}")
        } else {
            short_title
        };
        ctx.entries.push(AudioSourceEntry { pid, label });
        if ctx.entries.len() >= 14 {
            0
        } else {
            1
        }
    }

    let mut ctx = Ctx {
        self_pid: unsafe { GetCurrentProcessId() },
        entries: Vec::new(),
    };
    unsafe {
        EnumWindows(enum_cb, &mut ctx as *mut Ctx as isize);
    }
    if let Ok(mut lock) = audio_sources_lock().lock() {
        *lock = ctx.entries.clone();
    }
    ctx.entries
}

#[cfg(not(windows))]
pub fn refresh_audio_sources() -> Vec<AudioSourceEntry> {
    Vec::new()
}

// ============================================================================
// Zero-Dependency RFC 8949 CBOR Codec
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub enum CborVal {
    Uint(u64),
    /// Stores the raw CBOR negative argument `n`, representing `-1 - (n as i128)`.
    Neg(u64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CborVal>),
    Map(Vec<(CborVal, CborVal)>),
    Tag(u64, Box<CborVal>),
    Bool(bool),
    Null,
    Undefined,
    Simple(u8),
    F16(u16),
    F32(f32),
    F64(f64),
}

impl CborVal {
    pub fn decode(input: &[u8]) -> Result<Self, &'static str> {
        let mut pos = 0usize;
        let val = decode_item(input, &mut pos, 0)?;
        Ok(val)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128);
        encode_item(self, &mut out);
        out
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            CborVal::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            CborVal::Uint(n) => Some(*n),
            CborVal::F32(f) if *f >= 0.0 => Some(*f as u64),
            CborVal::F64(f) if *f >= 0.0 => Some(*f as u64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            CborVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn map_get(&self, key: &str) -> Option<&CborVal> {
        let CborVal::Map(entries) = self else {
            return None;
        };
        entries
            .iter()
            .find(|(k, _)| k.as_str() == Some(key))
            .map(|(_, v)| v)
    }

    pub fn map_get_mut(&mut self, key: &str) -> Option<&mut CborVal> {
        let CborVal::Map(entries) = self else {
            return None;
        };
        entries
            .iter_mut()
            .find(|(k, _)| k.as_str() == Some(key))
            .map(|(_, v)| v)
    }

    /// Updates an existing key in a CBOR map without inserting unknown keys.
    pub fn map_set_existing(&mut self, key: &str, val: CborVal) -> bool {
        if let Some(slot) = self.map_get_mut(key) {
            *slot = val;
            true
        } else {
            false
        }
    }

    /// Updates an existing key or inserts it into a CBOR map.
    pub fn map_upsert(&mut self, key: &str, val: CborVal) -> bool {
        let CborVal::Map(entries) = self else {
            return false;
        };
        if let Some((_, v)) = entries.iter_mut().find(|(k, _)| k.as_str() == Some(key)) {
            *v = val;
        } else {
            entries.push((CborVal::Text(key.to_string()), val));
        }
        true
    }

    pub fn compact_debug(&self, depth: usize) -> String {
        if depth > 4 {
            return "...".to_string();
        }
        match self {
            CborVal::Uint(n) => n.to_string(),
            CborVal::Neg(n) => format!("{}", -1i128 - (*n as i128)),
            CborVal::Bytes(b) => format!("bytes({})", b.len()),
            CborVal::Text(s) => {
                if s.len() > 40 {
                    format!("\"{}…\"", &s[..38])
                } else {
                    format!("\"{s}\"")
                }
            }
            CborVal::Bool(b) => b.to_string(),
            CborVal::Null => "null".to_string(),
            CborVal::Undefined => "undef".to_string(),
            CborVal::Simple(v) => format!("simple({v})"),
            CborVal::F16(bits) => format!("f16(0x{bits:04x})"),
            CborVal::F32(f) => format!("{f:.2}"),
            CborVal::F64(f) => format!("{f:.2}"),
            CborVal::Tag(t, inner) => format!("tag({t},{})", inner.compact_debug(depth + 1)),
            CborVal::Array(items) => {
                let mut s = String::from("[");
                for (i, it) in items.iter().take(6).enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    s.push_str(&it.compact_debug(depth + 1));
                }
                if items.len() > 6 {
                    s.push_str(&format!(",+{}", items.len() - 6));
                }
                s.push(']');
                s
            }
            CborVal::Map(entries) => {
                let mut s = String::from("{");
                for (i, (k, v)) in entries.iter().take(10).enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    s.push_str(&k.compact_debug(depth + 1));
                    s.push(':');
                    s.push_str(&v.compact_debug(depth + 1));
                }
                if entries.len() > 10 {
                    s.push_str(&format!(",+{}", entries.len() - 10));
                }
                s.push('}');
                s
            }
        }
    }
}

fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8, &'static str> {
    if *pos >= buf.len() {
        return Err("eof");
    }
    let b = buf[*pos];
    *pos += 1;
    Ok(b)
}

fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], &'static str> {
    if buf.len().saturating_sub(*pos) < n {
        return Err("eof");
    }
    let s = &buf[*pos..*pos + n];
    *pos += n;
    Ok(s)
}

fn read_arg(buf: &[u8], pos: &mut usize, ai: u8) -> Result<u64, &'static str> {
    match ai {
        0..=23 => Ok(ai as u64),
        24 => Ok(read_u8(buf, pos)? as u64),
        25 => {
            let b = read_bytes(buf, pos, 2)?;
            Ok(u16::from_be_bytes([b[0], b[1]]) as u64)
        }
        26 => {
            let b = read_bytes(buf, pos, 4)?;
            Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64)
        }
        27 => {
            let b = read_bytes(buf, pos, 8)?;
            Ok(u64::from_be_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ]))
        }
        _ => Err("bad additional info"),
    }
}

fn decode_item(buf: &[u8], pos: &mut usize, depth: usize) -> Result<CborVal, &'static str> {
    if depth > 64 {
        return Err("max depth");
    }
    let hdr = read_u8(buf, pos)?;
    let major = hdr >> 5;
    let ai = hdr & 0x1F;
    match major {
        0 => Ok(CborVal::Uint(read_arg(buf, pos, ai)?)),
        1 => Ok(CborVal::Neg(read_arg(buf, pos, ai)?)),
        2 => {
            if ai == 31 {
                let mut out = Vec::new();
                while *pos < buf.len() && buf[*pos] != 0xFF {
                    match decode_item(buf, pos, depth + 1)? {
                        CborVal::Bytes(chunk) => out.extend_from_slice(&chunk),
                        _ => return Err("bad indef bytes"),
                    }
                }
                let _ = read_u8(buf, pos)?;
                Ok(CborVal::Bytes(out))
            } else {
                let len = read_arg(buf, pos, ai)? as usize;
                Ok(CborVal::Bytes(read_bytes(buf, pos, len)?.to_vec()))
            }
        }
        3 => {
            if ai == 31 {
                let mut out = String::new();
                while *pos < buf.len() && buf[*pos] != 0xFF {
                    match decode_item(buf, pos, depth + 1)? {
                        CborVal::Text(chunk) => out.push_str(&chunk),
                        _ => return Err("bad indef text"),
                    }
                }
                let _ = read_u8(buf, pos)?;
                Ok(CborVal::Text(out))
            } else {
                let len = read_arg(buf, pos, ai)? as usize;
                let s = std::str::from_utf8(read_bytes(buf, pos, len)?)
                    .map_err(|_| "invalid utf8")?;
                Ok(CborVal::Text(s.to_string()))
            }
        }
        4 => {
            let mut items = Vec::new();
            if ai == 31 {
                while *pos < buf.len() && buf[*pos] != 0xFF {
                    items.push(decode_item(buf, pos, depth + 1)?);
                }
                let _ = read_u8(buf, pos)?;
            } else {
                let len = read_arg(buf, pos, ai)? as usize;
                if len > 4096 {
                    return Err("array too large");
                }
                items.reserve(len);
                for _ in 0..len {
                    items.push(decode_item(buf, pos, depth + 1)?);
                }
            }
            Ok(CborVal::Array(items))
        }
        5 => {
            let mut entries = Vec::new();
            if ai == 31 {
                while *pos < buf.len() && buf[*pos] != 0xFF {
                    let k = decode_item(buf, pos, depth + 1)?;
                    let v = decode_item(buf, pos, depth + 1)?;
                    entries.push((k, v));
                }
                let _ = read_u8(buf, pos)?;
            } else {
                let len = read_arg(buf, pos, ai)? as usize;
                if len > 4096 {
                    return Err("map too large");
                }
                entries.reserve(len);
                for _ in 0..len {
                    let k = decode_item(buf, pos, depth + 1)?;
                    let v = decode_item(buf, pos, depth + 1)?;
                    entries.push((k, v));
                }
            }
            Ok(CborVal::Map(entries))
        }
        6 => {
            let tag = read_arg(buf, pos, ai)?;
            let inner = decode_item(buf, pos, depth + 1)?;
            Ok(CborVal::Tag(tag, Box::new(inner)))
        }
        7 => match ai {
            0..=19 => Ok(CborVal::Simple(ai)),
            20 => Ok(CborVal::Bool(false)),
            21 => Ok(CborVal::Bool(true)),
            22 => Ok(CborVal::Null),
            23 => Ok(CborVal::Undefined),
            24 => Ok(CborVal::Simple(read_u8(buf, pos)?)),
            25 => {
                let b = read_bytes(buf, pos, 2)?;
                Ok(CborVal::F16(u16::from_be_bytes([b[0], b[1]])))
            }
            26 => {
                let b = read_bytes(buf, pos, 4)?;
                Ok(CborVal::F32(f32::from_be_bytes([b[0], b[1], b[2], b[3]])))
            }
            27 => {
                let b = read_bytes(buf, pos, 8)?;
                Ok(CborVal::F64(f64::from_be_bytes([
                    b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                ])))
            }
            _ => Err("bad simple/float"),
        },
        _ => Err("impossible major"),
    }
}

fn write_major_arg(out: &mut Vec<u8>, major: u8, val: u64) {
    let hi = major << 5;
    if val < 24 {
        out.push(hi | (val as u8));
    } else if val <= u8::MAX as u64 {
        out.push(hi | 24);
        out.push(val as u8);
    } else if val <= u16::MAX as u64 {
        out.push(hi | 25);
        out.extend_from_slice(&(val as u16).to_be_bytes());
    } else if val <= u32::MAX as u64 {
        out.push(hi | 26);
        out.extend_from_slice(&(val as u32).to_be_bytes());
    } else {
        out.push(hi | 27);
        out.extend_from_slice(&val.to_be_bytes());
    }
}

fn encode_item(val: &CborVal, out: &mut Vec<u8>) {
    match val {
        CborVal::Uint(n) => write_major_arg(out, 0, *n),
        CborVal::Neg(n) => write_major_arg(out, 1, *n),
        CborVal::Bytes(b) => {
            write_major_arg(out, 2, b.len() as u64);
            out.extend_from_slice(b);
        }
        CborVal::Text(s) => {
            write_major_arg(out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        CborVal::Array(items) => {
            write_major_arg(out, 4, items.len() as u64);
            for it in items {
                encode_item(it, out);
            }
        }
        CborVal::Map(entries) => {
            write_major_arg(out, 5, entries.len() as u64);
            for (k, v) in entries {
                encode_item(k, out);
                encode_item(v, out);
            }
        }
        CborVal::Tag(tag, inner) => {
            write_major_arg(out, 6, *tag);
            encode_item(inner, out);
        }
        CborVal::Bool(false) => out.push(0xF4),
        CborVal::Bool(true) => out.push(0xF5),
        CborVal::Null => out.push(0xF6),
        CborVal::Undefined => out.push(0xF7),
        CborVal::Simple(v) => {
            if *v < 24 {
                out.push(0xE0 | *v);
            } else {
                out.push(0xF8);
                out.push(*v);
            }
        }
        CborVal::F16(bits) => {
            out.push(0xF9);
            out.extend_from_slice(&bits.to_be_bytes());
        }
        CborVal::F32(f) => {
            out.push(0xFA);
            out.extend_from_slice(&f.to_be_bytes());
        }
        CborVal::F64(f) => {
            out.push(0xFB);
            out.extend_from_slice(&f.to_be_bytes());
        }
    }
}

// ============================================================================
// CBOR Video / Screenshare Request Rewriter (M1..M6)
// ============================================================================

const WATCHED_OP_MARKERS: [&[u8]; 14] = [
    b"set_local_streams",
    b"set_video_quality",
    b"set_remote_video_sink_wants",
    b"set_screen_capture_settings",
    b"stage_screen_capture_settings",
    b"set_codecs",
    b"set_keyframe_interval",
    b"set_soundshare_source",
    b"set_soundshare_discard_rear_channels",
    b"set_go_live_audio_device",
    b"set_video_codec_denylist",
    b"set_video_encoder_denylist",
    b"set_video_source",
    b"set_capture_overrides",
];

#[inline]
fn bytes_contain(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| w == needle)
}

#[inline]
fn has_watched_op_bytes(raw: &[u8]) -> bool {
    // Fast pre-check: all watched ops start with "set_" or "stage_"
    if !bytes_contain(raw, b"set_") && !bytes_contain(raw, b"stage_") {
        return false;
    }
    WATCHED_OP_MARKERS.iter().any(|m| bytes_contain(raw, m))
}

fn codec_matches_name(codec: VideoCodec, name: &str) -> bool {
    let up = name.trim().to_ascii_uppercase();
    match codec {
        VideoCodec::Auto => false,
        VideoCodec::H264 => up == "H264" || up == "AVC",
        VideoCodec::H265 => up == "H265" || up == "HEVC",
        VideoCodec::Av1 => up == "AV1" || up == "AV1X",
        VideoCodec::Vp8 => up == "VP8",
        VideoCodec::Vp9 => up == "VP9",
    }
}

/// Checks if a CBOR `StreamParams` entry represents a video/screenshare stream (not audio).
fn is_video_stream_param(entry: &CborVal) -> bool {
    if let Some(kind) = entry.map_get("kind").and_then(|v| v.as_str()) {
        let k = kind.to_ascii_lowercase();
        if k.contains("audio") {
            return false;
        }
        return k.contains("video") || k.contains("screen");
    }
    // Fallback heuristic: has video fields like max_pixel_count or max_framerate
    entry.map_get("max_pixel_count").is_some()
        || entry.map_get("max_framerate").is_some()
        || entry.map_get("max_resolution").is_some()
}

/// Mutates a `CborVal` in-place if it represents a watched screenshare/video RPC command.
/// Returns `(detected_op_names, was_modified, summary_notes)`.
pub fn rewrite_cbor_request(
    root: &mut CborVal,
    hot: &HotBetterScreenshare,
) -> (Vec<String>, bool, Vec<String>) {
    let mut ops = Vec::new();
    let mut modified = false;
    let mut notes = Vec::new();
    visit_cbor_node(root, hot, &mut ops, &mut modified, &mut notes, 0);
    (ops, modified, notes)
}

fn visit_cbor_node(
    node: &mut CborVal,
    hot: &HotBetterScreenshare,
    ops: &mut Vec<String>,
    modified: &mut bool,
    notes: &mut Vec<String>,
    depth: usize,
) {
    if depth > 12 {
        return;
    }

    match node {
        CborVal::Map(_) => {
            // Check adjacently-tagged enum pattern: { "op": "<op_name>", "args": <payload> }
            let op_name = node
                .map_get("op")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());

            if let Some(op) = op_name {
                if WATCHED_OP_MARKERS
                    .iter()
                    .any(|m| op.as_bytes() == *m)
                {
                    ops.push(op.clone());
                    let has_args = node.map_get("args").is_some();
                    if has_args {
                        if let Some(args) = node.map_get_mut("args") {
                            apply_op_override(&op, args, hot, modified, notes);
                        }
                    } else {
                        apply_op_override(&op, node, hot, modified, notes);
                    }
                    return;
                }
            }

            // Also handle externally-tagged pattern: { "<op_name>": <payload> }
            if let CborVal::Map(entries) = node {
                for (k, v) in entries.iter_mut() {
                    if let Some(ks) = k.as_str() {
                        if WATCHED_OP_MARKERS.iter().any(|m| ks.as_bytes() == *m) {
                            ops.push(ks.to_string());
                            apply_op_override(ks, v, hot, modified, notes);
                            continue;
                        }
                    }
                    visit_cbor_node(v, hot, ops, modified, notes, depth + 1);
                }
            }
        }
        CborVal::Array(items) => {
            for item in items.iter_mut() {
                visit_cbor_node(item, hot, ops, modified, notes, depth + 1);
            }
        }
        CborVal::Tag(_, inner) => {
            visit_cbor_node(inner, hot, ops, modified, notes, depth + 1);
        }
        _ => {}
    }
}

fn rewrite_video_fields_in_map(
    map: &mut CborVal,
    hot: &HotBetterScreenshare,
    is_sink_wants: bool,
    notes: &mut Vec<String>,
) -> bool {
    let mut changed = false;

    if hot.res_enabled {
        let pixels = (hot.width as u64) * (hot.height as u64);
        if is_sink_wants {
            if map.map_set_existing("pixel_count", CborVal::Uint(pixels)) {
                changed = true;
            }
        }
        if map.map_set_existing("max_pixel_count", CborVal::Uint(pixels)) {
            changed = true;
        }
        if map.map_set_existing("width", CborVal::Uint(hot.width as u64)) {
            changed = true;
        }
        if map.map_set_existing("height", CborVal::Uint(hot.height as u64)) {
            changed = true;
        }
        if map.map_set_existing("max_width", CborVal::Uint(hot.width as u64)) {
            changed = true;
        }
        if map.map_set_existing("max_height", CborVal::Uint(hot.height as u64)) {
            changed = true;
        }
        if let Some(res_obj) = map.map_get_mut("max_resolution") {
            let mut rchg = false;
            rchg |= res_obj.map_set_existing("width", CborVal::Uint(hot.width as u64));
            rchg |= res_obj.map_set_existing("height", CborVal::Uint(hot.height as u64));
            if let Some(CborVal::Text(t)) = res_obj.map_get_mut("type") {
                if t != "fixed" {
                    *t = "fixed".to_string();
                    rchg = true;
                }
            }
            if rchg {
                changed = true;
            }
        }
        if changed {
            notes.push(format!("res={}x{}", hot.width, hot.height));
        }
    }

    if hot.fps_enabled {
        let fps = hot.fps as u64;
        let mut fchg = false;
        fchg |= map.map_set_existing("max_framerate", CborVal::Uint(fps));
        fchg |= map.map_set_existing("max_framerate_fps", CborVal::Uint(fps));
        fchg |= map.map_set_existing("max_fps", CborVal::Uint(fps));
        fchg |= map.map_set_existing("framerate", CborVal::Uint(fps));
        fchg |= map.map_set_existing("fps", CborVal::Uint(fps));
        if fchg {
            changed = true;
            notes.push(format!("fps={fps}"));
        }
    }

    if hot.vbitrate_enabled {
        let bps = (hot.vbitrate_kbps as u64) * 1000;
        let min_bps = bps.min(500_000);
        let mut bchg = false;
        bchg |= map.map_set_existing("max_bitrate", CborVal::Uint(bps));
        bchg |= map.map_set_existing("target_bitrate", CborVal::Uint(bps));
        bchg |= map.map_set_existing("bitrate", CborVal::Uint(bps));
        if map.map_get("min_bitrate").is_some() {
            // Keep min_bitrate <= max_bitrate while preventing overly low floor
            bchg |= map.map_set_existing("min_bitrate", CborVal::Uint(min_bps));
        }
        if bchg {
            changed = true;
            notes.push(format!("vbr={}k", hot.vbitrate_kbps));
        }
    }

    changed
}

fn apply_op_override(
    op: &str,
    payload: &mut CborVal,
    hot: &HotBetterScreenshare,
    modified: &mut bool,
    notes: &mut Vec<String>,
) {
    // Always record observed telemetry regardless of enabled flag so Dev Lab shows live traffic!
    let snap = payload.compact_debug(0);
    if let Ok(mut t) = telemetry_lock().lock() {
        t.last_op = op.to_string();
        match op {
            "set_local_streams" | "set_video_quality" | "set_remote_video_sink_wants" => {
                t.last_video_summary = format!("{op}: {snap}");
            }
            "set_codecs" | "set_video_codec_denylist" | "set_video_encoder_denylist" => {
                t.last_codec_summary = format!("{op}: {snap}");
            }
            "set_screen_capture_settings" | "stage_screen_capture_settings" | "set_video_source" => {
                t.last_capture_summary = format!("{op}: {snap}");
            }
            "set_soundshare_source"
            | "set_go_live_audio_device"
            | "set_soundshare_discard_rear_channels" => {
                t.last_soundshare_summary = format!("{op}: {snap}");
            }
            _ => {}
        }
    }

    if !hot.enabled {
        return;
    }

    match op {
        // M1: Local stream parameters & video quality
        "set_local_streams" if (hot.methods_mask & METHOD_M1_STREAMS) != 0 => {
            let streams = if let Some(arr) = payload.map_get_mut("streams") {
                Some(arr)
            } else if matches!(payload, CborVal::Array(_)) {
                Some(payload)
            } else {
                None
            };
            if let Some(CborVal::Array(arr)) = streams {
                for entry in arr.iter_mut() {
                    if is_video_stream_param(entry) {
                        if rewrite_video_fields_in_map(entry, hot, false, notes) {
                            *modified = true;
                        }
                        if (hot.res_enabled || hot.fps_enabled || hot.vbitrate_enabled)
                            && entry.map_set_existing("quality", CborVal::Uint(100))
                        {
                            *modified = true;
                        }
                    }
                }
            }
        }
        "set_video_quality" if (hot.methods_mask & METHOD_M1_STREAMS) != 0 => {
            if rewrite_video_fields_in_map(payload, hot, false, notes) {
                *modified = true;
            }
            // Handle nested quality/capture/encode sub-maps if present
            if let CborVal::Map(entries) = payload {
                for (_, v) in entries.iter_mut() {
                    if matches!(v, CborVal::Map(_))
                        && rewrite_video_fields_in_map(v, hot, false, notes)
                    {
                        *modified = true;
                    }
                }
            }
        }

        // M2: Remote video sink wants (viewer caps)
        "set_remote_video_sink_wants" if (hot.methods_mask & METHOD_M2_SINK_WANTS) != 0 => {
            if rewrite_video_fields_in_map(payload, hot, true, notes) {
                *modified = true;
            }
            if let CborVal::Map(entries) = payload {
                for (_, v) in entries.iter_mut() {
                    if matches!(v, CborVal::Map(_))
                        && rewrite_video_fields_in_map(v, hot, true, notes)
                    {
                        *modified = true;
                    }
                }
            }
        }

        // M3: Video codec selection / denylist
        "set_video_codec_denylist"
            if (hot.methods_mask & METHOD_M3_CODEC) != 0 && hot.codec != VideoCodec::Auto =>
        {
            let codecs_arr = if let Some(a) = payload.map_get_mut("codecs") {
                Some(a)
            } else if matches!(payload, CborVal::Array(_)) {
                Some(payload)
            } else {
                None
            };
            if let Some(CborVal::Array(list)) = codecs_arr {
                // Deny all codecs EXCEPT the user-selected target codec
                let all = ["H264", "H265", "AV1", "VP8", "VP9"];
                list.clear();
                for name in all {
                    if !codec_matches_name(hot.codec, name) {
                        list.push(CborVal::Text(name.to_string()));
                    }
                }
                *modified = true;
                notes.push(format!("denylist!= {}", hot.codec.label()));
            }
        }
        "set_codecs"
            if (hot.methods_mask & METHOD_M3_CODEC) != 0 && hot.codec != VideoCodec::Auto =>
        {
            // Look for negotiated video codecs array (`codecs` or `video_codecs`) and promote the
            // matching codec (keeping its SFU-assigned payload_type & rtx_payload_type intact!).
            let mut promoted_name: Option<String> = None;
            let mut promoted_pt: Option<CborVal> = None;
            let mut promoted_rtx: Option<CborVal> = None;

            for list_key in ["codecs", "video_codecs"] {
                if let Some(CborVal::Array(arr)) = payload.map_get_mut(list_key) {
                    if let Some(idx) = arr.iter().position(|c| {
                        c.map_get("name")
                            .or_else(|| c.map_get("codec"))
                            .and_then(|v| v.as_str())
                            .is_some_and(|n| codec_matches_name(hot.codec, n))
                    }) {
                        let chosen = arr.remove(idx);
                        promoted_name = chosen
                            .map_get("name")
                            .or_else(|| chosen.map_get("codec"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        promoted_pt = chosen.map_get("payload_type").cloned();
                        promoted_rtx = chosen.map_get("rtx_payload_type").cloned();
                        arr.insert(0, chosen);
                        *modified = true;
                    }
                }
            }

            if let Some(ref cname) = promoted_name {
                // Also update top-level `video` / `video_codec` field if present
                if let Some(vid) = payload.map_get_mut("video") {
                    match vid {
                        CborVal::Text(s) => {
                            *s = cname.clone();
                            *modified = true;
                        }
                        CborVal::Map(_) => {
                            let _ = vid.map_set_existing("name", CborVal::Text(cname.clone()));
                            let _ = vid.map_set_existing("codec", CborVal::Text(cname.clone()));
                            if let Some(pt) = promoted_pt.clone() {
                                let _ = vid.map_set_existing("payload_type", pt);
                            }
                            if let Some(rtx) = promoted_rtx.clone() {
                                let _ = vid.map_set_existing("rtx_payload_type", rtx);
                            }
                            *modified = true;
                        }
                        _ => {}
                    }
                }
                notes.push(format!("codec={cname}"));
            }
        }

        // M4: Keyframe interval
        "set_keyframe_interval"
            if (hot.methods_mask & METHOD_M4_KEYFRAME) != 0 && hot.keyframe_enabled =>
        {
            if payload.map_set_existing("interval_ms", CborVal::Uint(hot.keyframe_ms as u64)) {
                *modified = true;
                notes.push(format!("kf={}ms", hot.keyframe_ms));
            }
        }

        // M5: Screen capture settings (HDR + optional soundshare_pid / fps)
        "set_screen_capture_settings" | "stage_screen_capture_settings"
            if (hot.methods_mask & METHOD_M5_CAPTURE_HDR) != 0 =>
        {
            let target = if let Some(s) = payload.map_get_mut("settings") {
                s
            } else {
                payload
            };
            if hot.hdr_enabled
                && target.map_set_existing("hdr_capture_mode", CborVal::Text("always".to_string()))
            {
                *modified = true;
                notes.push("hdr=always".to_string());
            }
            if hot.audio_src_enabled && hot.audio_src_pid > 0 {
                if target.map_set_existing(
                    "soundshare_pid",
                    CborVal::Uint(hot.audio_src_pid as u64),
                ) {
                    *modified = true;
                    notes.push(format!("cap_pid={}", hot.audio_src_pid));
                }
                if target.map_set_existing("use_loopback", CborVal::Bool(hot.audio_loopback)) {
                    *modified = true;
                }
            }
        }

        // M6: Soundshare source override
        "set_soundshare_source"
            if (hot.methods_mask & METHOD_M6_SOUNDSHARE) != 0
                && hot.audio_src_enabled
                && hot.audio_src_pid > 0 =>
        {
            let mut schg = false;
            schg |= payload.map_set_existing("pid", CborVal::Uint(hot.audio_src_pid as u64));
            schg |= payload.map_set_existing("loopback", CborVal::Bool(hot.audio_loopback));
            if schg {
                *modified = true;
                notes.push(format!(
                    "ss_pid={} lb={}",
                    hot.audio_src_pid, hot.audio_loopback
                ));
            }
        }

        _ => {}
    }
}

// ============================================================================
// M7: GoLive Audio Bitrate Override (Yielded When Stereo Screenshare Is ON)
// ============================================================================

pub type FnOpusEncoderCtl =
    unsafe extern "C" fn(st: *mut c_void, request: i32, arg1: usize, arg2: usize) -> i32;

const OPUS_SET_BITRATE: i32 = 4002;

/// Called right after a GoLive screenshare Opus encoder is created.
/// Does NOTHING if Stereo Screenshare Audio (`ss_stereo_enabled`) is ON.
pub unsafe fn on_after_golive_audio_create(st: *mut c_void, fs: i32, ctl_addr: usize) {
    if st.is_null() || fs != 48_000 || ctl_addr == 0 {
        return;
    }
    let hot = HotBetterScreenshare::load();
    if !hot.audio_bitrate_override_active() {
        return;
    }
    let bps = (hot.abitrate_kbps.clamp(MIN_ABITRATE_KBPS, MAX_ABITRATE_KBPS) as usize) * 1000;
    let ctl: FnOpusEncoderCtl = std::mem::transmute(ctl_addr);
    let r = ctl(st, OPUS_SET_BITRATE, bps, 0);
    LAST_AUDIO_GEN.store(AUDIO_CFG_GEN.load(Ordering::Acquire), Ordering::Release);
    AUDIO_BR_APPLIED.fetch_add(1, Ordering::Relaxed);
    crate::log_line(&format!(
        "[better_screenshare] M7 GoLive audio bitrate applied on create: {} kbps (rc={r})",
        bps / 1000
    ));
}

/// Filters `opus_encoder_ctl` on tracked GoLive encoders when Stereo Screenshare Audio is OFF.
#[inline]
pub fn filter_opus_ctl(st: *mut c_void, request: i32, _arg1: usize) -> Option<usize> {
    if request != OPUS_SET_BITRATE {
        return None;
    }
    if !crate::plugins::stereo_screenshare::is_tracked_encoder(st) {
        return None;
    }
    let hot = HotBetterScreenshare::load();
    if !hot.audio_bitrate_override_active() {
        return None;
    }
    Some((hot.abitrate_kbps.clamp(MIN_ABITRATE_KBPS, MAX_ABITRATE_KBPS) as usize) * 1000)
}

/// Live mid-stream bitrate re-apply when user changes `bs_abitrate_kbps` while streaming
/// (only active when Stereo Screenshare Audio is OFF).
pub unsafe fn maybe_sync_golive_audio_bitrate(st: *mut c_void, ctl_addr: usize) {
    if ctl_addr == 0 || !crate::plugins::stereo_screenshare::is_tracked_encoder(st) {
        return;
    }
    let hot = HotBetterScreenshare::load();
    if !hot.audio_bitrate_override_active() {
        return;
    }
    let gen = AUDIO_CFG_GEN.load(Ordering::Acquire);
    if gen == LAST_AUDIO_GEN.load(Ordering::Relaxed) {
        return;
    }
    LAST_AUDIO_GEN.store(gen, Ordering::Release);
    let bps = (hot.abitrate_kbps.clamp(MIN_ABITRATE_KBPS, MAX_ABITRATE_KBPS) as usize) * 1000;
    let ctl: FnOpusEncoderCtl = std::mem::transmute(ctl_addr);
    let r = ctl(st, OPUS_SET_BITRATE, bps, 0);
    AUDIO_BR_APPLIED.fetch_add(1, Ordering::Relaxed);
    crate::log_line(&format!(
        "[better_screenshare] M7 live GoLive audio bitrate -> {} kbps (rc={r})",
        bps / 1000
    ));
}

// ============================================================================
// Dynamic Resolver & Detour for `decode_rpc_frame` (`discord_media_core.dll`)
// ============================================================================

type FnDecodeRpcFrame =
    unsafe extern "C" fn(out_result: *mut u8, ptr: *const u8, len: usize) -> *mut u8;

/// Dynamically locates `decode_rpc_frame(out_result, ptr, len)` inside `discord_media_core.dll`.
///
/// Structural invariants verified across Phoenix Canary & Stable builds:
///   1. References `"adjacently tagged enum Request"` (with optional 2-byte `\xc0\x00` prefix).
///   2. Allocates `0x1000` (4096B) CBOR scratch buffer (`00 10 00 00`) and `0x100` recursion limit (`00 01 00 00`).
///   3. Uses the `push rbp; push r14; push rsi; push rdi; push rbx` (`55 41 56 56 57 53`) prologue
///      and returns the `0x358`-byte `Result<RpcFrame, String>` (`41 B8 58 03 00 00`), uniquely
///      distinguishing the Request frame decoder from Response/Event decoders.
pub fn resolve_cbor_rpc_decoder(pe: &PeView) -> Option<u32> {
    let needle = b"adjacently tagged enum Request";
    let mut target_rvas = Vec::new();
    let mut pos = 0usize;
    while pos + needle.len() <= pe.rdata.len() {
        if let Some(rel) = pe.rdata[pos..]
            .windows(needle.len())
            .position(|w| w == needle)
        {
            let off = pos + rel;
            let rva = pe.rdata_rva + off as u32;
            target_rvas.push(rva);
            if off >= 2 && pe.rdata[off - 2] == 0xC0 && pe.rdata[off - 1] == 0x00 {
                target_rvas.push(rva - 2);
            }
            pos = off + needle.len();
        } else {
            break;
        }
    }
    if target_rvas.is_empty() {
        return None;
    }

    let text = pe.text;
    let trva = pe.text_rva;
    let mut best_exact: Option<u32> = None;
    let mut fallback_candidates: Vec<(u32, u32)> = Vec::new();

    // Scan `.text` for RIP-relative `LEA r64, [rip + disp32]` targeting our error string.
    let mut i = 1usize;
    while i + 6 <= text.len() {
        if text[i] == 0x8D && (text[i - 1] == 0x48 || text[i - 1] == 0x4C) && (text[i + 1] & 0xC7) == 0x05 {
            let disp = i32::from_le_bytes([text[i + 2], text[i + 3], text[i + 4], text[i + 5]]);
            let ins_rva = trva + (i - 1) as u32;
            let dst_rva = ins_rva.wrapping_add(7).wrapping_add(disp as u32);
            if target_rvas.contains(&dst_rva) {
                // Walk back <= 0x180 bytes for `55 41 56 56 57 53` prologue (or `55 41 56`)
                let hit_off = i - 1;
                let lo = hit_off.saturating_sub(0x180);
                let mut fn_off = None;
                let mut k = hit_off;
                while k >= lo {
                    if k + 6 <= text.len()
                        && text[k..k + 6] == [0x55, 0x41, 0x56, 0x56, 0x57, 0x53]
                    {
                        fn_off = Some(k);
                        break;
                    }
                    if k == 0 {
                        break;
                    }
                    k -= 1;
                }
                if let Some(fo) = fn_off {
                    let body_end = (fo + 0x170).min(text.len());
                    let body = &text[fo..body_end];
                    let has_1000 = body.windows(4).any(|w| w == [0x00, 0x10, 0x00, 0x00]);
                    let has_100 = body.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x00]);
                    if has_1000 && has_100 {
                        let fn_rva = trva + fo as u32;
                        // Extract stack frame size (`mov eax, imm32` at +6: `B8 xx xx xx xx`)
                        let stack_sz = if fo + 11 <= text.len() && text[fo + 6] == 0xB8 {
                            u32::from_le_bytes([
                                text[fo + 7],
                                text[fo + 8],
                                text[fo + 9],
                                text[fo + 10],
                            ])
                        } else {
                            0
                        };
                        // `Request` frame decoder copies `0x358` bytes (`41 B8 58 03 00 00`)
                        let has_358 = body
                            .windows(6)
                            .any(|w| w == [0x41, 0xB8, 0x58, 0x03, 0x00, 0x00]);
                        if has_358 {
                            best_exact = Some(fn_rva);
                        }
                        if !fallback_candidates.iter().any(|&(r, _)| r == fn_rva) {
                            fallback_candidates.push((fn_rva, stack_sz));
                        }
                    }
                }
            }
        }
        i += 1;
    }

    if best_exact.is_some() {
        return best_exact;
    }
    // Fallback if Request struct size grows slightly in a future build: pick largest stack frame
    // (`Request` is by far the largest enum ~0x358 vs ~0x040 Response/Event).
    fallback_candidates
        .into_iter()
        .max_by_key(|&(_, stack_sz)| stack_sz)
        .map(|(rva, _)| rva)
}

unsafe extern "C" fn detour_decode_rpc_frame(
    out_result: *mut u8,
    ptr: *const u8,
    len: usize,
) -> *mut u8 {
    let orig: FnDecodeRpcFrame =
        std::mem::transmute(ORIG_DECODE_RPC_FRAME.load(Ordering::Acquire));

    FRAMES_SEEN.fetch_add(1, Ordering::Relaxed);
    if ptr.is_null() || len == 0 || len > 256 * 1024 {
        return orig(out_result, ptr, len);
    }

    let raw = std::slice::from_raw_parts(ptr, len);
    if !has_watched_op_bytes(raw) {
        return orig(out_result, ptr, len);
    }

    WATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
    let hot = HotBetterScreenshare::load();

    match CborVal::decode(raw) {
        Ok(mut cbor) => {
            let before_dbg = if hot.verbose_log {
                Some(cbor.compact_debug(0))
            } else {
                None
            };
            let (ops, modified, notes) = rewrite_cbor_request(&mut cbor, &hot);
            if !ops.is_empty() {
                let op_label = ops.join(",");
                let trace_line = if modified {
                    format!("PATCH [{op_label}] -> {}", notes.join(" "))
                } else {
                    format!(
                        "SEEN  [{op_label}] {}",
                        cbor.compact_debug(0)
                    )
                };
                push_trace(trace_line.clone());

                if hot.verbose_log {
                    let b = before_dbg.unwrap_or_default();
                    let a = if modified {
                        cbor.compact_debug(0)
                    } else {
                        String::from("(unchanged)")
                    };
                    crate::log_line(&format!(
                        "[better_screenshare] {trace_line} | in={b} | out={a}"
                    ));
                }
            }

            if modified {
                let encoded = cbor.encode();
                PATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
                return orig(out_result, encoded.as_ptr(), encoded.len());
            }
        }
        Err(e) => {
            DECODE_ERRORS.fetch_add(1, Ordering::Relaxed);
            if hot.verbose_log {
                crate::log_line(&format!(
                    "[better_screenshare] WARN CBOR decode error ({e}) on {len}B frame"
                ));
            }
        }
    }

    orig(out_result, ptr, len)
}

// ============================================================================
// Live In-Process `MediaConnection` Vtable Resolver & Detours (7 Native Hooks)
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct MediaConnectionHooks {
    pub vtable_slot32_rva: u32,
    pub set_codecs: u32,
    pub set_local_streams: u32,
    pub set_remote_video_sink_wants: u32,
    pub set_screen_capture_settings: u32,
    pub stage_screen_capture_settings: u32,
    pub set_soundshare_source: u32,
    pub set_keyframe_interval: u32,
}

fn pdata_fn_start(pe: &PeView, rva: u32) -> Option<u32> {
    let pdata = pe.pdata;
    let count = pdata.len() / 12;
    let mut lo = 0usize;
    let mut hi = count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let off = mid * 12;
        let begin = u32::from_le_bytes([pdata[off], pdata[off + 1], pdata[off + 2], pdata[off + 3]]);
        let end = u32::from_le_bytes([
            pdata[off + 4],
            pdata[off + 5],
            pdata[off + 6],
            pdata[off + 7],
        ]);
        if rva < begin {
            hi = mid;
        } else if rva >= end {
            lo = mid + 1;
        } else {
            return Some(begin);
        }
    }
    None
}

/// Dynamically resolves the 7 live `MediaConnection` vtable methods inside `discord_media_core.dll`
/// with zero hardcoded RVAs.
///
/// Structural anchor (verified on Canary 2.0.102028 & Stable 2.0.101989):
///   - `"go live capture settings staged"` in `.rdata` -> unique RIP-relative LEA in
///     `stage_screen_capture_settings` (vtable slot `[32]`).
///   - Locates `(image_base + slot32_rva)` in `.rdata` -> reads the adjacent vtable slots:
///       `[-25]` `set_codecs`, `[-5]` `set_local_streams`, `[-4]` `set_remote_video_sink_wants`,
///       `[-1]` `set_screen_capture_settings`, `[0]` `stage_screen_capture_settings`,
///       `[+4]` `set_soundshare_source`, `[+9]` `set_keyframe_interval`.
pub fn resolve_media_connection_vtable(pe: &PeView) -> Option<MediaConnectionHooks> {
    let needle = b"go live capture settings staged";
    let str_off = pe
        .rdata
        .windows(needle.len())
        .position(|w| w == needle)?;
    let str_rva = pe.rdata_rva + str_off as u32;

    let text = pe.text;
    let trva = pe.text_rva;
    let text_end = trva + text.len() as u32;
    let mut stage_fn_rva: Option<u32> = None;

    let mut i = 1usize;
    while i + 6 <= text.len() {
        if text[i] == 0x8D && (text[i - 1] == 0x48 || text[i - 1] == 0x4C) && (text[i + 1] & 0xC7) == 0x05 {
            let disp = i32::from_le_bytes([text[i + 2], text[i + 3], text[i + 4], text[i + 5]]);
            let ins_rva = trva + (i - 1) as u32;
            let dst_rva = ins_rva.wrapping_add(7).wrapping_add(disp as u32);
            if dst_rva == str_rva {
                stage_fn_rva = pdata_fn_start(pe, ins_rva);
                if stage_fn_rva.is_some() {
                    break;
                }
            }
        }
        i += 1;
    }
    let stage_rva = stage_fn_rva?;
    let target_va = pe.image_base.wrapping_add(stage_rva as u64).to_le_bytes();

    // Locate `stage_screen_capture_settings` pointer inside `.rdata` vtable (8-byte aligned).
    let mut slot32_off: Option<usize> = None;
    let mut pos = 0usize;
    while pos + 8 <= pe.rdata.len() {
        if pe.rdata[pos..pos + 8] == target_va {
            if pos >= 25 * 8 && pos + 10 * 8 <= pe.rdata.len() {
                slot32_off = Some(pos);
                break;
            }
        }
        pos += 8;
    }
    let s32 = slot32_off?;

    let read_slot = |rel_idx: isize| -> Option<u32> {
        let off = (s32 as isize + rel_idx * 8) as usize;
        if off + 8 > pe.rdata.len() {
            return None;
        }
        let va = u64::from_le_bytes([
            pe.rdata[off],
            pe.rdata[off + 1],
            pe.rdata[off + 2],
            pe.rdata[off + 3],
            pe.rdata[off + 4],
            pe.rdata[off + 5],
            pe.rdata[off + 6],
            pe.rdata[off + 7],
        ]);
        if va < pe.image_base {
            return None;
        }
        let rva = (va - pe.image_base) as u32;
        if rva >= trva && rva + 16 <= text_end {
            Some(rva)
        } else {
            None
        }
    };

    let set_codecs = read_slot(-25)?;
    let set_local_streams = read_slot(-5)?;
    let set_remote_video_sink_wants = read_slot(-4)?;
    let set_screen_capture_settings = read_slot(-1)?;
    let stage_screen_capture_settings = read_slot(0)?;
    let set_soundshare_source = read_slot(4)?;
    let set_keyframe_interval = read_slot(9)?;

    // Structural sanity checks so a layout shift in a future Phoenix build fails cleanly instead of mis-hooking.
    let ls_off = (set_local_streams - trva) as usize;
    let sw_off = (set_remote_video_sink_wants - trva) as usize;
    let kf_off = (set_keyframe_interval - trva) as usize;
    let sc_off = (set_codecs - trva) as usize;

    // `set_local_streams`: contains `imul rcx, r8, 0x38` (`49 6B C8 38`) near entry
    let ls_ok = text[ls_off..(ls_off + 0x40).min(text.len())]
        .windows(4)
        .any(|w| w == [0x49, 0x6B, 0xC8, 0x38]);
    // `set_remote_video_sink_wants`: starts with `sub rsp, imm32` (`48 81 EC`)
    let sw_ok = text[sw_off..sw_off + 3] == [0x48, 0x81, 0xEC];
    // `set_keyframe_interval`: starts with `sub rsp, imm32` (`48 81 EC`)
    let kf_ok = text[kf_off..kf_off + 3] == [0x48, 0x81, 0xEC];
    // `set_codecs`: starts with `push rbp; push r15` (`55 41 57`)
    let sc_ok = text[sc_off..sc_off + 3] == [0x55, 0x41, 0x57];

    if !(ls_ok && sw_ok && kf_ok && sc_ok) {
        return None;
    }

    Some(MediaConnectionHooks {
        vtable_slot32_rva: pe.rdata_rva + s32 as u32,
        set_codecs,
        set_local_streams,
        set_remote_video_sink_wants,
        set_screen_capture_settings,
        stage_screen_capture_settings,
        set_soundshare_source,
        set_keyframe_interval,
    })
}

type FnSetCodecs = unsafe extern "C" fn(
    self_ptr: *mut c_void,
    aud_ptr: *const u8,
    aud_len: usize,
    vid_ptr: *const u8,
    vid_len: usize,
    codecs_ptr: *const u8,
    codecs_len: usize,
);
type FnSetLocalStreams =
    unsafe extern "C" fn(self_ptr: *mut c_void, streams_ptr: *const u8, streams_len: usize);
type FnSetRemoteVideoSinkWants = unsafe extern "C" fn(
    self_ptr: *mut c_void,
    pixel_count: u32,
    max_framerate: u32,
    min_bitrate: u32,
    max_bitrate: u32,
    target_bitrate: u32,
);
type FnSetScreenCaptureSettings =
    unsafe extern "C" fn(self_ptr: *mut c_void, settings_ptr: *const u8);
type FnSetSoundshareSource =
    unsafe extern "C" fn(self_ptr: *mut c_void, pid: u32, loopback: u8);
type FnSetKeyframeInterval = unsafe extern "C" fn(self_ptr: *mut c_void, interval_ms: u32);

const STREAM_PARAMS_SIZE: usize = 0x38; // 56 bytes
const SCREEN_CAPTURE_SETTINGS_SIZE: usize = 0x50; // 80 bytes
const CODEC_DESC_SIZE: usize = 0x40; // 64 bytes

fn hdr_mode_name(v: u8) -> &'static str {
    match v {
        0 => "Never",
        1 => "Always",
        2 => "PermittedOnly",
        _ => "Unknown",
    }
}

unsafe fn read_utf8_slice<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if ptr.is_null() || len == 0 || len > 128 {
        return None;
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).ok()
}

unsafe extern "C" fn detour_set_codecs(
    self_ptr: *mut c_void,
    aud_ptr: *const u8,
    aud_len: usize,
    vid_ptr: *const u8,
    vid_len: usize,
    codecs_ptr: *const u8,
    codecs_len: usize,
) {
    let orig: FnSetCodecs = std::mem::transmute(ORIG_SET_CODECS.load(Ordering::Acquire));
    FRAMES_SEEN.fetch_add(1, Ordering::Relaxed);
    WATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);

    let hot = HotBetterScreenshare::load();
    let cur_aud = read_utf8_slice(aud_ptr, aud_len).unwrap_or("");
    let cur_vid = read_utf8_slice(vid_ptr, vid_len).unwrap_or("");
    let mut out_vid_ptr = vid_ptr;
    let mut out_vid_len = vid_len;

    let mut offered_video: Vec<(&str, *const u8, usize)> = Vec::new();
    if !codecs_ptr.is_null() && codecs_len > 0 && codecs_len <= 64 {
        for i in 0..codecs_len {
            let entry = codecs_ptr.add(i * CODEC_DESC_SIZE);
            let kind_ptr = *(entry.add(0x20) as *const *const u8);
            let kind_len = *(entry.add(0x28) as *const usize);
            let state = *entry.add(0x36);
            if state == 2 {
                continue;
            }
            if read_utf8_slice(kind_ptr, kind_len) == Some("video") {
                let name_ptr = *(entry.add(0x08) as *const *const u8);
                let name_len = *(entry.add(0x10) as *const usize);
                if let Some(name) = read_utf8_slice(name_ptr, name_len) {
                    offered_video.push((name, name_ptr, name_len));
                }
            }
        }
    }

    let offered_list: String = offered_video
        .iter()
        .map(|(n, _, _)| *n)
        .collect::<Vec<_>>()
        .join(",");

    let mut patched = false;
    let note = if hot.enabled
        && (hot.methods_mask & METHOD_M3_CODEC) != 0
        && hot.codec != VideoCodec::Auto
        && !cur_vid.is_empty()
    {
        let want = hot.codec.as_str();
        let found = offered_video.iter().find(|(n, _, _)| {
            n.eq_ignore_ascii_case(want)
                || (hot.codec == VideoCodec::H265 && n.eq_ignore_ascii_case("HEVC"))
        });
        if let Some(&(matched_name, m_ptr, m_len)) = found {
            if !cur_vid.eq_ignore_ascii_case(matched_name) {
                out_vid_ptr = m_ptr;
                out_vid_len = m_len;
                patched = true;
                PATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
                format!("video {cur_vid} -> {matched_name} (audio={cur_aud}, offered=[{offered_list}])")
            } else {
                format!("video already {matched_name} (audio={cur_aud}, offered=[{offered_list}])")
            }
        } else {
            format!("want {want} not in [{offered_list}], kept video={cur_vid}")
        }
    } else {
        format!("audio={cur_aud} video={cur_vid} offered=[{offered_list}]")
    };

    if let Ok(mut t) = telemetry_lock().lock() {
        t.last_op = "set_codecs".into();
        t.last_codec_summary = note.clone();
    }
    let trace_line = if patched {
        format!("PATCH [set_codecs] {note}")
    } else {
        format!("SEEN  [set_codecs] {note}")
    };
    push_trace(trace_line.clone());
    if hot.verbose_log || patched {
        crate::log_line(&format!("[better_screenshare] {trace_line}"));
    }

    orig(
        self_ptr,
        aud_ptr,
        aud_len,
        out_vid_ptr,
        out_vid_len,
        codecs_ptr,
        codecs_len,
    );
}

unsafe extern "C" fn detour_set_local_streams(
    self_ptr: *mut c_void,
    streams_ptr: *const u8,
    streams_len: usize,
) {
    let orig: FnSetLocalStreams =
        std::mem::transmute(ORIG_SET_LOCAL_STREAMS.load(Ordering::Acquire));
    FRAMES_SEEN.fetch_add(1, Ordering::Relaxed);
    WATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);

    if streams_ptr.is_null() || streams_len == 0 || streams_len > 32 {
        orig(self_ptr, streams_ptr, streams_len);
        return;
    }

    let hot = HotBetterScreenshare::load();
    let mut copy_words = vec![0u64; streams_len * (STREAM_PARAMS_SIZE / 8)];
    let copy_ptr = copy_words.as_mut_ptr() as *mut u8;
    std::ptr::copy_nonoverlapping(streams_ptr, copy_ptr, streams_len * STREAM_PARAMS_SIZE);

    let mut has_video = false;
    let mut patched = false;
    let mut notes = Vec::new();

    for i in 0..streams_len {
        let entry = copy_ptr.add(i * STREAM_PARAMS_SIZE);
        let kind = *entry.add(0x30); // 0 = Audio, 1 = Video
        let active = *entry.add(0x31) != 0;
        let max_br = *(entry.add(0x20) as *const u32);
        let quality = *(entry.add(0x24) as *const u32);
        let max_px = *(entry.add(0x28) as *const u32);
        let max_fps = *(entry.add(0x2C) as *const u32);

        if kind == 1 {
            has_video = true;
            if hot.enabled && (hot.methods_mask & METHOD_M1_STREAMS) != 0 {
                let mut new_br = max_br;
                let mut new_q = quality;
                let mut new_px = max_px;
                let mut new_fps = max_fps;
                if hot.vbitrate_enabled {
                    new_br = hot.vbitrate_kbps.saturating_mul(1000);
                    new_q = 100;
                }
                if hot.res_enabled {
                    new_px = hot.width.saturating_mul(hot.height);
                }
                if hot.fps_enabled {
                    new_fps = hot.fps;
                }
                *(entry.add(0x20) as *mut u32) = new_br;
                *(entry.add(0x24) as *mut u32) = new_q;
                *(entry.add(0x28) as *mut u32) = new_px;
                *(entry.add(0x2C) as *mut u32) = new_fps;
                patched = true;
                notes.push(format!(
                    "v[{i}](act={}) px:{max_px}->{new_px} fps:{max_fps}->{new_fps} br:{}k->{}k",
                    active as u8,
                    max_br / 1000,
                    new_br / 1000
                ));
            } else {
                notes.push(format!(
                    "v[{i}](act={}) px={max_px} fps={max_fps} br={}k q={quality}",
                    active as u8,
                    max_br / 1000
                ));
            }
        }
    }

    if patched {
        PATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
    }
    if has_video {
        let summary = notes.join("; ");
        if let Ok(mut t) = telemetry_lock().lock() {
            t.last_op = "set_local_streams".into();
            t.last_video_summary = summary.clone();
        }
        let trace_line = if patched {
            format!("PATCH [set_local_streams] {summary}")
        } else {
            format!("SEEN  [set_local_streams] {summary}")
        };
        push_trace(trace_line.clone());
        if hot.verbose_log || patched {
            crate::log_line(&format!("[better_screenshare] {trace_line}"));
        }
    }

    orig(self_ptr, copy_ptr, streams_len);

    // If custom keyframe interval is active, also push it right when video streams are configured.
    if has_video
        && hot.enabled
        && hot.keyframe_enabled
        && (hot.methods_mask & METHOD_M4_KEYFRAME) != 0
    {
        let kf_addr = ORIG_SET_KEYFRAME_INTERVAL.load(Ordering::Acquire);
        if kf_addr != 0 {
            let kf_fn: FnSetKeyframeInterval = std::mem::transmute(kf_addr);
            kf_fn(self_ptr, hot.keyframe_ms);
            PATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
            let kf_line = format!(
                "PATCH [keyframe_inject] interval={}ms (on set_local_streams)",
                hot.keyframe_ms
            );
            push_trace(kf_line.clone());
            if hot.verbose_log {
                crate::log_line(&format!("[better_screenshare] {kf_line}"));
            }
        }
    }
}

unsafe extern "C" fn detour_set_remote_video_sink_wants(
    self_ptr: *mut c_void,
    mut pixel_count: u32,
    mut max_framerate: u32,
    mut min_bitrate: u32,
    mut max_bitrate: u32,
    mut target_bitrate: u32,
) {
    let orig: FnSetRemoteVideoSinkWants =
        std::mem::transmute(ORIG_SET_REMOTE_SINK_WANTS.load(Ordering::Acquire));
    FRAMES_SEEN.fetch_add(1, Ordering::Relaxed);
    WATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);

    let in_px = pixel_count;
    let in_fps = max_framerate;
    let in_min = min_bitrate;
    let in_max = max_bitrate;
    let in_tgt = target_bitrate;

    let hot = HotBetterScreenshare::load();
    let mut patched = false;
    if hot.enabled && (hot.methods_mask & METHOD_M2_SINK_WANTS) != 0 {
        if hot.res_enabled {
            pixel_count = hot.width.saturating_mul(hot.height);
            patched = true;
        }
        if hot.fps_enabled {
            max_framerate = hot.fps;
            patched = true;
        }
        if hot.vbitrate_enabled {
            let bps = hot.vbitrate_kbps.saturating_mul(1000);
            max_bitrate = bps;
            target_bitrate = bps;
            min_bitrate = min_bitrate.min(bps).max(bps / 4);
            patched = true;
        }
    }

    let summary = if patched {
        PATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
        format!(
            "px:{in_px}->{pixel_count} fps:{in_fps}->{max_framerate} br:{}k/{}k/{}k->{}k/{}k/{}k",
            in_min / 1000,
            in_tgt / 1000,
            in_max / 1000,
            min_bitrate / 1000,
            target_bitrate / 1000,
            max_bitrate / 1000
        )
    } else {
        format!(
            "px={in_px} fps={in_fps} br={}k/{}k/{}k",
            in_min / 1000,
            in_tgt / 1000,
            in_max / 1000
        )
    };

    if let Ok(mut t) = telemetry_lock().lock() {
        t.last_op = "set_remote_video_sink_wants".into();
        t.last_video_summary = summary.clone();
    }
    let trace_line = if patched {
        format!("PATCH [sink_wants] {summary}")
    } else {
        format!("SEEN  [sink_wants] {summary}")
    };
    push_trace(trace_line.clone());
    if hot.verbose_log || patched {
        crate::log_line(&format!("[better_screenshare] {trace_line}"));
    }

    orig(
        self_ptr,
        pixel_count,
        max_framerate,
        min_bitrate,
        max_bitrate,
        target_bitrate,
    );
}

unsafe fn patch_screen_capture_settings_call(
    op_name: &'static str,
    orig_addr: usize,
    self_ptr: *mut c_void,
    settings_ptr: *const u8,
) {
    let orig: FnSetScreenCaptureSettings = std::mem::transmute(orig_addr);
    FRAMES_SEEN.fetch_add(1, Ordering::Relaxed);
    WATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);

    if settings_ptr.is_null() {
        orig(self_ptr, settings_ptr);
        return;
    }

    let mut copy_words = [0u64; SCREEN_CAPTURE_SETTINGS_SIZE / 8];
    let copy_ptr = copy_words.as_mut_ptr() as *mut u8;
    std::ptr::copy_nonoverlapping(settings_ptr, copy_ptr, SCREEN_CAPTURE_SETTINGS_SIZE);

    let in_hdr = *copy_ptr.add(0x4E);
    let in_ss_some = *(copy_ptr.add(0x28) as *const u32);
    let in_ss_pid = *(copy_ptr.add(0x2C) as *const u32);
    let in_lb = *copy_ptr.add(0x48);

    let hot = HotBetterScreenshare::load();
    let mut patched = false;
    let mut notes = Vec::new();

    if hot.enabled && (hot.methods_mask & METHOD_M5_CAPTURE_HDR) != 0 && hot.hdr_enabled {
        *copy_ptr.add(0x4E) = 1; // HdrCaptureMode::Always
        patched = true;
        notes.push(format!("hdr:{}->Always", hdr_mode_name(in_hdr)));
    } else {
        notes.push(format!("hdr={}", hdr_mode_name(in_hdr)));
    }

    if hot.enabled
        && (hot.methods_mask & METHOD_M6_SOUNDSHARE) != 0
        && hot.audio_src_enabled
        && hot.audio_src_pid > 0
    {
        *(copy_ptr.add(0x28) as *mut u32) = 1; // Some
        *(copy_ptr.add(0x2C) as *mut u32) = hot.audio_src_pid;
        *copy_ptr.add(0x48) = hot.audio_loopback as u8;
        patched = true;
        notes.push(format!(
            "ss_pid:{}->{} lb:{}->{}",
            if in_ss_some != 0 { in_ss_pid } else { 0 },
            hot.audio_src_pid,
            in_lb,
            hot.audio_loopback as u8
        ));
    } else if in_ss_some != 0 {
        notes.push(format!("ss_pid={in_ss_pid} lb={in_lb}"));
    }

    if patched {
        PATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
    }
    let summary = notes.join(" ");
    if let Ok(mut t) = telemetry_lock().lock() {
        t.last_op = op_name.into();
        t.last_capture_summary = summary.clone();
    }
    let trace_line = if patched {
        format!("PATCH [{op_name}] {summary}")
    } else {
        format!("SEEN  [{op_name}] {summary}")
    };
    push_trace(trace_line.clone());
    if hot.verbose_log || patched {
        crate::log_line(&format!("[better_screenshare] {trace_line}"));
    }

    orig(self_ptr, copy_ptr);
}

unsafe extern "C" fn detour_set_screen_capture_settings(
    self_ptr: *mut c_void,
    settings_ptr: *const u8,
) {
    patch_screen_capture_settings_call(
        "set_capture",
        ORIG_SET_SCREEN_CAPTURE.load(Ordering::Acquire),
        self_ptr,
        settings_ptr,
    );
}

unsafe extern "C" fn detour_stage_screen_capture_settings(
    self_ptr: *mut c_void,
    settings_ptr: *const u8,
) {
    patch_screen_capture_settings_call(
        "stage_capture",
        ORIG_STAGE_SCREEN_CAPTURE.load(Ordering::Acquire),
        self_ptr,
        settings_ptr,
    );
}

unsafe extern "C" fn detour_set_soundshare_source(
    self_ptr: *mut c_void,
    mut pid: u32,
    mut loopback: u8,
) {
    let orig: FnSetSoundshareSource =
        std::mem::transmute(ORIG_SET_SOUNDSHARE_SOURCE.load(Ordering::Acquire));
    FRAMES_SEEN.fetch_add(1, Ordering::Relaxed);
    WATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);

    let in_pid = pid;
    let in_lb = loopback;
    let hot = HotBetterScreenshare::load();
    let mut patched = false;

    if hot.enabled
        && (hot.methods_mask & METHOD_M6_SOUNDSHARE) != 0
        && hot.audio_src_enabled
        && hot.audio_src_pid > 0
    {
        pid = hot.audio_src_pid;
        loopback = hot.audio_loopback as u8;
        patched = true;
        PATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
    }

    let summary = if patched {
        format!("pid:{in_pid}->{pid} lb:{in_lb}->{loopback}")
    } else {
        format!("pid={in_pid} lb={in_lb}")
    };
    if let Ok(mut t) = telemetry_lock().lock() {
        t.last_op = "set_soundshare_source".into();
        t.last_soundshare_summary = summary.clone();
    }
    let trace_line = if patched {
        format!("PATCH [soundshare] {summary}")
    } else {
        format!("SEEN  [soundshare] {summary}")
    };
    push_trace(trace_line.clone());
    if hot.verbose_log || patched {
        crate::log_line(&format!("[better_screenshare] {trace_line}"));
    }

    orig(self_ptr, pid, loopback);
}

unsafe extern "C" fn detour_set_keyframe_interval(self_ptr: *mut c_void, mut interval_ms: u32) {
    let orig: FnSetKeyframeInterval =
        std::mem::transmute(ORIG_SET_KEYFRAME_INTERVAL.load(Ordering::Acquire));
    FRAMES_SEEN.fetch_add(1, Ordering::Relaxed);
    WATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);

    let in_ms = interval_ms;
    let hot = HotBetterScreenshare::load();
    let mut patched = false;

    if hot.enabled && hot.keyframe_enabled && (hot.methods_mask & METHOD_M4_KEYFRAME) != 0 {
        interval_ms = hot.keyframe_ms;
        patched = true;
        PATCHED_FRAMES.fetch_add(1, Ordering::Relaxed);
    }

    let summary = if patched {
        format!("kf:{in_ms}ms->{interval_ms}ms")
    } else {
        format!("kf={in_ms}ms")
    };
    if let Ok(mut t) = telemetry_lock().lock() {
        t.last_op = "set_keyframe_interval".into();
    }
    let trace_line = if patched {
        format!("PATCH [keyframe] {summary}")
    } else {
        format!("SEEN  [keyframe] {summary}")
    };
    push_trace(trace_line.clone());
    if hot.verbose_log || patched {
        crate::log_line(&format!("[better_screenshare] {trace_line}"));
    }

    orig(self_ptr, interval_ms);
}

/// Installs Better Screenshare hooks inside `discord_media_core.dll` (called by `stereo::install_on_module`).
/// Hooks all 7 live in-process `MediaConnection` vtable methods PLUS the OOP CBOR RPC decoder.
pub unsafe fn install_on_media_core(mod_name: &str, base: usize, pe: &PeView, cfg: &LeetcordConfig) {
    HotBetterScreenshare::store_from(cfg);
    if NATIVE_HOOKS_INSTALLED.load(Ordering::Acquire) > 0 || HOOK_ACTIVE.load(Ordering::Acquire) {
        return;
    }

    let mut native_ok: u32 = 0;
    if let Some(mc) = resolve_media_connection_vtable(pe) {
        let specs: [(&str, u32, usize, &AtomicUsize); 7] = [
            (
                "set_codecs",
                mc.set_codecs,
                detour_set_codecs as *const () as usize,
                &ORIG_SET_CODECS,
            ),
            (
                "set_local_streams",
                mc.set_local_streams,
                detour_set_local_streams as *const () as usize,
                &ORIG_SET_LOCAL_STREAMS,
            ),
            (
                "set_remote_video_sink_wants",
                mc.set_remote_video_sink_wants,
                detour_set_remote_video_sink_wants as *const () as usize,
                &ORIG_SET_REMOTE_SINK_WANTS,
            ),
            (
                "set_screen_capture_settings",
                mc.set_screen_capture_settings,
                detour_set_screen_capture_settings as *const () as usize,
                &ORIG_SET_SCREEN_CAPTURE,
            ),
            (
                "stage_screen_capture_settings",
                mc.stage_screen_capture_settings,
                detour_stage_screen_capture_settings as *const () as usize,
                &ORIG_STAGE_SCREEN_CAPTURE,
            ),
            (
                "set_soundshare_source",
                mc.set_soundshare_source,
                detour_set_soundshare_source as *const () as usize,
                &ORIG_SET_SOUNDSHARE_SOURCE,
            ),
            (
                "set_keyframe_interval",
                mc.set_keyframe_interval,
                detour_set_keyframe_interval as *const () as usize,
                &ORIG_SET_KEYFRAME_INTERVAL,
            ),
        ];

        for (name, rva, detour_fn, orig_slot) in specs {
            match detour::install_hook(base + rva as usize, detour_fn) {
                Ok(h) => {
                    orig_slot.store(h.trampoline, Ordering::Release);
                    native_ok += 1;
                }
                Err(e) => {
                    crate::log_line(&format!(
                        "[better_screenshare] WARN hooking MediaConnection::{name} @ +0x{rva:x}: {e}"
                    ));
                }
            }
        }
        NATIVE_HOOKS_INSTALLED.store(native_ok, Ordering::Release);
        crate::log_line(&format!(
            "[better_screenshare] Native MediaConnection hooks ready in {mod_name}: {native_ok}/7 active (vtable_s32=+0x{:x}, codecs=+0x{:x}, streams=+0x{:x}, wants=+0x{:x}, cap=+0x{:x}/+0x{:x}, ss=+0x{:x}, kf=+0x{:x})",
            mc.vtable_slot32_rva,
            mc.set_codecs,
            mc.set_local_streams,
            mc.set_remote_video_sink_wants,
            mc.set_screen_capture_settings,
            mc.stage_screen_capture_settings,
            mc.set_soundshare_source,
            mc.set_keyframe_interval,
        ));
    } else {
        crate::log_line(&format!(
            "[better_screenshare] WARN: could not resolve MediaConnection vtable in {mod_name}"
        ));
    }

    // Also hook CBOR RPC decoder for future OOP-media compatibility.
    match resolve_cbor_rpc_decoder(pe) {
        Some(rva) => {
            let target = base + rva as usize;
            match detour::install_hook(target, detour_decode_rpc_frame as *const () as usize) {
                Ok(h) => {
                    ORIG_DECODE_RPC_FRAME.store(h.trampoline, Ordering::Release);
                    HOOK_TARGET_RVA.store(rva, Ordering::Release);
                    HOOK_ACTIVE.store(true, Ordering::Release);
                    crate::log_line(&format!(
                        "[better_screenshare] DEV LAB ready in {mod_name}: {native_ok}/7 native + CBOR @ +0x{rva:x} (stolen={}B, enabled={}, ss_stereo_yield={})",
                        h.stolen_len, cfg.bs_enabled, cfg.ss_stereo_enabled
                    ));
                }
                Err(e) => {
                    crate::log_line(&format!(
                        "[better_screenshare] WARN hooking OOP CBOR decode_rpc_frame @ +0x{rva:x}: {e}"
                    ));
                }
            }
        }
        None => {
            crate::log_line(&format!(
                "[better_screenshare] INFO: CBOR decode_rpc_frame not resolved in {mod_name} (using {native_ok}/7 native hooks)"
            ));
        }
    }
}

// ============================================================================
// Tests (CBOR Round-Trip, Rewriter Logic, Audio Yield Rule, Cross-Build PE)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cbor_round_trip_nested_request() {
        let orig = CborVal::Map(vec![
            (CborVal::Text("id".into()), CborVal::Uint(42)),
            (
                CborVal::Text("op".into()),
                CborVal::Text("set_local_streams".into()),
            ),
            (
                CborVal::Text("args".into()),
                CborVal::Map(vec![(
                    CborVal::Text("streams".into()),
                    CborVal::Array(vec![CborVal::Map(vec![
                        (CborVal::Text("kind".into()), CborVal::Text("video".into())),
                        (CborVal::Text("active".into()), CborVal::Bool(true)),
                        (CborVal::Text("max_bitrate".into()), CborVal::Uint(2_500_000)),
                        (CborVal::Text("max_pixel_count".into()), CborVal::Uint(921_600)),
                        (CborVal::Text("max_framerate".into()), CborVal::Uint(30)),
                        (CborVal::Text("quality".into()), CborVal::Uint(50)),
                    ])]),
                )]),
            ),
        ]);

        let bytes = orig.encode();
        assert!(has_watched_op_bytes(&bytes));
        let mut decoded = CborVal::decode(&bytes).expect("decode failed");
        assert_eq!(decoded, orig);

        let mut cfg = LeetcordConfig::default();
        cfg.bs_enabled = true;
        BetterScreensharePreset::Max1080p240.apply(&mut cfg);
        HotBetterScreenshare::store_from(&cfg);
        let hot = HotBetterScreenshare::load();

        let (ops, modified, _notes) = rewrite_cbor_request(&mut decoded, &hot);
        assert_eq!(ops, vec!["set_local_streams".to_string()]);
        assert!(modified);

        let stream = &decoded.map_get("args").unwrap().map_get("streams").unwrap();
        let CborVal::Array(arr) = stream else {
            panic!("expected array");
        };
        assert_eq!(arr[0].map_get("max_framerate").and_then(|v| v.as_u64()), Some(240));
        assert_eq!(arr[0].map_get("max_bitrate").and_then(|v| v.as_u64()), Some(15_000_000));
        assert_eq!(
            arr[0].map_get("max_pixel_count").and_then(|v| v.as_u64()),
            Some(1920 * 1080)
        );
        assert_eq!(arr[0].map_get("quality").and_then(|v| v.as_u64()), Some(100));

        // Re-encode & re-decode modified payload
        let re_bytes = decoded.encode();
        let re_dec = CborVal::decode(&re_bytes).expect("re-decode failed");
        assert_eq!(re_dec, decoded);
    }

    #[test]
    fn audio_bitrate_yields_when_stereo_screenshare_is_on() {
        let mut cfg = LeetcordConfig::default();
        cfg.bs_enabled = true;
        cfg.bs_abitrate_enabled = true;
        cfg.bs_abitrate_kbps = 256;
        cfg.ss_stereo_enabled = true;
        HotBetterScreenshare::store_from(&cfg);
        assert!(!HotBetterScreenshare::load().audio_bitrate_override_active());

        cfg.ss_stereo_enabled = false;
        HotBetterScreenshare::store_from(&cfg);
        assert!(HotBetterScreenshare::load().audio_bitrate_override_active());
    }

    #[test]
    fn rewrites_sink_wants_hdr_keyframe_soundshare_and_codec() {
        let mut cfg = LeetcordConfig::default();
        cfg.bs_enabled = true;
        cfg.bs_res_enabled = true;
        cfg.bs_width = 2560;
        cfg.bs_height = 1440;
        cfg.bs_fps_enabled = true;
        cfg.bs_fps = 144;
        cfg.bs_vbitrate_enabled = true;
        cfg.bs_vbitrate_kbps = 10_000;
        cfg.bs_keyframe_enabled = true;
        cfg.bs_keyframe_ms = 3000;
        cfg.bs_hdr_enabled = true;
        cfg.bs_codec = VideoCodec::H265;
        cfg.bs_audio_src_enabled = true;
        cfg.bs_audio_src_pid = 12345;
        cfg.bs_audio_loopback = true;
        HotBetterScreenshare::store_from(&cfg);
        let hot = HotBetterScreenshare::load();

        // Sink wants
        let mut sw = CborVal::Map(vec![
            (CborVal::Text("op".into()), CborVal::Text("set_remote_video_sink_wants".into())),
            (
                CborVal::Text("args".into()),
                CborVal::Map(vec![
                    (CborVal::Text("pixel_count".into()), CborVal::Uint(921_600)),
                    (CborVal::Text("max_framerate".into()), CborVal::Uint(30)),
                    (CborVal::Text("max_bitrate".into()), CborVal::Uint(2_500_000)),
                    (CborVal::Text("target_bitrate".into()), CborVal::Uint(2_500_000)),
                ]),
            ),
        ]);
        let (_, m1, _) = rewrite_cbor_request(&mut sw, &hot);
        assert!(m1);
        let sw_args = sw.map_get("args").unwrap();
        assert_eq!(sw_args.map_get("pixel_count").and_then(|v| v.as_u64()), Some(2560 * 1440));
        assert_eq!(sw_args.map_get("max_framerate").and_then(|v| v.as_u64()), Some(144));
        assert_eq!(sw_args.map_get("max_bitrate").and_then(|v| v.as_u64()), Some(10_000_000));

        // Capture settings (HDR)
        let mut cap = CborVal::Map(vec![
            (CborVal::Text("op".into()), CborVal::Text("set_screen_capture_settings".into())),
            (
                CborVal::Text("args".into()),
                CborVal::Map(vec![(
                    CborVal::Text("settings".into()),
                    CborVal::Map(vec![(
                        CborVal::Text("hdr_capture_mode".into()),
                        CborVal::Text("never".into()),
                    )]),
                )]),
            ),
        ]);
        let (_, m2, _) = rewrite_cbor_request(&mut cap, &hot);
        assert!(m2);
        assert_eq!(
            cap.map_get("args")
                .unwrap()
                .map_get("settings")
                .unwrap()
                .map_get("hdr_capture_mode")
                .and_then(|v| v.as_str()),
            Some("always")
        );

        // Keyframe interval
        let mut kf = CborVal::Map(vec![
            (CborVal::Text("op".into()), CborVal::Text("set_keyframe_interval".into())),
            (
                CborVal::Text("args".into()),
                CborVal::Map(vec![(CborVal::Text("interval_ms".into()), CborVal::Uint(0))]),
            ),
        ]);
        let (_, m3, _) = rewrite_cbor_request(&mut kf, &hot);
        assert!(m3);
        assert_eq!(
            kf.map_get("args").unwrap().map_get("interval_ms").and_then(|v| v.as_u64()),
            Some(3000)
        );

        // Soundshare source
        let mut ss = CborVal::Map(vec![
            (CborVal::Text("op".into()), CborVal::Text("set_soundshare_source".into())),
            (
                CborVal::Text("args".into()),
                CborVal::Map(vec![
                    (CborVal::Text("pid".into()), CborVal::Uint(999)),
                    (CborVal::Text("loopback".into()), CborVal::Bool(false)),
                ]),
            ),
        ]);
        let (_, m4, _) = rewrite_cbor_request(&mut ss, &hot);
        assert!(m4);
        assert_eq!(ss.map_get("args").unwrap().map_get("pid").and_then(|v| v.as_u64()), Some(12345));
        assert_eq!(ss.map_get("args").unwrap().map_get("loopback").and_then(|v| v.as_bool()), Some(true));

        // Codec promotion
        let mut cod = CborVal::Map(vec![
            (CborVal::Text("op".into()), CborVal::Text("set_codecs".into())),
            (
                CborVal::Text("args".into()),
                CborVal::Map(vec![(
                    CborVal::Text("codecs".into()),
                    CborVal::Array(vec![
                        CborVal::Map(vec![
                            (CborVal::Text("name".into()), CborVal::Text("H264".into())),
                            (CborVal::Text("payload_type".into()), CborVal::Uint(101)),
                        ]),
                        CborVal::Map(vec![
                            (CborVal::Text("name".into()), CborVal::Text("H265".into())),
                            (CborVal::Text("payload_type".into()), CborVal::Uint(103)),
                        ]),
                    ]),
                )]),
            ),
        ]);
        let (_, m5, _) = rewrite_cbor_request(&mut cod, &hot);
        assert!(m5);
        let CborVal::Array(list) = cod.map_get("args").unwrap().map_get("codecs").unwrap() else {
            panic!("expected array");
        };
        assert_eq!(list[0].map_get("name").and_then(|v| v.as_str()), Some("H265"));
        assert_eq!(list[0].map_get("payload_type").and_then(|v| v.as_u64()), Some(103));
    }

    #[test]
    fn resolves_cbor_and_media_connection_hooks_on_local_phoenix_dlls() {
        let dlls = [
            r"C:\Users\1337\AppData\Local\DiscordCanary\phoenix-2.0.102028\discord_media_core.dll",
            r"C:\Users\1337\AppData\Local\Discord\phoenix-2.0.101989\discord_media_core.dll",
        ];
        for path in dlls {
            if let Ok(bytes) = std::fs::read(path) {
                let pe = PeView::from_disk_bytes(&bytes).expect("PE parse");
                let rva = resolve_cbor_rpc_decoder(&pe);
                assert!(rva.is_some(), "failed to resolve decode_rpc_frame in {path}");
                let mc = resolve_media_connection_vtable(&pe)
                    .unwrap_or_else(|| panic!("failed to resolve MediaConnection vtable in {path}"));
                assert!(mc.set_codecs > 0);
                assert!(mc.set_local_streams > 0);
                assert!(mc.set_remote_video_sink_wants > 0);
                assert!(mc.set_screen_capture_settings > 0);
                assert!(mc.stage_screen_capture_settings > 0);
                assert!(mc.set_soundshare_source > 0);
                assert!(mc.set_keyframe_interval > 0);
            }
        }
    }
}
